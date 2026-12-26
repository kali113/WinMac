//! `WINMAC_FENCE_SLEEP=1` (off unless set; the supported build only): the title's wait for a fence sleeps until the
//! fence moves. Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! At the end of a frame the title's render thread waits for the GPU's fence of an earlier one: it reads the value from
//! memory and looks again after short sleeps. When the GPU sets the pace that is most of a frame, and every look wakes
//! a core. With the switch the thread looks a few times and then sleeps on the value (`winmac_gpu::fence_sleep`); the
//! fence's Signal wakes it. Should a value ever change without a Signal of ours, it is seen after [`LONGEST_MS`].
//!
//! Every other kind of wait goes to the title's function: a wait with a context or a compare function of its own, a
//! fence without an address, and a value of all ones (a lost device).

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const SWITCH: &str = "WINMAC_FENCE_SLEEP";

/// The wait `(fence, expected, how, mode)`: eight pushes and `sub rsp, 58h`; the detour moves the first three pushes.
const WAIT_AT: usize = 0x4FB_0AD0;
const WAIT_ENTRY: [u8; 16] =
    [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x58];
const MOVED: usize = 6;
/// The compare function nearly every wait names: reached or not, over 56 bits.
const DEFAULT_COMPARE: usize = 0x10_A330;

/// Looks with a pause between them before the first sleep.
const LOOKS: u32 = 64;
/// The longest sleep before the thread looks again by itself.
const LONGEST_MS: u32 = 4;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static COMPARE: AtomicUsize = AtomicUsize::new(0);

/// How the waits ended: at once, while looking, after a sleep, by the title's own wait. And the sleeps, and those that
/// ran their whole time.
static ENDED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static SLEEPS: AtomicU64 = AtomicU64::new(0);
static TIMED_OUT: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    AtOnce,
    Looking,
    Slept,
    /// Not a wait for us: the title's function has to do it.
    Title,
}

/// What the wait is given besides the fence and the value.
#[repr(C)]
struct How {
    context: usize,
    compare: usize,
}

/// As the title's default compare function: 56 bits, so that a counter may go round.
fn reached(value: u64, expected: u64) -> bool {
    value.wrapping_sub(expected) & 0x0080_0000_0000_0000 == 0
}

/// Waits until `value` reaches `expected`. `sleep(seen)` returns once the value may differ from `seen`.
fn wait(value: &AtomicU64, expected: u64, mut sleep: impl FnMut(u64)) -> End {
    let look = || match value.load(Ordering::Acquire) {
        u64::MAX => Err(End::Title),
        now if reached(now, expected) => Err(End::AtOnce),
        now => Ok(now),
    };
    if let Err(end) = look() {
        return end;
    }
    for _ in 0..LOOKS {
        std::hint::spin_loop();
        match look() {
            Err(End::AtOnce) => return End::Looking,
            Err(end) => return end,
            Ok(_) => {}
        }
    }
    loop {
        match look() {
            Err(End::AtOnce) => return End::Slept,
            Err(end) => return end,
            Ok(seen) => sleep(seen),
        }
    }
}

/// The fence's value in memory, or `None` when the title's function has to wait.
///
/// # Safety
/// `fence` is null or a live fence of the title's and `how` null or what the title passes with it.
unsafe fn value_of<'a>(fence: *const c_void, how: *const How, compare: usize) -> Option<&'a AtomicU64> {
    if fence.is_null() || how.is_null() {
        return None;
    }
    // SAFETY: by contract; slot 12 of a fence's table gives its address.
    unsafe {
        if (*how).context != 0 || (*how).compare != compare {
            return None;
        }
        let table = *fence.cast::<*const usize>();
        let address: extern "system" fn(*const c_void) -> u64 = std::mem::transmute(*table.add(12));
        let at = address(fence);
        (at != 0 && at.is_multiple_of(8)).then(|| &*(at as *const AtomicU64))
    }
}

/// In place of the title's wait.
extern "system" fn waited(fence: *const c_void, expected: u64, how: *const How, mode: usize) {
    // SAFETY: the title's own arguments.
    let end = match unsafe { value_of(fence, how, COMPARE.load(Ordering::Relaxed)) } {
        None => End::Title,
        Some(value) => wait(value, expected, |seen| {
            SLEEPS.fetch_add(1, Ordering::Relaxed);
            #[cfg(windows)]
            if !winmac_gpu::fence_sleep::until_changed(value, seen, LONGEST_MS) {
                TIMED_OUT.fetch_add(1, Ordering::Relaxed);
            }
            #[cfg(not(windows))]
            let _ = seen;
        }),
    };
    let n = ENDED[end as usize].fetch_add(1, Ordering::Relaxed) + 1;
    if end == End::Title {
        // SAFETY: the detour stored the title's function, of this signature, before the first call came here.
        let original: extern "system" fn(*const c_void, u64, *const How, usize) =
            unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
        original(fence, expected, how, mode);
    } else if end == End::Slept && (n == 1 || n.is_multiple_of(4096)) {
        let [at_once, looking, slept, title] = [0, 1, 2, 3].map(|i| ENDED[i].load(Ordering::Relaxed));
        tracing::info!(
            at_once,
            looking,
            slept,
            title,
            sleeps = SLEEPS.load(Ordering::Relaxed),
            timed_out = TIMED_OUT.load(Ordering::Relaxed),
            "fence sleep: how the title's fence waits ended ({SWITCH})"
        );
    }
}

fn wanted(value: Option<&str>) -> bool {
    matches!(value.map(str::trim), Some("1" | "on" | "true" | "yes"))
}

/// Places the wait if [`SWITCH`] asks for it and the title's code is the code known.
///
/// # Safety
/// The title's image is mapped at `base` for `size` bytes and stays mapped; no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn install(base: usize, size: usize) {
    if !wanted(std::env::var(SWITCH).ok().as_deref()) {
        return;
    }
    if size < WAIT_AT + WAIT_ENTRY.len() {
        tracing::warn!(size, "fence sleep: the image is too small to be the known build");
        return;
    }
    let at = base + WAIT_AT;
    // SAFETY: inside the image, by contract.
    if unsafe { std::slice::from_raw_parts(at as *const u8, WAIT_ENTRY.len()) } != WAIT_ENTRY {
        tracing::warn!("fence sleep: the title's code is not the code known; nothing placed ({SWITCH})");
        return;
    }
    COMPARE.store(base + DEFAULT_COMPARE, Ordering::Relaxed);
    // SAFETY: whole pushes at a function's entry, a hook of its signature, and no title thread yet.
    match unsafe { winmac_loader::detour(at, &WAIT_ENTRY[..MOVED], &[], waited as *const () as usize, &ORIGINAL) } {
        Ok(()) => println!("fence wait     sleeps until the GPU is done ({SWITCH})"),
        Err(e) => tracing::warn!("fence sleep: nothing placed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_reached_as_the_title_compares() {
        assert!(reached(5, 5) && reached(6, 5) && !reached(4, 5));
        // The counter goes round after 56 bits.
        assert!(reached(3, 0x00FF_FFFF_FFFF_FFFE) && !reached(0x00FF_FFFF_FFFF_FFFE, 3));
    }

    #[test]
    fn a_wait_ends_as_soon_as_the_value_is_there() {
        let value = AtomicU64::new(9);
        assert_eq!(wait(&value, 9, |_| panic!("slept")), End::AtOnce);
        let mut sleeps = 0;
        let end = wait(&value, 12, |seen| {
            sleeps += 1;
            assert_eq!(seen, value.load(Ordering::Relaxed));
            value.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!((end, sleeps, value.load(Ordering::Relaxed)), (End::Slept, 3, 12));
    }

    #[test]
    fn a_lost_device_goes_to_the_title_before_and_during_a_wait() {
        let value = AtomicU64::new(u64::MAX);
        assert_eq!(wait(&value, 1, |_| panic!("slept")), End::Title);
        value.store(1, Ordering::Relaxed);
        assert_eq!(wait(&value, 2, |_| value.store(u64::MAX, Ordering::Relaxed)), End::Title);
    }

    extern "system" fn address(fence: *const c_void) -> u64 {
        // SAFETY: the test's fence: a table and the address after it.
        unsafe { *fence.cast::<u64>().add(1) }
    }

    #[test]
    fn only_plain_waits_are_ours() {
        let value = AtomicU64::new(4);
        let mut table = [0usize; 13];
        table[12] = address as *const () as usize;
        let fence_at = |at: u64| [table.as_ptr() as u64, at];
        let fence = fence_at(value.as_ptr() as u64);
        let find = |fence: &[u64; 2], context, compare| {
            // SAFETY: the test's own fence and arguments.
            unsafe { value_of(fence.as_ptr().cast(), &How { context, compare }, 0x77) }.map(AtomicU64::as_ptr)
        };
        assert_eq!(find(&fence, 0, 0x77), Some(value.as_ptr()));
        assert_eq!(find(&fence, 1, 0x77), None, "a context");
        assert_eq!(find(&fence, 0, 0x78), None, "another compare function");
        assert_eq!(find(&fence_at(0), 0, 0x77), None, "no address");
        assert_eq!(find(&fence_at(value.as_ptr() as u64 + 4), 0, 0x77), None, "not aligned");
        // SAFETY: nulls are allowed.
        assert!(unsafe { value_of(std::ptr::null(), &How { context: 0, compare: 0x77 }, 0x77) }.is_none());
        // SAFETY: as above.
        assert!(unsafe { value_of(fence.as_ptr().cast(), std::ptr::null(), 0x77) }.is_none());
    }

    #[cfg(windows)]
    #[test]
    fn the_hook_sleeps_until_another_thread_moves_the_value() {
        let value = AtomicU64::new(0);
        let mut table = [0usize; 13];
        table[12] = address as *const () as usize;
        let fence = [table.as_ptr() as u64, value.as_ptr() as u64];
        COMPARE.store(0x77, Ordering::Relaxed);
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(30));
                value.store(1, Ordering::Release);
            });
            waited(fence.as_ptr().cast(), 1, &How { context: 0, compare: 0x77 }, 0);
            assert_eq!(value.load(Ordering::Acquire), 1);
        });
        assert_eq!(ENDED[End::Slept as usize].load(Ordering::Relaxed), 1);
        // Nobody woke it: the value was stored by hand, and the time limit showed it.
        assert!(TIMED_OUT.load(Ordering::Relaxed) >= 1);
    }

    #[test]
    fn the_switch_is_off_unless_asked() {
        assert!(wanted(Some("1")) && wanted(Some(" on ")));
        assert!(!wanted(None) && !wanted(Some("0")) && !wanted(Some("")));
    }
}
