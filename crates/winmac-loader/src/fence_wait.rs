//! `WINMAC_FENCE_WAIT=1` (off unless set): a title thread that watches a word of memory with `monitorx`
//! and `mwaitx` sleeps until the word changes, instead of asking again and again.
//!
//! On the console the pair stops the core until something writes the watched line, or a short timer runs
//! out. The title waits for its GPU fences that way. Rosetta has neither instruction, and
//! [`crate::crash`] makes the second one a `pause` of a few nanoseconds: the thread then goes round its
//! loop for as long as the GPU works, with a call into the system on each round, and a core stays busy
//! (and warm) doing nothing.
//!
//! Before the title starts, [`translate`] finds the pairs and turns each instruction, with the register
//! set-up the compiler puts right before it, into a jump to code of ours. `monitorx` notes the address
//! and what stands there. `mwaitx` sleeps on that address while it still holds that value:
//!
//! - on the value of a live fence ([`Live`]) for [`FENCE_US`] at most, because whoever moves a
//!   fence wakes the sleeper ([`moved`]);
//! - on any other address for [`OTHER_US`] at most, because nobody says when it is written.
//!
//! The title looks at the word itself after every `mwaitx`, which may always end early, so a sleep that
//! ends for no reason costs one more round. The sleep is ntdll's `RtlWaitOnAddress`: it takes times under
//! a millisecond and, unlike `Sleep`, does not yield first (`WINMAC_SLEEP_DIRECT` has what that costs).
//!
//! A pair in another form than the ones [`setup`] knows is left to the crash handler, as before.
//! The idea comes from earlier GPL-3.0-or-later projects (see NOTICE).

use std::cell::Cell;
use std::ops::Range;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering, fence};

use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows_sys::Win32::System::Memory::{MEM_RELEASE, PAGE_EXECUTE_READ, VirtualFree, VirtualProtect};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use winmac_pe::{ImageInfo, layout::section_flags::MEM_EXECUTE};

/// The longest sleep on a live fence, in microseconds. Every move of a fence ends it, so this is only how
/// late the title sees its own time limit.
const FENCE_US: i64 = 1000;
/// The longest sleep on anything else: half the 100 us timer the console's waits set.
const OTHER_US: i64 = 50;
/// Room for each site's code; the longest is about 170 bytes.
const CODE_PER_SITE: usize = 256;

/// Which instruction a site is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Monitor,
    Wait,
}

impl Kind {
    /// The set-up's length, and with the instruction.
    const fn len(self) -> usize {
        match self {
            Kind::Monitor => 4 + 3,
            Kind::Wait => 7 + 3,
        }
    }
}

/// `xor reg, reg` for a 32-bit register's number, in either encoding.
fn cleared(code: &[u8], reg: u8) -> bool {
    matches!(code, [0x31 | 0x33, m] if *m == 0xc0 | reg << 3 | reg)
}

/// What `code` begins with: `ecx` and `edx` cleared and `monitorx`, or `ecx` given a constant, `eax`
/// cleared and `mwaitx`, the two of the set-up in either order. A jump takes five bytes and the
/// instructions alone have three.
pub(crate) fn setup(code: &[u8]) -> Option<Kind> {
    const EAX: u8 = 0;
    const ECX: u8 = 1;
    const EDX: u8 = 2;
    if let [a @ .., 0x0f, 0x01, 0xfa] = code.get(..Kind::Monitor.len())? {
        let (x, y) = a.split_at(2);
        return (cleared(x, ECX) && cleared(y, EDX) || cleared(x, EDX) && cleared(y, ECX)).then_some(Kind::Monitor);
    }
    if let [a @ .., 0x0f, 0x01, 0xfb] = code.get(..Kind::Wait.len())? {
        return (a[0] == 0xb9 && cleared(&a[5..], EAX) || cleared(&a[..2], EAX) && a[2] == 0xb9).then_some(Kind::Wait);
    }
    None
}

/// Whether a branch of the function that lands on each of `targets` would land inside a site at `at`.
pub(crate) fn entered(at: u32, kind: Kind, targets: &[u32]) -> bool {
    let inside: Range<u32> = at + 1..at + kind.len() as u32;
    targets.iter().any(|t| inside.contains(t))
}

type WaitOn = unsafe extern "system" fn(*const u8, *const u8, usize, *const i64) -> i32;
type WakeAll = unsafe extern "system" fn(*const u8);

/// ntdll's sleep on an address and its wake; `None` on a system without them.
fn calls() -> Option<(WaitOn, WakeAll)> {
    static CALLS: OnceLock<Option<(WaitOn, WakeAll)>> = OnceLock::new();
    *CALLS.get_or_init(|| {
        // SAFETY: constant names; ntdll is in every process, and the two have these signatures.
        unsafe {
            let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
            let wait = GetProcAddress(ntdll, c"RtlWaitOnAddress".as_ptr().cast())?;
            let wake = GetProcAddress(ntdll, c"RtlWakeAddressAll".as_ptr().cast())?;
            Some((
                std::mem::transmute::<unsafe extern "system" fn() -> isize, WaitOn>(wait),
                std::mem::transmute::<unsafe extern "system" fn() -> isize, WakeAll>(wake),
            ))
        }
    })
}

/// Whether an address is the value of a fence that is alive, whose every move calls [`moved`].
pub type Live = fn(usize) -> bool;
static LIVE: OnceLock<Live> = OnceLock::new();

/// Title threads asleep on a fence, or about to be.
static SLEEPERS: AtomicUsize = AtomicUsize::new(0);
/// Waits; of them ended by the word's change (or already changed), run out on a fence, and on another address.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

thread_local! {
    /// What this thread's last `monitorx` watches, and what stood there; address 0 for nothing.
    static WATCHED: Cell<(usize, u64)> = const { Cell::new((0, 0)) };
}

/// The bytes looked at from `at`: as many as lie in one piece there, up to eight.
fn width(at: usize) -> usize {
    match at {
        0..0x1_0000 => 0,
        _ if at.is_multiple_of(8) => 8,
        _ if at.is_multiple_of(4) => 4,
        _ => 0,
    }
}

/// The word at `at`, [`width`] bytes of it.
///
/// # Safety
/// `at` is readable and its width is not 0.
unsafe fn word(at: usize) -> u64 {
    // SAFETY: by the caller; aligned by `width`.
    unsafe {
        match width(at) {
            8 => (*(at as *const AtomicU64)).load(Ordering::Acquire),
            _ => (*(at as *const AtomicU32)).load(Ordering::Acquire).into(),
        }
    }
}

/// The title's `monitorx` on `at`.
extern "system" fn monitor(at: usize) {
    let old = match width(at) {
        0 => return WATCHED.set((0, 0)),
        // SAFETY: the title watches this address and reads it next.
        _ => unsafe { word(at) },
    };
    WATCHED.set((at, old));
}

/// The title's `mwaitx`.
extern "system" fn wait() {
    let (at, old) = WATCHED.replace((0, 0));
    if at == 0 {
        // Nothing is watched: the hint it is without `monitorx`.
        return std::hint::spin_loop();
    }
    let fenced = LIVE.get().is_some_and(|live| live(at));
    let ended = sleep(at, old, fenced, if fenced { FENCE_US } else { OTHER_US });
    count(if ended { 1 } else if fenced { 2 } else { 3 });
}

/// Sleeps while the word at `at` is `old`, for `us` microseconds at most. Whether it changed.
fn sleep(at: usize, old: u64, fenced: bool, us: i64) -> bool {
    let Some((wait, _)) = calls() else {
        std::hint::spin_loop();
        return true;
    };
    if fenced {
        SLEEPERS.fetch_add(1, Ordering::SeqCst);
        // Paired with [`moved`]: here the sleeper is counted and then the word is looked at (by the call),
        // there the word is written and then the count is looked at. One of the two sees the other.
        fence(Ordering::SeqCst);
    }
    // In units of 100 ns; below zero: from now on.
    let limit = -us * 10;
    // SAFETY: the word is the title's own, which it reads next; `old` has as many bytes.
    let status = unsafe { wait(at as *const u8, (&raw const old).cast(), width(at), &limit) };
    if fenced {
        SLEEPERS.fetch_sub(1, Ordering::SeqCst);
    }
    status == 0
}

/// The fence whose value lies at `at` has moved, or is about to go: wakes who sleeps on it.
pub fn moved(at: usize) {
    fence(Ordering::SeqCst);
    if SLEEPERS.load(Ordering::SeqCst) != 0
        && let Some((_, wake)) = calls()
    {
        // SAFETY: only the address is compared, nothing is read there.
        unsafe { wake(at as *const u8) }
    }
}

/// One wait ended as `how`; told each time their number has doubled, from about a thousand on.
fn count(how: usize) {
    COUNTS[how].fetch_add(1, Ordering::Relaxed);
    let n = COUNTS[0].fetch_add(1, Ordering::Relaxed) + 1;
    if n >= 1024 && n.is_power_of_two() {
        let [_, changed, fence, other] = COUNTS.each_ref().map(|c| c.load(Ordering::Relaxed));
        tracing::info!(waits = n, changed, ran_out_on_a_fence = fence, ran_out_elsewhere = other, "WINMAC_FENCE_WAIT");
    }
}

/// The code a site jumps to: its own set-up, then `to` called with every register and flag kept that a
/// call may change, then back to `resume`. `monitorx` has its address in `rax`.
fn emit(setup: &[u8], kind: Kind, to: u64, start: u64, resume: u64) -> Option<Vec<u8>> {
    let mut code = setup.to_vec();
    code.extend([0x9c, 0x50, 0x51, 0x52]); // pushfq; push rax, rcx, rdx
    code.extend([0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53]); // push r8 to r11
    // push rbp; mov rbp, rsp; and rsp, -16; sub rsp, 0x80: the call's 32 bytes and six registers of 16.
    code.extend([0x55, 0x48, 0x89, 0xe5, 0x48, 0x83, 0xe4, 0xf0, 0x48, 0x81, 0xec, 0x80, 0, 0, 0]);
    // movaps between [rsp + 0x20 + 16 i] and xmm i, for the registers a call may change.
    let vectors = |op: u8| (0..6u8).flat_map(move |i| [0x0f, op, 0x44 | i << 3, 0x24, 0x20 + 16 * i]);
    code.extend(vectors(0x29));
    if kind == Kind::Monitor {
        code.extend([0x48, 0x89, 0xc1]); // mov rcx, rax
    }
    code.extend([0x48, 0xb8]); // mov rax, to
    code.extend(to.to_le_bytes());
    code.extend([0xff, 0xd0]); // call rax
    code.extend(vectors(0x28));
    code.extend([0x48, 0x89, 0xec, 0x5d]); // mov rsp, rbp; pop rbp
    code.extend([0x41, 0x5b, 0x41, 0x5a, 0x41, 0x59, 0x41, 0x58]); // pop r11 to r8
    code.extend([0x5a, 0x59, 0x58, 0x9d]); // pop rdx, rcx, rax; popfq
    code.extend(crate::masked::jump(start + code.len() as u64, 5, resume)?);
    (code.len() <= CODE_PER_SITE).then_some(code)
}

/// Turns the sites of the image at `base` into jumps to code of their own: how many.
///
/// # Safety
/// The image is the loader's, `sites` lie in its code, and no title thread runs yet.
unsafe fn install(base: usize, image_size: usize, sites: &[(u32, Kind)]) -> usize {
    if sites.is_empty() || calls().is_none() {
        return 0;
    }
    let bytes = sites.len() * CODE_PER_SITE;
    let Ok(pool) = crate::tls::near_image(base, image_size, bytes) else { return 0 };
    let mut pending = Vec::new();
    for (index, &(rva, kind)) in sites.iter().enumerate() {
        let site = base + rva as usize;
        // SAFETY: the caller's sites lie in the mapped image whole.
        let original = unsafe { std::slice::from_raw_parts(site as *const u8, kind.len()) }.to_vec();
        if setup(&original) != Some(kind) {
            continue;
        }
        let to = match kind {
            Kind::Monitor => monitor as extern "system" fn(usize) as usize,
            Kind::Wait => wait as extern "system" fn() as usize,
        } as u64;
        let start = pool as usize + index * CODE_PER_SITE;
        let code = emit(&original[..kind.len() - 3], kind, to, start as u64, (site + kind.len()) as u64);
        let branch = crate::masked::jump(site as u64, kind.len(), start as u64);
        let (Some(code), Some(branch)) = (code, branch) else { continue };
        // SAFETY: this slot is ours, writable, and has room for the code.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), start as *mut u8, code.len()) };
        pending.push((rva, original, branch));
    }
    let mut protection = 0;
    // SAFETY: the new code is made executable and flushed before a branch to it is written.
    let ready = !pending.is_empty()
        && unsafe {
            VirtualProtect(pool.cast(), bytes, PAGE_EXECUTE_READ, &mut protection) != 0
                && FlushInstructionCache(GetCurrentProcess(), pool.cast(), bytes) != 0
        };
    let patch = |(rva, original, branch): &(u32, Vec<u8>, Vec<u8>)| crate::patch_code(base as u64, *rva, original, branch);
    let patched = if ready { pending.iter().filter(|p| patch(p)).count() } else { 0 };
    if patched == 0 {
        // SAFETY: no instruction of the title refers to it.
        unsafe { VirtualFree(pool.cast(), 0, MEM_RELEASE) };
    }
    patched
}

/// Finds and translates the pairs in the image at `base`, before the title starts: `(translated, found)`.
/// `live` says which addresses are fences whose moves are told to [`moved`].
pub fn translate(base: usize, info: &ImageInfo, live: Live) -> (usize, Vec<u32>) {
    // SAFETY: the loader's own mapped image, before the title runs.
    let image = unsafe { std::slice::from_raw_parts(base as *const u8, info.size_of_image as usize) };
    let sites = crate::amd_sites::fence_waits(image, info);
    let _ = LIVE.set(live);
    debug_assert!(sites.iter().all(|&(rva, _)| {
        info.sections.iter().any(|s| s.characteristics & MEM_EXECUTE != 0 && rva >= s.rva && rva - s.rva < s.virtual_size)
    }));
    // SAFETY: as above; the finder gives whole sequences inside the image's code.
    let n = unsafe { install(base, info.size_of_image as usize, &sites) };
    (n, sites.into_iter().map(|(rva, _)| rva).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};

    const MONITOR: [u8; 7] = [0x31, 0xc9, 0x31, 0xd2, 0x0f, 0x01, 0xfa];
    const WAIT: [u8; 10] = [0xb9, 2, 0, 0, 0, 0x31, 0xc0, 0x0f, 0x01, 0xfb];

    #[test]
    fn only_the_whole_sequences_are_known() {
        assert_eq!(setup(&MONITOR), Some(Kind::Monitor));
        assert_eq!(setup(&[0x33, 0xd2, 0x33, 0xc9, 0x0f, 0x01, 0xfa, 0x90]), Some(Kind::Monitor));
        assert_eq!(setup(&WAIT), Some(Kind::Wait));
        assert_eq!(setup(&[0x33, 0xc0, 0xb9, 0, 0, 0, 0, 0x0f, 0x01, 0xfb]), Some(Kind::Wait));
        for sequence in [&MONITOR[..], &WAIT] {
            for i in (0..sequence.len()).filter(|&i| sequence != WAIT || !(1..5).contains(&i)) {
                let mut other = sequence.to_vec();
                other[i] ^= 4;
                assert_eq!(setup(&other), None, "byte {i} of {sequence:x?}");
            }
            assert_eq!(setup(&sequence[..sequence.len() - 1]), None);
        }
        // `ecx` twice.
        assert_eq!(setup(&[0x31, 0xc9, 0x33, 0xc9, 0x0f, 0x01, 0xfa]), None);
    }

    #[test]
    fn a_site_that_is_jumped_into_is_seen() {
        assert!(!entered(0x100, Kind::Monitor, &[0x100, 0x107, 0xff]));
        assert!(entered(0x100, Kind::Monitor, &[0x104]));
        assert!(entered(0x100, Kind::Wait, &[0x109]) && !entered(0x100, Kind::Wait, &[0x10a]));
    }

    #[test]
    fn a_word_is_looked_at_only_where_it_lies_whole() {
        assert_eq!([0, 0xfff8, 0x1_0000, 0x1_0004, 0x1_0002, 0x1_0001].map(width), [0, 0, 8, 4, 0, 0]);
    }

    /// The title's loop in small: watch, look, wait. Every register and flag is what the instructions
    /// leave, `xmm0` to `xmm5` included.
    #[test]
    fn a_translated_pair_waits_and_keeps_every_register() {
        // extern "system" fn(watched, out): out[0..8] = rax, rcx, rdx, r8 to r11, flags; then xmm0 to xmm5.
        let mut code = vec![0x48, 0x89, 0xc8, 0x49, 0x89, 0xd3]; // mov rax, rcx; mov r11, rdx
        code.extend([0x53, 0x41, 0x54, 0x4d, 0x89, 0xdc]); // push rbx; push r12; mov r12, r11
        for (i, reg) in (8..=11u8).enumerate() {
            code.extend([0x49, 0xb8 + (reg - 8)]); // mov r8 to r11, a number each
            code.extend((0x1111_2222_3333_4444u64 * (i as u64 + 1)).to_le_bytes());
        }
        for i in 0..6u8 {
            code.extend([0x66, 0x4d, 0x0f, 0x6e, 0xc0 | i << 3 | i % 4]); // movq xmm (8 + i), r8 to r11
            code.extend([0x41, 0x0f, 0x28, 0xc0 | i << 3 | i]); // movaps xmm i, xmm (8 + i)
        }
        let monitor_at = code.len() as u32;
        code.extend(MONITOR);
        let wait_at = code.len() as u32;
        code.extend(WAIT);
        code.push(0x9c); // pushfq
        for (i, op) in [[0x49, 0x44], [0x49, 0x4c], [0x49, 0x54], [0x4d, 0x44], [0x4d, 0x4c], [0x4d, 0x54], [0x4d, 0x5c]].iter().enumerate() {
            code.extend([op[0], 0x89, op[1], 0x24, 8 * i as u8]); // mov [r12 + 8 i], register
        }
        code.extend([0x58, 0x49, 0x89, 0x44, 0x24, 56]); // pop rax; mov [r12 + 56], rax
        for i in 0..6u8 {
            code.extend([0x66, 0x41, 0x0f, 0xd6, 0x44 | i << 3, 0x24, 64 + 8 * i]); // movq [r12 + 64 + 8 i], xmm i
        }
        code.extend([0x41, 0x5c, 0x5b, 0xc3]); // pop r12; pop rbx; ret
        let watched = AtomicU64::new(5);
        // SAFETY: a page of our own code.
        unsafe {
            let page = VirtualAlloc(std::ptr::null(), 4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!page.is_null());
            std::ptr::copy_nonoverlapping(code.as_ptr(), page.cast(), code.len());
            let mut old = 0;
            assert_ne!(VirtualProtect(page, 4096, PAGE_EXECUTE_READ, &mut old), 0);
            let sites = [(monitor_at, Kind::Monitor), (wait_at, Kind::Wait)];
            assert_eq!(install(page as usize, 4096, &sites), 2);
            let run: extern "system" fn(*const AtomicU64, *mut u64) = std::mem::transmute(page);
            for _ in 0..50 {
                let mut out = [0u64; 14];
                let began = Instant::now();
                run(&watched, out.as_mut_ptr());
                assert!(began.elapsed() < Duration::from_secs(1));
                let n = |i: u64| 0x1111_2222_3333_4444u64 * i;
                assert_eq!(out[..7], [0, 2, 0, n(1), n(2), n(3), n(4)]);
                // Zero and parity are set and carry, sign and overflow are not, as after `xor eax, eax`.
                assert_eq!(out[7] & 0x8c5, 0x44);
                assert_eq!(out[8..], [n(1), n(2), n(3), n(4), n(1), n(2)]);
            }
        }
    }

    /// A move of a fence reaches the sleeper whenever it comes: before it looks, while it goes to sleep, and
    /// long after. A wake that is lost would sleep the whole two seconds.
    #[test]
    fn no_move_of_a_fence_is_lost() {
        const ROUNDS: u64 = 20_000;
        let (value, seen) = (AtomicU64::new(0), AtomicU64::new(0));
        let at = &raw const value as usize;
        std::thread::scope(|s| {
            s.spawn(|| {
                for n in 1..=ROUNDS {
                    while seen.load(Ordering::Acquire) != n - 1 {
                        std::thread::yield_now();
                    }
                    let due = Instant::now() + Duration::from_nanos(n * 7919 % 60_000);
                    while Instant::now() < due {
                        std::hint::spin_loop();
                    }
                    value.store(n, Ordering::Release);
                    moved(at);
                }
            });
            let mut old = 0;
            while old < ROUNDS {
                let began = Instant::now();
                sleep(at, old, true, 2_000_000);
                assert!(began.elapsed() < Duration::from_millis(1500), "round {old}: the wake was lost");
                old = value.load(Ordering::Acquire);
                seen.store(old, Ordering::Release);
            }
        });
    }

    /// While the GPU works for eight milliseconds, the thread goes round its loop a few times, not some
    /// hundred thousand times.
    #[test]
    fn a_long_wait_takes_few_rounds() {
        let value = AtomicU64::new(0);
        let at = &raw const value as usize;
        let mut rounds = 0;
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(8));
                value.store(1, Ordering::Release);
                moved(at);
            });
            while value.load(Ordering::Acquire) == 0 {
                sleep(at, 0, true, FENCE_US);
                rounds += 1;
            }
        });
        println!("{rounds} rounds");
        assert!(rounds < 1000);
    }

    #[test]
    fn a_sleep_ends_by_itself_and_at_once_when_the_word_has_changed() {
        let value = AtomicU64::new(7);
        let at = &raw const value as usize;
        let began = Instant::now();
        assert!(!sleep(at, 7, false, 20_000), "nothing changed");
        assert!(began.elapsed() >= Duration::from_millis(10));
        let began = Instant::now();
        assert!(sleep(at, 6, false, 2_000_000), "changed before");
        assert!(began.elapsed() < Duration::from_secs(1));
        // Four bytes: what lies behind them does not count.
        let pair = [AtomicU32::new(1), AtomicU32::new(2)];
        let second = &raw const pair[1] as usize;
        if width(second) == 4 {
            // SAFETY: our own word.
            assert_eq!(unsafe { word(second) }, 2);
            assert!(!sleep(second, 2, false, 1_000));
        }
    }
}
