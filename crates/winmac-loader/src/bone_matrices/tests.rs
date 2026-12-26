//! The matrices against the same sums written out one number at a time.

use super::*;
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree};

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % n
    }

    fn number(&mut self) -> f32 {
        (self.below(4001) as f32 - 2000.0) / 1000.0
    }
}

/// `a * b + c` rounded once, by the processor: the C library's own can round twice.
fn fused(a: f32, b: f32, c: f32) -> f32 {
    #[target_feature(enable = "fma")]
    fn fused(a: f32, b: f32, c: f32) -> f32 {
        _mm_cvtss_f32(_mm_fmadd_ss(_mm_set_ss(a), _mm_set_ss(b), _mm_set_ss(c)))
    }
    // SAFETY: every test asks for FMA first.
    unsafe { fused(a, b, c) }
}

type Pose = [[f32; 4]; 3];

/// Marks what the title's own function for a missing pose would give.
fn solved(bone: u32) -> Pose {
    let n = bone as f32;
    [[0.5, 0.25, -0.5, n], [n, 2.0, 3.0, 4.0], [9.0; 4]]
}

unsafe extern "win64" fn solve(_skeleton: usize, pose: *mut Pose, bone: u32) {
    // SAFETY: the caller's pose; it is aligned as the title needs it.
    unsafe {
        assert_eq!(pose as usize % 16, 0);
        *pose = solved(bone);
    }
}

/// The title's skeleton in memory, and the same as plain lists.
struct Skeleton {
    split: usize,
    poses: Vec<Pose>,
    /// Per bone the pose's place.
    slots: Vec<Option<usize>>,
    instead: Vec<usize>,
    off: Vec<bool>,
    parents: Vec<i16>,
    starts: Vec<[f32; 16]>,
    memory: Memory,
}

#[derive(Default)]
struct Memory {
    poses: Vec<u32>,
    parents: Vec<i16>,
    starts: Vec<[f32; 16]>,
    shared: Vec<usize>,
    skeleton: Vec<u64>,
}

impl Skeleton {
    fn new(rng: &mut Rng) -> Self {
        let n = 1 + rng.below(70);
        let kind = rng.below(4);
        let mut new = Self {
            split: rng.below(n + 1),
            poses: (0..30).map(|_| std::array::from_fn(|_| std::array::from_fn(|_| rng.number()))).collect(),
            slots: (0..n).map(|_| (rng.below(8) != 0).then(|| rng.below(30))).collect(),
            instead: (0..n).map(|_| rng.below(n)).collect(),
            off: (0..n).map(|_| [false, rng.below(4) == 0, rng.below(2) == 0, rng.below(8) != 0][kind]).collect(),
            parents: (0..n).map(|b| if b == 0 { -1 } else { rng.below(b) as i16 }).collect(),
            starts: (0..n).map(|_| std::array::from_fn(|_| rng.number())).collect(),
            memory: Memory::default(),
        };
        new.write(rng.below(4));
        new
    }

    /// Lays it out: `solved` poses in front, a pose more, the tables, and the stored poses after them.
    fn write(&mut self, solved: usize) {
        let n = self.slots.len();
        let tables = (solved * 2 + 1) * 12;
        // A pose's place counts from behind the solved ones, so the tables' room is skipped.
        let skip = solved + (2 * n + n.div_ceil(32) * 2 + 2) * 2 / 48 + 1;
        let first = (solved + 1 + skip) * 12;
        let mut poses = vec![0u32; first + self.poses.len() * 12];
        let half = |poses: &mut Vec<u32>, i: usize, value: u16| {
            poses[tables + i / 2] |= u32::from(value) << (i % 2 * 16);
        };
        for b in 0..n {
            half(&mut poses, b, self.slots[b].map_or(u16::MAX, |slot| (slot + skip) as u16));
            half(&mut poses, n + b, self.instead[b] as u16);
            if self.off[b] {
                poses[tables + n + b / 32] |= 1 << (b % 32);
            }
        }
        for (at, value) in self.poses.iter().flatten().flatten().enumerate() {
            poses[first + at] = value.to_bits();
        }
        let memory = &mut self.memory;
        (memory.poses, memory.parents, memory.starts) = (poses, self.parents.clone(), self.starts.clone());
        memory.shared = vec![0; 10];
        memory.shared[0x30 / 8] = memory.starts.as_ptr() as usize;
        memory.shared[0x40 / 8] = memory.parents.as_ptr() as usize;
        memory.skeleton = vec![0; 0x200 / 8];
        memory.skeleton[0] = memory.poses.as_ptr() as u64;
        memory.skeleton[0x18 / 8] = memory.shared.as_ptr() as u64;
        memory.skeleton[0x198 / 8] = memory.parents.as_ptr().wrapping_add(self.split) as u64;
        memory.skeleton[0x1a0 / 8] = memory.starts.as_ptr().wrapping_add(self.split) as u64;
        memory.skeleton[0x1d0 / 8] = (n as u64) << 32 | self.split as u64;
        memory.skeleton[0x1d8 / 8] = solved as u64;
    }

    /// The pose a bone shows, and which way it was found.
    fn pose(&self, bone: usize) -> (Pose, usize) {
        if !self.off[bone] {
            // The title takes the place 0xffff here; the tests never ask for that.
            return (self.poses[self.slots[bone].unwrap()], 0);
        }
        let mut last = bone;
        while last != 0 && self.off[self.parents[last] as usize] {
            last = self.parents[last] as usize;
        }
        let (mut pose, way) = match self.slots[last] {
            Some(slot) => (self.poses[slot], 1),
            None => (solved(last as u32), 2),
        };
        pose[2] = [0.0; 4];
        (pose, way)
    }
}

/// Three rows of four, from the bone's starting matrix and its pose.
fn plain_matrix(start: &[f32; 16], [turn, place, size]: Pose) -> [f32; 12] {
    let [x, y, z, w] = turn;
    let [x2, y2, z2] = [x + x, y + y, z + z];
    let sum = |a: f32, b2: f32, c2: f32| fused(a, b2, c2 * w);
    let less = |a: f32, b2: f32, c2: f32| fused(-w, c2, a * b2);
    let along = |a: f32, a2: f32, b: f32, b2: f32| fused(-b2, b, -fused(a2, a, -1.0));
    let axes = [
        [along(y, y2, z, z2), sum(x, y2, z2), less(x, z2, y2)],
        [less(y, x2, z2), along(z, z2, x, x2), sum(y, z2, x2)],
        [sum(z, x2, y2), less(z, y2, x2), along(x, x2, y, y2)],
    ];
    std::array::from_fn(|i| {
        let (row, column) = (i / 4, i % 4);
        let axis = |a: usize| axes[a][row] * size[a];
        let from = &start[column * 4..];
        let first = if column == 3 { fused(from[0], axis(0), place[row]) } else { from[0] * axis(0) };
        fused(axis(2), from[2], fused(axis(1), from[1], first))
    })
}

fn can_run() -> bool {
    std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")
}

#[test]
fn every_bone_gets_the_matrix_of_the_plain_sums() {
    if !can_run() {
        return;
    }
    let size = MATRICES_AT + 0x1000;
    // SAFETY: memory of our own, laid out as the title's image is at the places used, and only those run.
    unsafe {
        let base = VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE).cast::<u8>();
        assert!(!base.is_null());
        let write = |at: usize, bytes: &[u8]| std::ptr::copy_nonoverlapping(bytes.as_ptr(), base.add(at), bytes.len());
        write(MATRICES_AT, &MATRICES_ENTRY);
        assert!(place(base as usize, size).is_err());
        assert_eq!(std::slice::from_raw_parts(base.add(MATRICES_AT), 16), MATRICES_ENTRY);
        write(SOLVE_AT, &SOLVE_ENTRY);
        assert!(place(base as usize, MATRICES_AT).is_err());
        place(base as usize, size).unwrap();
        write(SOLVE_AT, &[0xff, 0x25, 0, 0, 0, 0]);
        write(SOLVE_AT + 6, &(solve as *const () as usize).to_le_bytes());
        type Matrices = unsafe extern "win64" fn(*const u64, *mut u32, u32, *const u16);
        let matrices = std::mem::transmute::<usize, Matrices>(base as usize + MATRICES_AT);
        matrices(std::ptr::null(), std::ptr::null_mut(), 0, std::ptr::null());

        let mut rng = Rng(0xB0E5_2026_1226);
        let (mut ways, mut replaced) = ([0; 3], 0);
        for round in 0..6_000 {
            let skeleton = Skeleton::new(&mut rng);
            let n = skeleton.slots.len();
            let mut bones: Vec<(u16, usize)> = Vec::new();
            for _ in 0..rng.below(40) {
                let bone = rng.below(n);
                let shown = if skeleton.slots[bone].is_some() { bone } else { skeleton.instead[bone] };
                if skeleton.off[shown] || skeleton.slots[shown].is_some() {
                    bones.push((bone as u16, shown));
                    replaced += usize::from(shown != bone);
                }
            }
            let numbers: Vec<u16> = bones.iter().map(|b| b.0).collect();
            let mut out = vec![0xa5a5_a5a5_u32; bones.len() * 12 + 4];
            matrices(skeleton.memory.skeleton.as_ptr(), out.as_mut_ptr(), bones.len() as u32, numbers.as_ptr());
            for (i, &(_, shown)) in bones.iter().enumerate() {
                let (pose, way) = skeleton.pose(shown);
                let plain = plain_matrix(&skeleton.starts[shown], pose).map(f32::to_bits);
                assert_eq!(out[i * 12..][..12], plain, "round {round}, bone {i}, way {way}");
                ways[way] += 1;
            }
            assert_eq!(out[bones.len() * 12..], [0xa5a5_a5a5; 4]);
        }
        assert!(ways.iter().all(|&w| w > 500) && replaced > 500, "{ways:?} {replaced}");
        VirtualFree(base.cast(), 0, MEM_RELEASE);
    }
}

#[test]
fn the_switch_is_off_unless_it_says_1() {
    assert!([None, Some(""), Some("0"), Some("on"), Some("11")].iter().all(|v| !on(*v)));
    assert!(on(Some("1")) && on(Some(" 1 ")));
}
