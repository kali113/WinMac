//! macOS port (`WINMAC_TASK_YIELDS`; off unless set): two of the title's
//! `Sleep(0)` in the middle of its frame's work return at once.
//!
//! Two of the title's functions begin by taking a flag, and the thread that
//! takes it gives up its core with `Sleep(0)` before it goes on. Both run
//! once a frame while other threads wait for what they do: the first inside
//! a recording task. Neither goes back to look at the flag, so the yield is
//! no part of a loop that waits. Wine makes `Sleep(0)` a `sched_yield`, and
//! on macOS that can hold the thread back for a scheduler quantum (10 ms)
//! while every core is busy.
//!
//! `1` leaves out the one in the recording task, `2` the second as well.
//! Each is known by the address it returns to, and only where the title's
//! code there is the code known here (the call, the flag's taking and the
//! jump to `Sleep`), compared once byte by byte. Any other `Sleep(0)`, and
//! any other build of the title, keeps its yield: threads spin on some.
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};

use crate::runtime;

/// The switch.
const SWITCH: &str = "WINMAC_TASK_YIELDS";

/// The two places: what the call returns to, from the title's base, and the
/// call before it. Both call the taking of the flag ([`SHARED`]).
const PLACES: [(usize, [u8; 5]); 2] =
    [(0x0098_6b03, [0xe8, 0x1d, 0x8f, 0x79, 0xff]), (0x032b_59a8, [0xe8, 0x78, 0xa0, 0xe6, 0xfc])];

/// Where both calls go.
#[cfg(test)]
const TAKE_FLAG: usize = 0x0011_fa20;

/// The title's code they share.
const SHARED: [(usize, &[u8]); 2] = [
    // The end of the flag's taking: lock cmpxchg [rcx + rdx], r8b; je to the piece below; ret
    (0x0011_fa40, &[0xf0, 0x44, 0x0f, 0xb0, 0x04, 0x11, 0x0f, 0x84, 0x44, 0x14, 0xe9, 0x04, 0xc3]),
    // xor ecx, ecx; jmp [the import of Sleep]
    (0x04fb_0e90, &[0x31, 0xc9, 0x48, 0xff, 0x25, 0xff, 0x2c, 0x7e, 0x01]),
];

/// How many of [`PLACES`] a value of the switch leaves out.
fn parse(value: Option<&str>) -> usize {
    match value {
        Some("1") => 1,
        Some("2") => 2,
        _ => 0,
    }
}

fn places() -> usize {
    static PLACES_ON: OnceLock<usize> = OnceLock::new();
    *PLACES_ON.get_or_init(|| {
        let places = parse(std::env::var(SWITCH).ok().as_deref());
        if places > 0 {
            tracing::info!("{SWITCH}={places}: that many of the title's yields in the middle of its frame's work return at once");
        }
        places
    })
}

pub(crate) fn on() -> bool {
    places() > 0
}

/// Whether the title's code at place `k` is the code known; `read` gives the
/// byte at an offset in its image.
fn known(k: usize, read: impl Fn(usize) -> Option<u8>) -> bool {
    let (back, call) = &PLACES[k];
    let is = |at: usize, code: &[u8]| code.iter().enumerate().all(|(i, &byte)| read(at + i) == Some(byte));
    is(back - call.len(), call) && SHARED.iter().all(|(at, code)| is(*at, code))
}

/// Not looked at yet, the code known, another code.
const NEW: u8 = 0;
const KNOWN: u8 = 1;
const OTHER: u8 = 2;

/// Which place `offset` is, among the first `places`.
fn place(offset: usize, places: usize) -> Option<usize> {
    PLACES[..places].iter().position(|&(back, _)| back == offset)
}

/// Whether the title's `Sleep(0)` that returns to `caller` is left out.
pub(crate) fn leave_out(caller: usize) -> bool {
    static STATE: [AtomicU8; PLACES.len()] = [const { AtomicU8::new(NEW) }; PLACES.len()];
    static LEFT_OUT: [AtomicU64; PLACES.len()] = [const { AtomicU64::new(0) }; PLACES.len()];
    let Some(base) = runtime::main_image() else { return false };
    let Some(k) = caller.checked_sub(base).and_then(|offset| place(offset, places())) else { return false };
    let state = match STATE[k].load(Relaxed) {
        NEW => {
            // The caller is this image's code at that offset; the rest of it is looked up inside the image only.
            let size = image_size(base);
            // SAFETY: a byte inside the title's mapped image, which stays mapped.
            let same = known(k, |at| (at < size).then(|| unsafe { ((base + at) as *const u8).read_volatile() }));
            if same {
                tracing::info!("{SWITCH}: the yield at title+{:#x} is the one known and is left out", PLACES[k].0);
            } else {
                tracing::warn!("{SWITCH}: the title's code at title+{:#x} is another; its yield stays", PLACES[k].0);
            }
            let state = if same { KNOWN } else { OTHER };
            STATE[k].store(state, Relaxed);
            state
        }
        state => state,
    };
    if state != KNOWN {
        return false;
    }
    let n = LEFT_OUT[k].fetch_add(1, Relaxed) + 1;
    if n >= 1024 && n.is_power_of_two() {
        tracing::info!("{SWITCH}: {n} yields at title+{:#x} left out so far", PLACES[k].0);
    }
    true
}

/// The size of the image mapped at `base`, by its own headers.
fn image_size(base: usize) -> usize {
    // SAFETY: a mapped image keeps its headers: the offset of the PE header at 0x3c, the image's size 0x50 into it.
    unsafe {
        let pe = ((base + 0x3c) as *const u32).read_unaligned() as usize;
        ((base + pe + 0x50) as *const u32).read_unaligned() as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_unless_one_or_two() {
        for value in [None, Some(""), Some("0"), Some("on"), Some("3")] {
            assert_eq!(parse(value), 0, "{value:?}");
        }
        assert_eq!((parse(Some("1")), parse(Some("2"))), (1, 2));
    }

    #[test]
    fn a_place_counts_only_when_asked_for_and_only_at_its_own_address() {
        let [first, second] = PLACES.map(|(back, _)| back);
        assert_eq!((place(first, 0), place(first, 1), place(second, 1), place(second, 2)), (None, Some(0), None, Some(1)));
        for off in [first - 5, first + 1, second + 0x1_0000, 0] {
            assert_eq!(place(off, 2), None);
        }
    }

    /// The pieces lead from one to the next: each call to the flag's taking,
    /// and that one's jump to the `Sleep`.
    #[test]
    fn the_code_known_is_a_call_a_flag_and_a_yield() {
        let target = |end: usize, rel: [u8; 4]| end.wrapping_add_signed(i32::from_le_bytes(rel) as isize);
        for (back, call) in PLACES {
            assert_eq!((call[0], target(back, call[1..].try_into().unwrap())), (0xe8, TAKE_FLAG));
        }
        let (at, code) = SHARED[0];
        assert_eq!(target(at + 12, code[8..12].try_into().unwrap()), SHARED[1].0);
    }

    /// One byte that differs, in any piece, or a piece past the image's end
    /// keeps the yield.
    #[test]
    fn another_build_keeps_its_yield() {
        for (k, (back, call)) in PLACES.iter().enumerate() {
            let pieces = [(back - 5, &call[..]), SHARED[0], SHARED[1]];
            let byte = |at: usize| pieces.iter().find_map(|(start, code)| code.get(at.checked_sub(*start)?).copied());
            assert!(known(k, byte));
            assert!(!known(1 - k, byte), "the other call is not there");
            for (start, code) in pieces {
                for at in start..start + code.len() {
                    assert!(!known(k, |a| byte(a).map(|b| if a == at { !b } else { b })));
                    assert!(!known(k, |a| byte(a).filter(|_| a != at)));
                }
            }
        }
    }

    #[test]
    fn a_caller_outside_the_title_keeps_its_yield() {
        assert!(!leave_out(0));
        assert!(!leave_out(a_caller_outside_the_title_keeps_its_yield as *const () as usize));
    }
}
