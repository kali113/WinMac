//! `WINMAC_BONE_MATRICES=1` (off unless set; the supported build only): the title's bone matrices with less work for the
//! processor. Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! For everybody and everything that moves with bones, the title turns each bone's turn, place and size into a 3x4
//! matrix for the graphics chip (+0x534dba0, once per mesh and frame). The function here does the same for all bones in
//! one loop: the pose is read where it lies and not copied through calls, and the lines of the bone eight places ahead
//! are asked for early. A bone that is switched off takes the pose of the nearest one above it, as in the title; where
//! that has none stored, the title's own function (+0x4da5ae0) works it out.
//!
//! The order of the sums is the title's, so the matrices are the same to the last bit.
//!
//! x86-64 only (Wine with Rosetta). The native ARM64 build leaves the title's code as it is.

use std::arch::x86_64::*;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::detour::{DetourError, replace};

const SWITCH: &str = "WINMAC_BONE_MATRICES";

const MATRICES_AT: usize = 0x534_dba0;
/// The registers it saves, and the start of the instruction that makes its frame.
const MATRICES_ENTRY: [u8; 16] =
    [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0xd8];
/// Whole instructions of [`MATRICES_ENTRY`], which the jump is written over.
const REPLACED: usize = 12;
/// The title's function for a pose that isn't stored: `(skeleton, &mut pose, bone)`.
const SOLVE_AT: usize = 0x4da_5ae0;
const SOLVE_ENTRY: [u8; 9] = [0x56, 0x57, 0x48, 0x81, 0xec, 0xa8, 0x00, 0x00, 0x00];

/// Where the title's image lies, for the function above.
static TITLE: AtomicUsize = AtomicUsize::new(0);

fn on(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// Puts the function in if `WINMAC_BONE_MATRICES=1`; `size` is the image's.
///
/// # Safety
/// The title's image is mapped at `base` for `size` bytes and stays mapped; no thread runs its code yet.
pub unsafe fn install(base: usize, size: usize) {
    if !on(std::env::var(SWITCH).ok().as_deref()) {
        return;
    }
    // SAFETY: the caller's promise.
    match unsafe { place(base, size) } {
        Ok(()) => tracing::info!("bone matrices: the function is ours ({SWITCH})"),
        Err(why) => tracing::warn!("bone matrices: the function stays the title's: {why}"),
    }
}

unsafe fn place(base: usize, size: usize) -> Result<(), String> {
    if !(std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")) {
        return Err("AVX2 and FMA are not announced (ROSETTA_ADVERTISE_AVX=1)".to_owned());
    }
    if size < MATRICES_AT + MATRICES_ENTRY.len() {
        return Err("the image is too small to be the known build".to_owned());
    }
    for (at, entry) in [(MATRICES_AT, &MATRICES_ENTRY[..]), (SOLVE_AT, &SOLVE_ENTRY[..])] {
        // SAFETY: inside the image, by the size.
        if unsafe { std::slice::from_raw_parts((base + at) as *const u8, entry.len()) } != entry {
            return Err(DetourError::OtherCode(base + at).to_string());
        }
    }
    TITLE.store(base, Ordering::Release);
    // SAFETY: a whole function that starts with these instructions, ours with the same signature; nothing runs yet.
    unsafe { replace(base + MATRICES_AT, &MATRICES_ENTRY[..REPLACED], ours::matrices_entry as *const () as usize) }
        .map_err(|why| why.to_string())
}

mod ours {
    use super::*;

    /// The skeleton, as far as the matrices need it.
    const POSES_OFF: usize = 0x00;
    /// The shared skeleton: the starting matrices (+0x30) and the parents (+0x40) of the bones below the split.
    const SHARED_OFF: usize = 0x18;
    const OWN_PARENTS_OFF: usize = 0x198;
    const OWN_MATRICES_OFF: usize = 0x1a0;
    /// Bones from this number on are the skeleton's own.
    const SPLIT_OFF: usize = 0x1d0;
    const BONES_OFF: usize = 0x1d4;
    /// How many solved poses lie in front of the stored ones.
    const SOLVED_OFF: usize = 0x1d8;

    /// Turn, place and size.
    const POSE_BYTES: usize = 48;
    /// No pose stored for this bone.
    const NO_SLOT: i16 = -1;
    /// So many bones ahead their lines are asked for.
    const AHEAD: usize = 8;

    unsafe fn rd<T: Copy>(at: usize) -> T {
        // SAFETY: the callers read where the title's own function reads.
        unsafe { (at as *const T).read_unaligned() }
    }

    /// `base[number]` for a signed number, as the title counts.
    fn nth(base: usize, number: i32, bytes: usize) -> usize {
        base.wrapping_add((number as isize as usize).wrapping_mul(bytes))
    }

    /// Where the poses' tables lie.
    struct Tables {
        skeleton: usize,
        poses: usize,
        /// Per bone the place of its pose, 16 bits each.
        slots: usize,
        /// Per bone without a pose the bone to take instead.
        instead: usize,
        /// One bit per bone: switched off.
        off: usize,
        stored: usize,
        solved: u32,
    }

    impl Tables {
        unsafe fn new(skeleton: usize) -> Self {
            // SAFETY: a skeleton of the title's.
            unsafe {
                let poses: usize = rd(skeleton + POSES_OFF);
                let solved: u32 = rd(skeleton + SOLVED_OFF);
                let bones: u32 = rd(skeleton + BONES_OFF);
                let slots = nth(poses, solved as i32, 2 * POSE_BYTES).wrapping_add(POSE_BYTES);
                Self {
                    skeleton,
                    poses,
                    slots,
                    instead: slots.wrapping_add(bones as usize * 2),
                    off: nth(slots, bones as i32, 4),
                    stored: poses.wrapping_add(solved as usize * POSE_BYTES).wrapping_add(POSE_BYTES),
                    solved,
                }
            }
        }

        /// The mesh's bone `i`: the bone it stands for, and its pose's place.
        #[inline(always)]
        unsafe fn bone(&self, bones: usize, i: usize) -> (u32, i16) {
            // SAFETY: the title's lists.
            unsafe {
                let bone = i32::from(rd::<u16>(bones + i * 2));
                let slot: i16 = rd(nth(self.slots, bone, 2));
                if slot != NO_SLOT {
                    return (bone as u32, slot);
                }
                let bone = i32::from(rd::<i16>(nth(self.instead, bone, 2)));
                (bone as u32, rd(nth(self.slots, bone, 2)))
            }
        }

        #[inline(always)]
        fn pose(&self, slot: i16) -> usize {
            nth(self.stored, i32::from(slot), POSE_BYTES)
        }

        #[inline(always)]
        unsafe fn is_off(&self, bone: u32) -> bool {
            // SAFETY: the title's bits.
            let word: u32 = unsafe { rd(self.off.wrapping_add((bone >> 5) as usize * 4)) };
            word >> (bone & 31) & 1 != 0
        }

        /// The bone's starting matrix, four columns of four.
        #[inline(always)]
        unsafe fn start(&self, bone: u32) -> usize {
            // SAFETY: the title's tables.
            unsafe {
                let split: i32 = rd(self.skeleton + SPLIT_OFF);
                let bone = bone as i32;
                if split > bone {
                    nth(rd(rd::<usize>(self.skeleton + SHARED_OFF).wrapping_add(0x30)), bone, 64)
                } else {
                    nth(rd(self.skeleton + OWN_MATRICES_OFF), bone.wrapping_sub(split), 64)
                }
            }
        }

        unsafe fn above(&self, bone: i32) -> i32 {
            // SAFETY: the title's tables.
            unsafe {
                let split: i32 = rd(self.skeleton + SPLIT_OFF);
                let at = if split > bone {
                    nth(rd(rd::<usize>(self.skeleton + SHARED_OFF).wrapping_add(0x40)), bone, 2)
                } else {
                    nth(rd(self.skeleton + OWN_PARENTS_OFF), bone.wrapping_sub(split), 2)
                };
                i32::from(rd::<i16>(at))
            }
        }

        /// Turn and place for a bone that is off: from the last one switched off on the way up, or the root.
        #[cold]
        #[inline(never)]
        unsafe fn pose_from_above(&self, bone: u32) -> (__m128, __m128) {
            // SAFETY: the title's tables, and its function with its signature.
            unsafe {
                let mut above = bone as i32;
                let last = loop {
                    if above == 0 {
                        break 0;
                    }
                    let last = above;
                    above = self.above(last);
                    if !self.is_off(above as u32) {
                        break last;
                    }
                };
                if last == -1 {
                    let pose = self.poses.wrapping_add(self.solved as usize * POSE_BYTES);
                    return (rd(pose), rd(pose + 16));
                }
                let slot: i16 = rd(nth(self.slots, last, 2));
                if slot != NO_SLOT {
                    let pose = self.pose(slot);
                    return (rd(pose), rd(pose + 16));
                }
                type Solve = unsafe extern "win64" fn(usize, *mut [__m128; 3], u32);
                let solve = std::mem::transmute::<usize, Solve>(TITLE.load(Ordering::Acquire) + SOLVE_AT);
                let mut pose = [_mm_setzero_ps(); 3];
                solve(self.skeleton, &mut pose, last as u32);
                (pose[0], pose[1])
            }
        }

        #[inline(always)]
        unsafe fn ask_for(&self, bones: usize, i: usize) {
            // SAFETY: as in `bone`; asking for a line reads nothing.
            unsafe {
                let (bone, slot) = self.bone(bones, i);
                let pose = self.pose(slot);
                for at in [pose, pose.wrapping_add(POSE_BYTES - 1), self.start(bone)] {
                    _mm_prefetch::<_MM_HINT_T0>(at as *const i8);
                }
            }
        }
    }

    /// The starting matrix `start` after size, turn and place: three rows of four.
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn matrix(start: usize, turn: __m128, place: __m128, size: __m128) -> [__m128; 3] {
        let twice = _mm_add_ps(turn, turn);
        let w = _mm_shuffle_ps::<0xff>(turn, turn);
        let yzx = _mm_shuffle_ps::<0xc9>(turn, turn);
        let zxy = _mm_shuffle_ps::<0xd2>(turn, turn);
        let twice_yzx = _mm_shuffle_ps::<0xc9>(twice, twice);
        let twice_zxy = _mm_shuffle_ps::<0xd2>(twice, twice);
        // [xz+yw, yx+zw, zy+xw], [xy-zw, yz-xw, zx-yw] and 1-[yy+zz, zz+xx, xx+yy], all twice.
        let plus = _mm_fmadd_ps(zxy, twice, _mm_mul_ps(twice_yzx, w));
        let minus = _mm_fnmadd_ps(w, twice_zxy, _mm_mul_ps(yzx, twice));
        let across = _mm_fmsub_ps(twice_yzx, yzx, _mm_set1_ps(1.0));
        let across = _mm_fnmsub_ps(twice_zxy, zxy, across);
        let x = _mm_blend_ps::<3>(minus, _mm_blend_ps::<2>(across, plus));
        let y = _mm_blend_ps::<3>(plus, _mm_blend_ps::<2>(minus, across));
        let z = _mm_blend_ps::<3>(across, _mm_blend_ps::<2>(plus, minus));
        let x = _mm_mul_ps(x, _mm_shuffle_ps::<0x00>(size, size));
        let y = _mm_mul_ps(y, _mm_shuffle_ps::<0x55>(size, size));
        let z = _mm_mul_ps(z, _mm_shuffle_ps::<0xaa>(size, size));
        // SAFETY: the title's matrix.
        let number = |i: usize| _mm_set1_ps(unsafe { rd(start.wrapping_add(i * 4)) });
        let column = |i: usize| {
            _mm_fmadd_ps(z, number(i + 2), _mm_fmadd_ps(y, number(i + 1), _mm_mul_ps(number(i), x)))
        };
        let (c0, c1, c2) = (column(0), column(4), column(8));
        let c3 = _mm_fmadd_ps(number(12), x, place);
        let c3 = _mm_fmadd_ps(z, number(14), _mm_fmadd_ps(y, number(13), c3));
        let (low02, high02) = (_mm_unpacklo_ps(c0, c2), _mm_unpackhi_ps(c0, c2));
        let (low13, high13) = (_mm_unpacklo_ps(c1, c3), _mm_unpackhi_ps(c1, c3));
        [_mm_unpacklo_ps(low02, low13), _mm_unpackhi_ps(low02, low13), _mm_unpacklo_ps(high02, high13)]
    }

    /// In place of +0x534dba0: the matrices of the `count` bones numbered in `bones`, 48 bytes each, to `out`.
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe extern "win64" fn matrices_entry(skeleton: usize, out: usize, count: u32, bones: usize) {
        let count = count as usize;
        if count == 0 {
            return;
        }
        // SAFETY: what the title hands its own function.
        unsafe {
            let tables = Tables::new(skeleton);
            for i in 0..count.min(AHEAD) {
                tables.ask_for(bones, i);
            }
            for i in 0..count {
                let (bone, slot) = tables.bone(bones, i);
                let (turn, place, size) = if tables.is_off(bone) {
                    let (turn, place) = tables.pose_from_above(bone);
                    (turn, place, _mm_setzero_ps())
                } else {
                    let pose = tables.pose(slot);
                    (rd(pose), rd(pose + 16), rd(pose + 32))
                };
                for (row, value) in matrix(tables.start(bone), turn, place, size).into_iter().enumerate() {
                    _mm_storeu_ps((out + i * POSE_BYTES + row * 16) as *mut f32, value);
                }
                if i + AHEAD < count {
                    tables.ask_for(bones, i + AHEAD);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
