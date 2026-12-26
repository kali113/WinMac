// WinMac by sahib453 and the WinMac contributors, https://github.com/sahib453/WinMac. GPL-3.0-or-later, credit required: see NOTICE.
//! Ground fog that does not jump for a frame when the rain's height range changes (`WINMAC_RAIN_RANGE_FIX`, on
//! unless `0`).
//!
//! The rain phase holds the top and the bottom of the rain volume as two floats that its update writes. When the
//! title prepares the phase for drawing it copies the view aside, so that the render thread has the frame's own, but
//! not these two: the build of the rain height map reads them from the live phase, through two calls that fetch the
//! phase, and by then the next tick may have written the next frame's. Here they are copied when the phase is
//! prepared. The first of the two calls takes the copy for its thread, and both hand out a pointer that makes the
//! title's reads land in it, so the top and the bottom are always of one frame.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

#[cfg_attr(not(windows), allow(unused_imports))]
use crate::code_sites::Site;

/// Where the phase holds the top; the bottom is the next float.
const HEIGHTS: usize = 0xf50;

/// The top and the bottom as they lie in the phase, in one word: read and written in one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Heights(u64);

/// The heights of the phase prepared last.
struct Prepared {
    phase: AtomicUsize,
    heights: AtomicU64,
}

impl Prepared {
    const fn new() -> Self {
        Self { phase: AtomicUsize::new(0), heights: AtomicU64::new(0) }
    }

    fn keep(&self, phase: usize, heights: Heights) {
        self.heights.store(heights.0, Ordering::Relaxed);
        self.phase.store(phase, Ordering::Release);
    }

    /// None when `phase` is not the one that was prepared.
    fn of(&self, phase: usize) -> Option<Heights> {
        (phase != 0 && self.phase.load(Ordering::Acquire) == phase)
            .then(|| Heights(self.heights.load(Ordering::Relaxed)))
    }
}

const PREPARE: usize = 0x200_e050;
const PHASE_GETTER: usize = 0x11a_9430;
const PHASE_POINTER: usize = 0x852_7bc0;
const TOP_CALL: usize = 0x359_defd;
const BOTTOM_CALL: usize = 0x359_df10;

/// `push rsi; push rdi; sub rsp, 38h`.
const PREPARE_ENTRY: [u8; 6] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x38];
const TOP_CALL_BYTES: [u8; 5] = [0xe8, 0x2e, 0xb5, 0xc0, 0xfd];
const BOTTOM_CALL_BYTES: [u8; 5] = [0xe8, 0x1b, 0xb5, 0xc0, 0xfd];

const SITES: [Site; 6] = [
    Site { rva: PREPARE, bytes: &PREPARE_ENTRY },
    // `mov rax, [the phase]; ret`.
    Site { rva: PHASE_GETTER, bytes: &[0x48, 0x8b, 0x05, 0x89, 0xe7, 0x37, 0x07, 0xc3] },
    Site { rva: TOP_CALL, bytes: &TOP_CALL_BYTES },
    // `vmovss xmm0, [rax+0F50h]`, and with 0F54h: all that the build does with what the calls return.
    Site { rva: TOP_CALL + 5, bytes: &[0xc5, 0xfa, 0x10, 0x80, 0x50, 0x0f, 0x00, 0x00] },
    Site { rva: BOTTOM_CALL, bytes: &BOTTOM_CALL_BYTES },
    Site { rva: BOTTOM_CALL + 5, bytes: &[0xc5, 0xfa, 0x10, 0x80, 0x54, 0x0f, 0x00, 0x00] },
];

#[cfg(windows)]
pub use title::install;

#[cfg(windows)]
mod title {
    use super::*;
    use crate::code_sites;
    use std::cell::Cell;
    use std::sync::atomic::AtomicBool;
    use winmac_loader::detour;

    static PREPARED: Prepared = Prepared::new();
    static ORIGINAL_PREPARE: AtomicUsize = AtomicUsize::new(0);
    static BASE: AtomicUsize = AtomicUsize::new(0);
    /// Set once every hook is in place. Until then the hooks do what the title did.
    static WHOLE: AtomicBool = AtomicBool::new(false);

    thread_local! {
        /// What this thread's height map build reads.
        static BUILDING: Cell<u64> = const { Cell::new(0) };
    }

    /// # Safety
    /// `phase` is a live rain phase of the title.
    unsafe fn heights_in(phase: usize) -> Heights {
        // SAFETY: two floats inside the phase, which is aligned to 16 bytes; the title writes them while we read.
        Heights(unsafe { AtomicU64::from_ptr((phase + HEIGHTS) as *mut u64) }.load(Ordering::Acquire))
    }

    unsafe extern "system" fn prepare(phase: usize) -> usize {
        // SAFETY: the title's function with its own argument; the detour stored it before this could run.
        let original: unsafe extern "system" fn(usize) -> usize =
            unsafe { std::mem::transmute(ORIGINAL_PREPARE.load(Ordering::Acquire)) };
        // SAFETY: as above.
        let result = unsafe { original(phase) };
        // SAFETY: the function above has just used the phase.
        PREPARED.keep(phase, unsafe { heights_in(phase) });
        result
    }

    fn live_phase() -> usize {
        // SAFETY: the word the title's own getter reads.
        unsafe { AtomicUsize::from_ptr((BASE.load(Ordering::Relaxed) + PHASE_POINTER) as *mut usize) }
            .load(Ordering::Acquire)
    }

    /// A "phase" whose two heights are this thread's copy. Only those two may be read through it.
    fn stand_in() -> usize {
        BUILDING.with(|b| b.as_ptr() as usize).wrapping_sub(HEIGHTS)
    }

    unsafe extern "system" fn phase_for_top() -> usize {
        let phase = live_phase();
        if phase == 0 || !WHOLE.load(Ordering::Relaxed) {
            return phase;
        }
        // SAFETY: the live phase, whose heights the title was about to read itself.
        let heights = PREPARED.of(phase).unwrap_or_else(|| unsafe { heights_in(phase) });
        BUILDING.set(heights.0);
        stand_in()
    }

    unsafe extern "system" fn phase_for_bottom() -> usize {
        if WHOLE.load(Ordering::Relaxed) { stand_in() } else { live_phase() }
    }

    /// # Safety
    /// `base` is the title's image of `size` bytes, mapped, and none of its threads runs yet.
    pub unsafe fn install(base: usize, size: usize) {
        if !code_sites::on_unless_zero(std::env::var("WINMAC_RAIN_RANGE_FIX").ok().as_deref()) {
            println!("rain fog fix   off (WINMAC_RAIN_RANGE_FIX=0)");
            return;
        }
        // SAFETY: the caller's promise.
        let placed = unsafe { code_sites::compare_mapped(base, size, &SITES) }.and_then(|()| {
            BASE.store(base, Ordering::Relaxed);
            let hook = prepare as *const () as usize;
            let (top, bottom) = (phase_for_top as *const () as usize, phase_for_bottom as *const () as usize);
            // SAFETY: whole instructions without a relative operand, and two direct calls whose results go to the one
            // read behind each; all compared above, and nothing runs them yet.
            unsafe {
                detour::detour(base + PREPARE, &PREPARE_ENTRY, &[], hook, &ORIGINAL_PREPARE)
                    .and_then(|()| detour::call_site(base + TOP_CALL, &TOP_CALL_BYTES, top))
                    .and_then(|()| detour::call_site(base + BOTTOM_CALL, &BOTTOM_CALL_BYTES, bottom))
            }
            .map_err(|e| e.to_string())
        });
        match placed {
            Ok(()) => {
                WHOLE.store(true, Ordering::Relaxed);
                println!("rain fog fix   on (the prepared frame's heights; WINMAC_RAIN_RANGE_FIX=0 turns it off)");
            }
            Err(why) => println!("rain fog fix   not applied: {why}"),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The title's reads, `[rax+0F50h]` and `[rax+0F54h]`, through the pointer the hooks hand out.
        #[test]
        fn the_stand_in_answers_the_titles_two_reads() {
            let mut heights = [0u8; 8];
            heights[..4].copy_from_slice(&120.5f32.to_le_bytes());
            heights[4..].copy_from_slice(&(-3.25f32).to_le_bytes());
            BUILDING.set(u64::from_le_bytes(heights));
            let phase = stand_in();
            // SAFETY: both addresses lie in this thread's copy.
            let read = |at: usize| unsafe { (phase.wrapping_add(at) as *const f32).read() };
            assert_eq!((read(0xf50), read(0xf54)), (120.5, -3.25));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_prepared_phase_has_heights() {
        let prepared = Prepared::new();
        assert_eq!(prepared.of(0), None);
        assert_eq!(prepared.of(0x1000), None);
        prepared.keep(0x1000, Heights(7));
        assert_eq!(prepared.of(0x1000), Some(Heights(7)));
        assert_eq!(prepared.of(0x2000), None);
        prepared.keep(0x1000, Heights(8));
        assert_eq!(prepared.of(0x1000), Some(Heights(8)));
    }

    /// A builder that reads while the next frames are prepared never mixes two frames' heights.
    #[test]
    fn a_pair_is_always_of_one_frame() {
        let prepared = Prepared::new();
        prepared.keep(1, Heights(0));
        std::thread::scope(|s| {
            s.spawn(|| {
                for frame in 1..=100_000u64 {
                    prepared.keep(1, Heights(frame << 32 | frame));
                }
            });
            let mut last = 0;
            while last < 100_000 {
                let Heights(both) = prepared.of(1).unwrap();
                assert_eq!(both >> 32, both & 0xffff_ffff);
                assert!(both & 0xffff_ffff >= last);
                last = both & 0xffff_ffff;
            }
        });
    }

    #[test]
    fn both_calls_name_the_getter() {
        for (at, bytes) in [(TOP_CALL, TOP_CALL_BYTES), (BOTTOM_CALL, BOTTOM_CALL_BYTES)] {
            let to = i32::from_le_bytes(bytes[1..].try_into().unwrap());
            assert_eq!((at + 5).wrapping_add_signed(to as isize), PHASE_GETTER);
        }
    }
}
