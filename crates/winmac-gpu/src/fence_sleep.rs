//! Threads that sleep until a fence's value changes, and the wake [`crate::fence::set`] gives them.
//!
//! A title may read a fence's value straight from memory (`ID3D12Fence` slot 0x60 hands out the address). Then no call
//! of ours tells us that it waits, and its own wait looks again and again. `WINMAC_FENCE_SLEEP=1` (the hook in
//! `apps/winmac/src/fence_sleep.rs`) sleeps here instead. With nobody asleep a fence's Signal costs one barrier and one load more.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

/// Threads asleep in [`until_changed`], or about to be.
static ASLEEP: AtomicU32 = AtomicU32::new(0);

/// Sleeps until `value` is not `seen` any more and a fence's Signal said so, at most `ms`. True: woken, or the value had
/// changed already. False: the time ran out. A wake can come early, so the caller reads the value again.
#[cfg(windows)]
pub fn until_changed(value: &AtomicU64, seen: u64, ms: u32) -> bool {
    use windows_sys::Win32::System::Threading::WaitOnAddress;
    ASLEEP.fetch_add(1, Ordering::SeqCst);
    // Before the value is compared: a Signal either sees this thread counted, or its value is seen here.
    fence(Ordering::SeqCst);
    // SAFETY: both are eight aligned bytes that live through the call.
    let woken = unsafe { WaitOnAddress(value.as_ptr().cast(), (&raw const seen).cast(), 8, ms) } != 0;
    ASLEEP.fetch_sub(1, Ordering::SeqCst);
    woken
}

/// `value` was just stored: whoever sleeps on it looks again.
#[inline]
pub(crate) fn changed(value: &AtomicU64) {
    fence(Ordering::SeqCst);
    if ASLEEP.load(Ordering::Relaxed) != 0 {
        #[cfg(windows)]
        // SAFETY: only the address is used.
        unsafe {
            windows_sys::Win32::System::Threading::WakeByAddressAll(value.as_ptr().cast())
        };
    }
    #[cfg(not(windows))]
    let _ = value;
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Until a thread sleeps here. Other tests may sleep too, so this only bounds the start.
    fn someone_asleep() {
        let began = Instant::now();
        while ASLEEP.load(Ordering::SeqCst) == 0 && began.elapsed() < Duration::from_secs(5) {
            std::thread::yield_now();
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    #[test]
    fn a_fence_signal_wakes_the_sleeper_long_before_its_time_is_up() {
        use crate::object::{This, slot};
        let mut f = std::ptr::null();
        assert_eq!(crate::fence::create(std::ptr::null(), 1, 0, &crate::fence::FENCE_IIDS[0], &mut f), 0);
        let at = slot::<extern "system" fn(This) -> u64>(f, 0x60)(f) as usize;
        let sleeper = std::thread::spawn(move || {
            // SAFETY: the fence's value; the fence is released after the join.
            let value = unsafe { &*(at as *const AtomicU64) };
            let began = Instant::now();
            let mut woken = true;
            while value.load(Ordering::Acquire) != 2 {
                woken = until_changed(value, 1, 20_000);
            }
            (woken, began.elapsed())
        });
        someone_asleep();
        assert_eq!(slot::<extern "system" fn(This, u64) -> i32>(f, 0x50)(f, 2), 0);
        let (woken, took) = sleeper.join().unwrap();
        assert!(woken && took < Duration::from_secs(10), "woken {woken} after {took:?}");
        assert_eq!(slot::<extern "system" fn(This) -> u32>(f, 0x10)(f), 0);
    }

    #[test]
    fn a_changed_value_is_not_slept_on_and_an_unchanged_one_times_out() {
        let value = AtomicU64::new(7);
        let began = Instant::now();
        assert!(until_changed(&value, 6, 20_000));
        assert!(began.elapsed() < Duration::from_secs(10));
        assert!(!until_changed(&value, 7, 5));
    }

    #[test]
    fn no_wake_is_lost_between_the_look_and_the_sleep() {
        // One thread counts up and wakes, one follows it. A lost wake would cost its whole 10 s.
        let value = AtomicU64::new(0);
        let began = Instant::now();
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut seen = 0;
                while seen < 20_000 {
                    until_changed(&value, seen, 10_000);
                    seen = value.load(Ordering::Acquire);
                }
            });
            for n in 1..=20_000 {
                value.store(n, Ordering::Release);
                changed(&value);
                if n % 64 == 0 {
                    std::thread::yield_now();
                }
            }
        });
        assert!(began.elapsed() < Duration::from_secs(9), "{:?}", began.elapsed());
    }
}
