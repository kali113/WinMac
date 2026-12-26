//! `WINMAC_QUEUE_TURN=1` (off unless set; the supported build only): a thread that waits for its turn in one of the
//! title's queues gives up its core. Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! The title's put takes a place in the queue with one 16-bit counter (`+12h`), writes its entry there, and opens the
//! places in order with a second one (`+14h`): it repeats `lock cmpxchg` with no pause until the place before its own
//! is open. When the thread ahead has lost its core between the two, every thread behind it keeps a core busy, and the
//! one they wait for may not get any. Here the same exchange is tried with pauses, then with yields, and then the
//! thread sleeps on the counter until the one ahead has moved it. Places, order and entries stay the title's.

use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering};

const SWITCH: &str = "WINMAC_QUEUE_TURN";

/// The put's entry, its test of a full queue, the wait, and the way out after it.
const PUT: (usize, [u8; 10]) = (0x24_25D0, [0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x20]);
const FULL_TEST: (usize, [u8; 10]) = (0x24_26B9, [0x0F, 0xB7, 0x46, 0x10, 0x66, 0x39, 0xD0, 0x75, 0x01, 0xCC]);
/// `again: mov eax, edi; lock cmpxchg [rsi+14h], dx; jne again`.
const WAIT: (usize, [u8; 10]) = (0x24_26C3, [0x89, 0xF8, 0x66, 0xF0, 0x0F, 0xB1, 0x56, 0x14, 0x75, 0xF6]);
const WAY_OUT: (usize, [u8; 11]) = (0x24_26CD, [0x48, 0x83, 0xC4, 0x20, 0x5B, 0x5D, 0x5F, 0x5E, 0x41, 0x5E, 0xC3]);

/// Tries with a pause between them, then tries with a yield, before the first sleep.
const PAUSES: u32 = 64;
const YIELDS: u32 = 16;
/// The longest sleep before the thread tries again by itself.
const LONGEST_MS: u32 = 2;

/// Threads asleep on a counter, or about to be.
static ASLEEP: AtomicU32 = AtomicU32::new(0);
/// Turns that had to sleep.
static SLEPT: AtomicU64 = AtomicU64::new(0);

#[cfg(windows)]
fn sleep(counter: &AtomicU16, before: u16) {
    use windows_sys::Win32::System::Threading::WaitOnAddress;
    ASLEEP.fetch_add(1, Ordering::SeqCst);
    let seen = counter.load(Ordering::SeqCst);
    if seen != before {
        // SAFETY: both are two aligned bytes that live through the call.
        unsafe { WaitOnAddress(counter.as_ptr().cast(), (&raw const seen).cast(), 2, LONGEST_MS) };
    }
    ASLEEP.fetch_sub(1, Ordering::SeqCst);
}

#[cfg(not(windows))]
fn sleep(_: &AtomicU16, _: u16) {
    std::thread::sleep(std::time::Duration::from_millis(u64::from(LONGEST_MS)));
}

/// Moves `counter` from `before` to `own` once it is `before`, and wakes who sleeps on it. Returns the tries that
/// failed.
fn take_turn(counter: &AtomicU16, before: u16, own: u16) -> u32 {
    let mut failed = 0u32;
    while counter.compare_exchange(before, own, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        match failed {
            n if n < PAUSES => std::hint::spin_loop(),
            n if n < PAUSES + YIELDS => std::thread::yield_now(),
            _ => sleep(counter, before),
        }
        failed = failed.saturating_add(1);
    }
    #[cfg(windows)]
    if ASLEEP.load(Ordering::SeqCst) != 0 {
        // SAFETY: only the address is used.
        unsafe { windows_sys::Win32::System::Threading::WakeByAddressAll(counter.as_ptr().cast()) };
    }
    failed
}

/// What the stub calls: the queue's second counter, the place before this thread's, and its own.
extern "system" fn turn(counter: usize, before: u32, own: u32) {
    // SAFETY: the counter in the title's live queue; its own `lock cmpxchg` needs it aligned as well.
    let failed = take_turn(unsafe { &*(counter as *const AtomicU16) }, before as u16, own as u16);
    if failed > PAUSES + YIELDS {
        let n = SLEPT.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            tracing::info!("queue turn: a thread slept until its turn in a queue of the title's ({n} so far; {SWITCH})");
        }
    }
}

/// Stands for the wait: `turn(rsi + 14h, di, dx)`, then `eax` as the wait leaves it. Only the way out follows, which
/// reads no other register a call may change.
fn stub() -> Vec<u8> {
    let mut code = vec![
        0x44, 0x0F, 0xB7, 0xC2, // movzx r8d, dx
        0x0F, 0xB7, 0xD7, // movzx edx, di
        0x48, 0x8D, 0x4E, 0x14, // lea rcx, [rsi+14h]
        0x48, 0x83, 0xEC, 0x28, // sub rsp, 28h
        0x48, 0xB8, // mov rax, turn
    ];
    code.extend((turn as *const () as u64).to_le_bytes());
    code.extend([
        0xFF, 0xD0, // call rax
        0x48, 0x83, 0xC4, 0x28, // add rsp, 28h
        0x89, 0xF8, // mov eax, edi
        0xC3, // ret
    ]);
    code
}

fn wanted(value: Option<&str>) -> bool {
    matches!(value.map(str::trim), Some("1" | "on" | "true" | "yes"))
}

/// Compares the code around the wait and puts the stub in its place.
///
/// # Safety
/// The title's image, or a test's copy of the put, is mapped at `base`; no thread runs that code yet.
#[cfg(windows)]
unsafe fn place(base: usize) -> Result<(), String> {
    for (at, bytes) in [(PUT.0, &PUT.1[..]), (FULL_TEST.0, &FULL_TEST.1), (WAY_OUT.0, &WAY_OUT.1)] {
        // SAFETY: by contract.
        if unsafe { std::slice::from_raw_parts((base + at) as *const u8, bytes.len()) } != bytes {
            return Err(format!("the code at title+{at:#x} is not the code known"));
        }
    }
    // SAFETY: ten bytes of whole instructions, entered at the first one only; the stub does what they did.
    unsafe { crate::detour::call_stub(base + WAIT.0, &WAIT.1, &stub()) }.map_err(|e| e.to_string())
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
    if size < WAY_OUT.0 + WAY_OUT.1.len() {
        tracing::warn!(size, "queue turn: the image is too small to be the known build");
        return;
    }
    // SAFETY: the caller's promise.
    match unsafe { place(base) } {
        Ok(()) => tracing::info!("queue turn: a thread waiting for its turn gives up its core ({SWITCH})"),
        Err(e) => tracing::warn!("queue turn: nothing placed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_are_taken_in_order_by_threads_that_come_in_any_order() {
        // 8 threads take 4,000 places between them and open them in order, once round the 16-bit counter's end.
        let places = AtomicU16::new(u16::MAX - 1000);
        let open = AtomicU16::new(u16::MAX - 1000);
        let inside = AtomicU64::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for i in 0..500 {
                        let before = places.fetch_add(1, Ordering::SeqCst);
                        if i % 50 == 0 {
                            // Loses its core with a place taken.
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                        take_turn(&open, before, before.wrapping_add(1));
                        inside.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
        });
        assert_eq!(inside.load(Ordering::Relaxed), 4000);
        assert_eq!(open.load(Ordering::Relaxed), (u16::MAX - 1000).wrapping_add(4000));
    }

    #[test]
    fn a_free_turn_is_taken_at_the_first_try() {
        let open = AtomicU16::new(7);
        assert_eq!(take_turn(&open, 7, 8), 0);
        assert_eq!(open.load(Ordering::Relaxed), 8);
    }

    #[cfg(windows)]
    #[test]
    fn the_patched_put_leaves_the_queue_and_the_registers_as_the_title_s() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
        type Run = extern "system" fn(*const AtomicU16, u32, u32) -> u32;
        // The put's frame and way out around its wait, entered with (queue, place before, own place).
        let made = |patched: bool| -> Run {
            // SAFETY: a fresh allocation, written before anything runs it.
            unsafe {
                let base = VirtualAlloc(std::ptr::null(), 0x24_3000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as usize;
                assert_ne!(base, 0);
                let write = |at: usize, bytes: &[u8]| std::ptr::copy_nonoverlapping(bytes.as_ptr(), (base + at) as *mut u8, bytes.len());
                write(PUT.0, &PUT.1);
                // mov rsi, rcx; mov edi, edx; mov edx, r8d; jmp the wait
                write(PUT.0 + PUT.1.len(), &[0x48, 0x89, 0xCE, 0x89, 0xD7, 0x44, 0x89, 0xC2, 0xE9]);
                let from = PUT.0 + PUT.1.len() + 13;
                write(from - 4, &((WAIT.0 - from) as u32).to_le_bytes());
                write(FULL_TEST.0, &FULL_TEST.1);
                write(WAIT.0, &WAIT.1);
                write(WAY_OUT.0, &WAY_OUT.1);
                if patched {
                    place(base).unwrap();
                    assert!(place(base).is_err(), "once only");
                }
                std::mem::transmute(base + PUT.0)
            }
        };
        let (title, ours) = (made(false), made(true));
        for (before, own) in [(0u16, 1u16), (41, 42), (u16::MAX, 0)] {
            let answers = [title, ours].map(|run| {
                let queue = [const { AtomicU16::new(0x5A5A) }; 16];
                queue[10].store(before, Ordering::Relaxed);
                // The upper halves of the arguments are not the title's to rely on.
                let answer = run(queue.as_ptr(), 0xABCD_0000 | u32::from(before), 0x1234_0000 | u32::from(own));
                (answer, queue.map(|w| w.into_inner()))
            });
            assert_eq!(answers[0], answers[1], "{before} to {own}");
            assert_eq!(answers[1].1[10], own);
        }
        // Threads through the patched code itself.
        let queue = [const { AtomicU16::new(0) }; 16];
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..500 {
                        let before = queue[9].fetch_add(1, Ordering::SeqCst);
                        ours(queue.as_ptr(), u32::from(before), u32::from(before) + 1);
                    }
                });
            }
        });
        assert_eq!(queue[10].load(Ordering::Relaxed), 2000);
    }

    #[test]
    fn the_known_code_joins_up() {
        assert_eq!(FULL_TEST.0 + FULL_TEST.1.len(), WAIT.0);
        assert_eq!(WAIT.0 + WAIT.1.len(), WAY_OUT.0);
    }

    #[test]
    fn the_switch_is_off_unless_asked() {
        assert!(wanted(Some("1")) && !wanted(None) && !wanted(Some("0")) && !wanted(Some("")));
    }
}
