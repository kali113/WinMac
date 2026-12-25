//! `WINMAC_CULL_AREA_FIX=1` (off unless set): the far corners of the title's full-detail area in double precision.
//!
//! Once a frame the title takes the four corners of its view at the near and the far end and makes the area from
//! them in which things are drawn at full detail. It finds a corner by inverting camera x projection x viewport in
//! 32-bit floats. The near end is a twentieth of a unit away and the far end some 10,000 units, and with the
//! upscaler's sub-pixel jitter in the projection that inverse is a different one every frame: with the camera
//! standing still a far corner moves by hundreds of units from one frame to the next (the test below has the sum
//! both ways). Things at the edge of the area, flowers beside the player, are then gone for single frames.
//!
//! The title's own function, run by itself on such a camera, moved its far corner by up to 732 units a frame.
//!
//! The title's function runs as it was. The far point it wrote is then worked out again from the same three
//! matrices in 64-bit floats and written over it. Only the eight calls that make this area are redirected.
//! The function's start and the eight calls are compared byte for byte first; nothing is written where one differs.
//!
//! Ported from earlier GPL-3.0-or-later projects (see NOTICE).

/// The title's `corner(view, x, y, near, far)`: the place of the viewport's `(x, y)` in the world at depth 0 and
/// at depth 1, four floats each, `w` 1.
#[cfg(any(windows, test))]
const CORNER: usize = 0x55C_A220;
/// Its start, through the reads of the camera and the projection.
#[cfg(any(windows, test))]
const CORNER_CODE: [u8; 104] = [
    0x48, 0x81, 0xEC, 0x88, 0x00, 0x00, 0x00, 0xC5, 0x78, 0x29, 0x6C, 0x24, 0x70, 0xC5, 0x78, 0x29, 0x64, 0x24, 0x60,
    0xC5, 0x78, 0x29, 0x5C, 0x24, 0x50, 0xC5, 0x78, 0x29, 0x54, 0x24, 0x40, 0xC5, 0x78, 0x29, 0x4C, 0x24, 0x30, 0xC5,
    0x78, 0x29, 0x44, 0x24, 0x20, 0xC5, 0xF8, 0x29, 0x7C, 0x24, 0x10, 0xC5, 0xF8, 0x29, 0x34, 0x24, 0xC5, 0xF8, 0x28,
    0xA9, 0x90, 0x00, 0x00, 0x00, 0xC4, 0xE2, 0x79, 0x18, 0x41, 0x44, 0xC5, 0x78, 0x28, 0x81, 0xB0, 0x00, 0x00, 0x00,
    0xC4, 0x62, 0x79, 0x18, 0x49, 0x4C, 0xC5, 0xF8, 0x28, 0xB1, 0x80, 0x00, 0x00, 0x00, 0xC4, 0xE2, 0x79, 0x18, 0x59,
    0x40, 0xC5, 0xF8, 0x28, 0xB9, 0xA0, 0x00, 0x00, 0x00,
];
/// The calls of it where the area is made: four for the area of five points, four for the one of eight.
#[cfg(any(windows, test))]
const CALLS: [(usize, [u8; 5]); 8] = [
    (0xA1_C6C9, [0xE8, 0x52, 0xDB, 0xBA, 0x04]),
    (0xA1_C6E6, [0xE8, 0x35, 0xDB, 0xBA, 0x04]),
    (0xA1_C703, [0xE8, 0x18, 0xDB, 0xBA, 0x04]),
    (0xA1_C720, [0xE8, 0xFB, 0xDA, 0xBA, 0x04]),
    (0xA1_C8AB, [0xE8, 0x70, 0xD9, 0xBA, 0x04]),
    (0xA1_C8CD, [0xE8, 0x4E, 0xD9, 0xBA, 0x04]),
    (0xA1_C8EF, [0xE8, 0x2C, 0xD9, 0xBA, 0x04]),
    (0xA1_C914, [0xE8, 0x07, 0xD9, 0xBA, 0x04]),
];
/// Where the view keeps its camera, projection and viewport matrices.
#[cfg(any(windows, test))]
const MATRICES: [usize; 3] = [0x40, 0x80, 0x200];

type Matrix = [[f64; 4]; 4];

fn widened(m: &[f32; 16]) -> Matrix {
    std::array::from_fn(|r| std::array::from_fn(|c| f64::from(m[r * 4 + c])))
}

fn product(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..4).map(|k| a[r][k] * b[k][c]).sum()))
}

/// Gauss-Jordan with partial pivoting; `None` for a matrix with no inverse.
fn inverse(m: &Matrix) -> Option<Matrix> {
    let mut a = *m;
    let mut inv: Matrix = std::array::from_fn(|r| std::array::from_fn(|c| f64::from(u8::from(r == c))));
    for col in 0..4 {
        let pivot = (col..4).max_by(|&x, &y| a[x][col].abs().total_cmp(&a[y][col].abs()))?;
        a.swap(pivot, col);
        inv.swap(pivot, col);
        let d = a[col][col];
        if d == 0.0 || !d.is_finite() {
            return None;
        }
        for c in 0..4 {
            a[col][c] /= d;
            inv[col][c] /= d;
        }
        for r in (0..4).filter(|&r| r != col) {
            let k = a[r][col];
            for c in 0..4 {
                a[r][c] -= k * a[col][c];
                inv[r][c] -= k * inv[col][c];
            }
        }
    }
    Some(inv)
}

/// The place in the world that camera, projection and viewport put at `(x, y)` of the viewport at depth 1, with
/// `w` 1 as the title's function gives it. `None` where there is none: the title's own answer then stays.
fn far_point([camera, projection, viewport]: &[[f32; 16]; 3], x: f32, y: f32) -> Option<[f32; 4]> {
    let to_viewport = product(&product(&widened(camera), &widened(projection)), &widened(viewport));
    let from_viewport = inverse(&to_viewport)?;
    let at = [f64::from(x), f64::from(y), 1.0, 1.0];
    let h: [f64; 4] = std::array::from_fn(|c| (0..4).map(|k| at[k] * from_viewport[k][c]).sum());
    if h[3] == 0.0 {
        return None;
    }
    let point = [(h[0] / h[3]) as f32, (h[1] / h[3]) as f32, (h[2] / h[3]) as f32, 1.0];
    point.iter().all(|v| v.is_finite()).then_some(point)
}

/// Whether `value` of `WINMAC_CULL_AREA_FIX` turns the fix on.
fn wanted(value: Option<&str>) -> bool {
    matches!(value.map(str::trim), Some("1" | "on" | "true" | "yes"))
}

/// Puts the fix in the image at `base` where `WINMAC_CULL_AREA_FIX=1` asks for it and the bytes match.
///
/// # Safety
/// `base` is the mapped title image of `size` bytes; no title thread runs yet.
#[cfg(windows)]
pub unsafe fn install(base: usize, size: usize) {
    if !wanted(std::env::var("WINMAC_CULL_AREA_FIX").ok().as_deref()) {
        return;
    }
    // SAFETY: the caller's promise.
    match unsafe { site::place(base, size) } {
        Ok(()) => println!("cull area      far corners in double precision (WINMAC_CULL_AREA_FIX=1)"),
        Err(why) => println!("cull area      left as the title has it: {why}"),
    }
}

#[cfg(windows)]
mod site {
    use super::{CALLS, CORNER, CORNER_CODE, MATRICES, far_point};
    use std::sync::atomic::{AtomicUsize, Ordering};

    type Corner = unsafe extern "system" fn(*const u8, f32, f32, *mut [f32; 4], *mut [f32; 4]);

    /// The title's function, set before a call can reach [`corner`].
    static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "system" fn corner(view: *const u8, x: f32, y: f32, near: *mut [f32; 4], far: *mut [f32; 4]) {
        // SAFETY: set by `place` to the function whose bytes were compared, before the calls were redirected.
        let title = unsafe { std::mem::transmute::<usize, Corner>(ORIGINAL.load(Ordering::Acquire)) };
        // SAFETY: the title's function with its caller's arguments.
        unsafe { title(view, x, y, near, far) };
        // SAFETY: the view the function has just read the same three matrices from.
        let matrices = MATRICES.map(|at| unsafe { view.add(at).cast::<[f32; 16]>().read_unaligned() });
        if let Some(point) = far_point(&matrices, x, y) {
            // SAFETY: the point the title's function has just written.
            unsafe { far.write_unaligned(point) };
        }
    }

    /// # Safety
    /// As [`super::install`].
    pub(super) unsafe fn place(base: usize, size: usize) -> Result<(), String> {
        // SAFETY: only read inside the mapped image (`size`).
        let is = |at: usize, code: &[u8]| at + code.len() <= size
            && unsafe { std::slice::from_raw_parts((base + at) as *const u8, code.len()) } == code;
        if !is(CORNER, &CORNER_CODE) || !CALLS.iter().all(|(at, call)| is(*at, call)) {
            return Err("its code is not the one expected".to_owned());
        }
        ORIGINAL.store(base + CORNER, Ordering::Release);
        for (done, (at, call)) in CALLS.iter().enumerate() {
            // SAFETY: a direct call whose bytes were compared above, to a function of `corner`'s signature.
            unsafe { winmac_loader::detour::call_site(base + at, call, corner as *const () as usize) }
                .map_err(|e| format!("{done} of {} calls redirected, then: {e}", CALLS.len()))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A camera at `c` turned by `yaw` about z, with the title's projection carrying `jitter` and its 416x240
    /// cull viewport.
    fn view(c: [f64; 3], yaw: f64, jitter: [f32; 2]) -> [[f32; 16]; 3] {
        let (s, k) = yaw.sin_cos();
        // Rows of the rotation: right, up (z) and back, as columns of a row-vector camera.
        let r = [[k, 0.0, s], [s, 0.0, -k], [0.0, 1.0, 0.0]];
        let t: [f64; 3] = std::array::from_fn(|j| -(0..3).map(|i| c[i] * r[i][j]).sum::<f64>());
        let row = |v: [f64; 3], w: f32| [v[0] as f32, v[1] as f32, v[2] as f32, w];
        let camera = [row(r[0], 0.0), row(r[1], 0.0), row(r[2], 0.0), row(t, 1.0)].concat();
        let projection = [
            1.218_750_1, 0.0, 0.0, 0.0, //
            0.0, 2.166_667, 0.0, 0.0, //
            jitter[0], jitter[1], -1.000_005, -1.0, //
            0.0, 0.0, -0.050_000_25, 0.0,
        ];
        let viewport = [
            208.0, 0.0, 0.0, 0.0, //
            0.0, -120.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            208.0, 120.0, 0.0, 1.0,
        ];
        [camera.try_into().unwrap(), projection, viewport]
    }

    /// The same sum in 32-bit floats, the inverse by cofactors as a matrix library does it.
    fn far_point_f32([camera, projection, viewport]: &[[f32; 16]; 3], x: f32, y: f32) -> [f32; 3] {
        type M = [[f32; 4]; 4];
        let rows = |m: &[f32; 16]| -> M { std::array::from_fn(|r| std::array::from_fn(|c| m[r * 4 + c])) };
        let mul = |a: &M, b: &M| -> M { std::array::from_fn(|r| std::array::from_fn(|c| (0..4).map(|k| a[r][k] * b[k][c]).sum())) };
        let m = mul(&mul(&rows(camera), &rows(projection)), &rows(viewport));
        let minor = |r: usize, c: usize| {
            let at = |i: usize, j: usize| m[i + usize::from(i >= r)][j + usize::from(j >= c)];
            at(0, 0) * (at(1, 1) * at(2, 2) - at(1, 2) * at(2, 1)) - at(0, 1) * (at(1, 0) * at(2, 2) - at(1, 2) * at(2, 0))
                + at(0, 2) * (at(1, 0) * at(2, 1) - at(1, 1) * at(2, 0))
        };
        let signed = |r: usize, c: usize| if (r + c) % 2 == 0 { minor(r, c) } else { -minor(r, c) };
        let det: f32 = (0..4).map(|c| m[0][c] * signed(0, c)).sum();
        let at = [x, y, 1.0, 1.0];
        let h: [f32; 4] = std::array::from_fn(|c| (0..4).map(|k| at[k] * (signed(c, k) / det)).sum());
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    }

    fn largest_step(points: &[[f32; 3]]) -> f32 {
        let step = |w: &[[f32; 3]]| (0..3).map(|k| (w[1][k] - w[0][k]).powi(2)).sum::<f32>().sqrt();
        points.windows(2).map(step).fold(0.0, f32::max)
    }

    /// The fault and the fix: 64 frames with the camera standing still, only the jitter differs (half a pixel
    /// either way of 1120x624).
    #[test]
    fn a_still_camera_keeps_its_far_corners() {
        for (place, yaw) in [([300.0, 200.0, 30.0], 0.3), ([-3805.5, -6096.5, 12.5], 1.1), ([2000.0, -900.0, 60.0], 2.4)] {
            let mut seed = 1u32;
            let mut half = || {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1 << 24) as f32 - 0.5
            };
            let frames: Vec<_> = (0..64).map(|_| view(place, yaw, [half() * 2.0 / 1120.0, half() * 2.0 / 624.0])).collect();
            let single: Vec<_> = frames.iter().map(|m| far_point_f32(m, 416.0, 0.0)).collect();
            let double: Vec<_> = frames.iter().map(|m| far_point(m, 416.0, 0.0).map(|p| [p[0], p[1], p[2]]).unwrap()).collect();
            // The jitter itself moves a point 10,000 units away by some 15.
            assert!(largest_step(&double) < 40.0, "{place:?}: {}", largest_step(&double));
            assert!(largest_step(&single) > 200.0, "{place:?}: {}", largest_step(&single));
        }
    }

    #[test]
    fn far_corners_lie_on_the_far_plane() {
        let c = [-3805.496_f64, -6096.4756, 2592.5566];
        let yaw = 0.7_f64;
        let m = view(c, yaw, [0.0; 2]);
        let p = |i: usize| f64::from(m[1][i]);
        // Depth 1 is (z p10 + p14) / (z p11) = 1, so z = p14 / (p11 - p10).
        let z = p(14) / (p(11) - p(10));
        for (x, y, ndc) in [(0.0, 0.0, [-1.0, 1.0]), (416.0, 0.0, [1.0, 1.0]), (416.0, 240.0, [1.0, -1.0]), (0.0, 240.0, [-1.0, -1.0])] {
            let seen = [ndc[0] * -z / p(0), ndc[1] * -z / p(5), z];
            let (s, k) = yaw.sin_cos();
            let want = [c[0] + k * seen[0] + s * seen[2], c[1] + s * seen[0] - k * seen[2], c[2] + seen[1]];
            let got = far_point(&m, x, y).unwrap();
            for i in 0..3 {
                assert!((f64::from(got[i]) - want[i]).abs() < 0.05, "({x}, {y}): {got:?} against {want:?}");
            }
            assert_eq!(got[3], 1.0);
        }
    }

    #[test]
    fn a_view_with_no_inverse_is_left_to_the_title() {
        assert_eq!(far_point(&[[0.0; 16]; 3], 1.0, 1.0), None);
        let mut m = view([0.0; 3], 0.0, [0.0; 2]);
        m[0][0] = f32::NAN;
        assert_eq!(far_point(&m, 1.0, 1.0), None);
    }

    #[test]
    fn the_calls_are_calls_of_the_corner_function() {
        for (at, call) in CALLS {
            let to = i32::from_le_bytes(call[1..].try_into().unwrap());
            assert_eq!((call[0], (at as i64 + 5 + i64::from(to)) as usize), (0xE8, CORNER), "{at:#x}");
        }
    }

    #[test]
    fn off_unless_asked_for() {
        assert!(!wanted(None) && !wanted(Some("")) && !wanted(Some("0")));
        assert!(wanted(Some("1")) && wanted(Some(" on ")));
    }

    /// Code of ours where the title's lies: the corner function's own start, then one that hands `x` and `y` back in
    /// both points; and one caller for each of the eight calls.
    #[cfg(windows)]
    mod mapped {
        use super::*;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn VirtualAlloc(at: *const core::ffi::c_void, size: usize, kind: u32, protect: u32) -> *mut core::ffi::c_void;
        }
        const RESERVE_AND_COMMIT: u32 = 0x3000;
        const PAGE_EXECUTE_READWRITE: u32 = 0x40;
        const SIZE: usize = CORNER + 0x1000;

        type Corner = unsafe extern "system" fn(*const u8, f32, f32, *mut [f32; 4], *mut [f32; 4]);

        fn image() -> usize {
            // SAFETY: a fresh mapping of ours.
            let base = unsafe { VirtualAlloc(std::ptr::null(), SIZE, RESERVE_AND_COMMIT, PAGE_EXECUTE_READWRITE) } as usize;
            assert_ne!(base, 0);
            let put = |at: usize, code: &[u8]| {
                // SAFETY: inside our mapping.
                unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), (base + at) as *mut u8, code.len()) };
            };
            let mut function = CORNER_CODE.to_vec();
            function.extend([0x48, 0x8B, 0x84, 0x24, 0xB0, 0, 0, 0]); // mov rax, [rsp + 0xB0]: the far point
            function.extend([0xC4, 0xC1, 0x7A, 0x11, 0x09, 0xC4, 0xC1, 0x7A, 0x11, 0x51, 0x04]); // near = x, y
            function.extend([0xC5, 0xFA, 0x11, 0x08, 0xC5, 0xFA, 0x11, 0x50, 0x04]); // far = x, y
            // The eight registers its start saved, loaded again: the same instructions, 28 for 29.
            let mut saved = CORNER_CODE[7..54].to_vec();
            for i in 2..saved.len() {
                if saved[i] == 0x29 && saved[i - 2] == 0xC5 {
                    saved[i] = 0x28;
                }
            }
            function.extend(saved);
            function.extend([0x48, 0x81, 0xC4, 0x88, 0, 0, 0, 0xC3]); // add rsp, 0x88; ret
            put(CORNER, &function);
            for (at, call) in CALLS {
                // sub rsp, 0x38; mov rax, [rsp + 0x60]; mov [rsp + 0x20], rax; the call; add rsp, 0x38; ret
                let before = [0x48, 0x83, 0xEC, 0x38, 0x48, 0x8B, 0x44, 0x24, 0x60, 0x48, 0x89, 0x44, 0x24, 0x20];
                put(at - before.len(), &[&before[..], &call, &[0x48, 0x83, 0xC4, 0x38, 0xC3]].concat());
            }
            base
        }

        #[test]
        fn every_call_gets_the_titles_near_point_and_our_far_one() {
            let base = image();
            let matrices = view([300.0, 200.0, 30.0], 0.3, [0.0004, -0.0007]);
            let mut seen = vec![0u8; 0x400];
            for (at, m) in MATRICES.into_iter().zip(&matrices) {
                seen[at..at + 64].copy_from_slice(&m.map(f32::to_le_bytes).concat());
            }
            let ask = |at: usize| {
                let (mut near, mut far) = ([9.0f32; 4], [9.0f32; 4]);
                // SAFETY: the caller written above, of this signature.
                unsafe { std::mem::transmute::<usize, Corner>(base + at - 14)(seen.as_ptr(), 416.0, 240.0, &mut near, &mut far) };
                (near, far)
            };
            let titles = [416.0, 240.0, 9.0, 9.0];
            for (at, _) in CALLS {
                assert_eq!(ask(at), (titles, titles), "{at:#x} as the title has it");
            }
            // SAFETY: our mapping, nothing runs in it now.
            unsafe { site::place(base, SIZE) }.unwrap();
            let ours = far_point(&matrices, 416.0, 240.0).unwrap();
            for (at, _) in CALLS {
                assert_eq!(ask(at), (titles, ours), "{at:#x}");
            }
        }

        #[test]
        fn another_build_is_left_alone() {
            let base = image();
            let (last, call) = CALLS[7];
            // SAFETY: our mapping.
            unsafe { *((base + last + 1) as *mut u8) ^= 1 };
            // SAFETY: as above.
            assert!(unsafe { site::place(base, SIZE) }.is_err());
            // SAFETY: as above. The first call is as it was.
            assert_eq!(unsafe { std::slice::from_raw_parts((base + CALLS[0].0) as *const u8, 5) }, CALLS[0].1);
            // SAFETY: as above; an image too small is never read.
            unsafe { *((base + last + 1) as *mut u8) = call[1] };
            // SAFETY: as above.
            assert!(unsafe { site::place(base, CORNER) }.is_err());
        }
    }
}
