// WinMac by sahib453 and the WinMac contributors, https://github.com/sahib453/WinMac. GPL-3.0-or-later, credit required: see NOTICE.
//! The title's range allocator, made safe for two workers at once (`WINMAC_RANGE_FIX`, on unless `0`).
//!
//! One function of the title makes sure that a slot has room. It reads the slot's sizes first and takes the
//! allocator's lock only inside the helpers that change something, so two workers can both find the slot too small,
//! or free, and both act on it: a live node is overwritten, and a free list then runs in a circle or holds a link of
//! -1. Here the whole function runs under that same lock. The lock counts how often its owner took it, so the
//! helpers may go on taking it; none of them takes another lock or waits for anything.
//!
//! The second half is the allocator's test for a free node. Nodes are numbered with 16 bits: some fixed heads come
//! first, then the nodes in use, then two list ends in the last two places. The test asks "not below the first node,
//! not the first list end, not the second", which lets -1 (65535) pass, and the merge that follows writes that far
//! behind the array. Asking "not at or past the first list end" keeps every right answer and refuses -1.

#[cfg_attr(not(windows), allow(unused_imports))]
use crate::code_sites::Site;

const ENSURE_ROOM: usize = 0xbc_0380;
const LOCK: usize = 0x4b40;
const UNLOCK: usize = 0x4d9_dab0;
const LOCK_OBJECT: usize = 0x76b_8e70;
/// The branch of the free test that follows its comparison with the first list end.
const LIST_END_BRANCH: usize = 0xad_52e2;

/// `push rsi; push rdi; push rbp; push rbx; sub rsp, 28h`.
const ENSURE_ROOM_ENTRY: [u8; 8] = [0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28];
/// `je` to the "not free" return, and `jbe` to the same place.
const IF_EQUAL: [u8; 2] = [0x74, 0x0a];
const IF_NOT_BELOW: [u8; 2] = [0x76, 0x0a];

const SITES: [Site; 5] = [
    Site { rva: ENSURE_ROOM, bytes: &ENSURE_ROOM_ENTRY },
    // Its first helper takes the lock: this names the object, the lock and the unlock function.
    Site {
        rva: 0xbc_04d8,
        bytes: &[0x48, 0x8d, 0x0d, 0x91, 0x89, 0xaf, 0x06, 0xe8, 0x5c, 0x46, 0x44, 0xff],
    },
    Site {
        rva: LOCK,
        bytes: &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28, 0x8b, 0x69, 0x1c],
    },
    Site { rva: UNLOCK, bytes: &[0x48, 0x8b, 0x01, 0xff, 0x49, 0x10, 0x75, 0x2a] },
    // The free test, whole.
    Site {
        rva: 0xad_52d0,
        bytes: &[
            0x31, 0xc0, 0x66, 0x39, 0x0d, 0x55, 0x9d, 0x5b, 0x08, 0x77, 0x13, 0x66, 0x39, 0x0d, 0x4e, 0x9d, 0x5b, 0x08,
            0x74, 0x0a, 0x66, 0x39, 0x0d, 0x47, 0x9d, 0x5b, 0x08, 0x0f, 0x95, 0xc0, 0xc3,
        ],
    },
];

#[cfg(windows)]
pub use title::install;

#[cfg(windows)]
mod title {
    use super::*;
    use crate::code_sites;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use winmac_loader::detour;

    type EnsureRoom = unsafe extern "system" fn(usize, u32, usize) -> usize;
    type LockCall = unsafe extern "system" fn(usize);

    static BASE: AtomicUsize = AtomicUsize::new(0);
    static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "system" fn ensure_room(allocator: usize, size: u32, slot: usize) -> usize {
        let base = BASE.load(Ordering::Relaxed);
        // SAFETY: the title's own functions, compared at start-up and called with its own lock and arguments. The
        // detour stored `ORIGINAL` before the first call could come here.
        unsafe {
            let lock: LockCall = std::mem::transmute(base + LOCK);
            let unlock: LockCall = std::mem::transmute(base + UNLOCK);
            let original: EnsureRoom = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
            lock(base + LOCK_OBJECT);
            let room = original(allocator, size, slot);
            unlock(base + LOCK_OBJECT);
            room
        }
    }

    /// # Safety
    /// `base` is the title's image of `size` bytes, mapped, and none of its threads runs yet.
    pub unsafe fn install(base: usize, size: usize) {
        if !code_sites::on_unless_zero(std::env::var("WINMAC_RANGE_FIX").ok().as_deref()) {
            println!("allocator fix  off (WINMAC_RANGE_FIX=0)");
            return;
        }
        // SAFETY: the caller's promise.
        if let Err(why) = unsafe { code_sites::compare_mapped(base, size, &SITES) } {
            println!("allocator fix  not applied: {why}");
            return;
        }
        BASE.store(base, Ordering::Relaxed);
        let hook = ensure_room as *const () as usize;
        // SAFETY: the bytes are whole instructions without a relative operand, compared above, and nothing runs them.
        if let Err(why) = unsafe { detour::detour(base + ENSURE_ROOM, &ENSURE_ROOM_ENTRY, &[], hook, &ORIGINAL) } {
            println!("allocator fix  not applied: {why}");
            return;
        }
        // SAFETY: one conditional jump for another of the same length and target.
        match unsafe { detour::patch(base + LIST_END_BRANCH, &IF_EQUAL, &IF_NOT_BELOW) } {
            Ok(()) => println!("allocator fix  on (one worker at a time in a slot; WINMAC_RANGE_FIX=0 turns it off)"),
            Err(why) => println!("allocator fix  on in part: a link of -1 still counts as free ({why})"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The free test with either branch, as the processor evaluates it: three comparisons of the number with the
    /// first node, the first list end and the second.
    fn free(node: u16, first: u16, end: u16, branch: [u8; 2]) -> bool {
        let refused = match branch {
            IF_EQUAL => end == node,
            IF_NOT_BELOW => end <= node,
            _ => unreachable!(),
        };
        first <= node && !refused && end + 1 != node
    }

    #[test]
    fn only_minus_one_and_numbers_past_the_array_change_their_answer() {
        let (first, end) = (64u16, 4094u16);
        assert!(free(u16::MAX, first, end, IF_EQUAL), "the weakness this repairs");
        for node in 0..=u16::MAX {
            let now = free(node, first, end, IF_NOT_BELOW);
            assert_eq!(now, (first..end).contains(&node), "{node}");
            if node <= end + 1 {
                assert_eq!(now, free(node, first, end, IF_EQUAL), "{node}");
            }
        }
    }

    #[test]
    fn the_new_branch_replaces_the_one_in_the_compared_test() {
        let test = SITES[4];
        let at = LIST_END_BRANCH - test.rva;
        assert_eq!(test.bytes[at..at + 2], IF_EQUAL);
        assert_eq!(IF_EQUAL[1], IF_NOT_BELOW[1]);
    }
}
