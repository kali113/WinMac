//! mac (`WINMAC_COPY_DIRECT=1`, off unless set): the title's short `memcpy` and `memmove` calls are done here instead
//! of in Wine's C runtime.
//!
//! Wine's copy first brings the target to a 16-byte boundary with single string instructions and then takes a branch
//! for each bit of the length, which is slow for the few dozen bytes most of the title's copies have, and slower still
//! under Rosetta. Here a short copy reads its head and its tail in whole vectors, which overlap in the middle, and
//! then writes both. Everything is read before anything is written, so source and target may overlap. A longer copy
//! goes 64 bytes at a time while the two don't overlap, and one that does, or is past [`LONG`], is Wine's as before.
//!
//! The idea is adapted from earlier GPL-3.0-or-later projects (see NOTICE).

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// Sixteen bytes in one register.
#[cfg(target_arch = "x86_64")]
type V = core::arch::x86_64::__m128i;
#[cfg(not(target_arch = "x86_64"))]
type V = u128;
type Copy = unsafe extern "system-unwind" fn(*mut u8, *const u8, usize) -> *mut u8;

/// Copies longer than this are the C runtime's: from here on both take the same time.
const LONG: usize = 2048;

/// The C runtime's `memcpy` and `memmove`, for the title's imports bound straight to ours.
static HOST: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];

/// Whether the switch is on. Only in an x86-64 build: in an ARM64EC one a call from the title into our code costs more
/// than a short copy.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = cfg!(target_arch = "x86_64") && std::env::var_os("WINMAC_COPY_DIRECT").is_some_and(|v| v == "1");
        if on {
            println!("title copies: short ones without Wine (WINMAC_COPY_DIRECT=1)");
        }
        on
    })
}

/// What the title's import of `memcpy` (0) or `memmove` (1) is bound to with the switch on, given the C runtime's.
pub(crate) fn import(which: usize, host: usize) -> usize {
    HOST[which].store(host, Relaxed);
    [title::<0> as *const () as usize, title::<1> as *const () as usize][which]
}

unsafe extern "system-unwind" fn title<const WHICH: usize>(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    // SAFETY: the title's own arguments, and the function noted by `import` before it ran.
    unsafe { copy(to, from, n, HOST[WHICH].load(Relaxed)) }
}

/// Reads and writes the first and the last `size_of::<T>()` bytes; `T` is at most `n` and at least half of it.
#[inline(always)]
unsafe fn ends<T: std::marker::Copy>(to: *mut u8, from: *const u8, n: usize) {
    let last = n - size_of::<T>();
    // SAFETY: by the caller, `n` bytes are there on both sides.
    unsafe {
        let (a, b) = (from.cast::<T>().read_unaligned(), from.add(last).cast::<T>().read_unaligned());
        to.cast::<T>().write_unaligned(a);
        to.add(last).cast::<T>().write_unaligned(b);
    }
}

/// `memmove`, with `host` for what is not short.
///
/// # Safety
/// `from` is readable and `to` writable for `n` bytes, and `host` is the address of a `memmove`.
#[inline(always)]
pub(crate) unsafe fn copy(to: *mut u8, from: *const u8, n: usize, host: usize) -> *mut u8 {
    // SAFETY: each arm stays within `n` bytes: `T` is no longer than the lengths of its arm.
    unsafe {
        match n {
            0 => {}
            1 => to.write(from.read()),
            // One store each: another thread may be reading a word or a pointer there.
            4 => to.cast::<u32>().write_unaligned(from.cast::<u32>().read_unaligned()),
            8 => to.cast::<u64>().write_unaligned(from.cast::<u64>().read_unaligned()),
            16 => to.cast::<V>().write_unaligned(from.cast::<V>().read_unaligned()),
            2..=3 => ends::<u16>(to, from, n),
            5..=7 => ends::<u32>(to, from, n),
            9..=15 => ends::<u64>(to, from, n),
            17..=32 => ends::<V>(to, from, n),
            33..=64 => ends::<[V; 2]>(to, from, n),
            65..=128 => ends::<[V; 4]>(to, from, n),
            // The target begins below the source or past its end: no 64 bytes written are read later.
            129..=LONG if (to as usize).wrapping_sub(from as usize) >= n => {
                let tail = from.add(n - 64).cast::<[V; 4]>().read_unaligned();
                let mut at = 0;
                while at + 64 < n {
                    let part = from.add(at).cast::<[V; 4]>().read_unaligned();
                    to.add(at).cast::<[V; 4]>().write_unaligned(part);
                    at += 64;
                }
                to.add(n - 64).cast::<[V; 4]>().write_unaligned(tail);
            }
            _ => {
                let host: Copy = std::mem::transmute(host);
                return host(to, from, n);
            }
        }
    }
    to
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stands in for the C runtime's, and marks that it was asked.
    unsafe extern "system-unwind" fn host(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
        ASKED.with(|a| a.set(a.get() + 1));
        // SAFETY: by the caller.
        unsafe { std::ptr::copy(from, to, n) };
        to
    }

    thread_local!(static ASKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

    fn bytes(len: usize) -> Vec<u8> {
        (0..len as u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect()
    }

    /// Copies `n` bytes within one buffer from `from` to `to`, and compares the whole buffer with the standard copy.
    fn check(n: usize, from: usize, to: usize, template: &[u8], room: &mut [u8], want: &mut [u8]) {
        room.copy_from_slice(template);
        want.copy_from_slice(template);
        want.copy_within(from..from + n, to);
        let base = room.as_mut_ptr();
        // SAFETY: both ranges lie in `room`.
        let out = unsafe { copy(base.add(to), base.add(from), n, host as *const () as usize) };
        assert_eq!(out, base.wrapping_add(to), "it returns the target");
        assert!(room == want, "{n} bytes from {from} to {to}");
    }

    #[test]
    fn every_short_length_at_every_place_is_the_same_copy() {
        let template = bytes(1200);
        let (mut room, mut want) = (template.clone(), template.clone());
        for n in 0..=300 {
            for from in 0..16 {
                for to in 0..16 {
                    check(n, from, 600 + to, &template, &mut room, &mut want);
                }
            }
        }
        assert_eq!(ASKED.get(), 0, "no short copy goes to the host");
    }

    #[test]
    fn source_and_target_may_overlap() {
        let template = bytes(1000);
        let (mut room, mut want) = (template.clone(), template.clone());
        for n in 0..=300 {
            for by in (0..=70).chain([n.max(1) - 1, n, n + 1]) {
                check(n, 300, 300 + by, &template, &mut room, &mut want);
                check(n, 300, 300 - by.min(300), &template, &mut room, &mut want);
            }
        }
        assert_ne!(ASKED.get(), 0, "a long copy onto its own later bytes is the host's");
    }

    #[test]
    fn long_copies_are_the_same_and_the_longest_the_hosts() {
        let template = bytes(3 * LONG);
        let (mut room, mut want) = (template.clone(), template.clone());
        for n in (129..=LONG).step_by(7).chain(LONG - 130..=LONG) {
            check(n, n % 16, LONG + 100 + n % 13, &template, &mut room, &mut want);
        }
        assert_eq!(ASKED.get(), 0);
        check(LONG + 1, 3, LONG + 100, &template, &mut room, &mut want);
        assert_eq!(ASKED.get(), 1);
    }

    /// A copy that ends with its page doesn't touch the next one.
    #[cfg(windows)]
    #[test]
    fn nothing_past_either_end_is_touched() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc, VirtualFree, VirtualProtect};
        const PAGE: usize = 4096;
        // SAFETY: five pages of our own; the first, the middle and the last are closed, and nothing here touches them.
        unsafe {
            let base = VirtualAlloc(std::ptr::null(), 5 * PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).cast::<u8>();
            assert!(!base.is_null());
            let mut old = 0;
            for page in [0, 2, 4] {
                assert_ne!(VirtualProtect(base.add(page * PAGE).cast(), PAGE, PAGE_NOACCESS, &mut old), 0);
            }
            for n in 0..=LONG {
                copy(base.add(4 * PAGE - n), base.add(2 * PAGE - n), n, host as *const () as usize);
                copy(base.add(3 * PAGE), base.add(PAGE), n, host as *const () as usize);
            }
            VirtualFree(base.cast(), 0, MEM_RELEASE);
        }
    }
}
