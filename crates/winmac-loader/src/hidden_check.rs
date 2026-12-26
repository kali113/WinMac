//! `WINMAC_HIDDEN_CHECK=1` (off unless set; the supported build only): the title's search for hidden objects with less
//! work for the processor. Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! Before it draws, the title finds out which objects are hidden behind others. It draws a few simple meshes into a
//! small depth picture of 4x3 tiles, all on the processor, in every frame. Three functions of that are replaced whole:
//!
//! - a mesh (+0x4de9760): four corners at a time, and its triangles in one loop. The title calls a function for every
//!   triangle, which saves and restores ten registers each time;
//! - one triangle (+0x4de98b0), for the title's other callers;
//! - a tile's large triangles (+0x5283bf0): the numbers that all parts of the tile share are worked out once per
//!   triangle and not once per part.
//!
//! What comes out is the same to the last bit, so the same objects are drawn: the same instructions for 1/x, the same
//! order of rounding. A mesh that reaches behind the camera still goes to the title's own function (+0x4dea190), and
//! the small triangles' function (+0x52836e0) stays the title's.
//!
//! x86-64 only (Wine with Rosetta). The native ARM64 build leaves the title's code as it is.

use std::arch::x86_64::*;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::detour::{DetourError, replace};

const SWITCH: &str = "WINMAC_HIDDEN_CHECK";

const MESH_AT: usize = 0x4de_9760;
const MESH_ENTRY: [u8; 17] =
    [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0xb8, 0x78, 0x10, 0x00, 0x00];
const TRIANGLE_AT: usize = 0x4de_98b0;
const TRIANGLE_ENTRY: [u8; 18] = [
    0x56, 0x57, 0x48, 0x81, 0xec, 0x38, 0x01, 0x00, 0x00, 0xc5, 0x78, 0x29, 0xbc, 0x24, 0x20, 0x01, 0x00, 0x00,
];
const LARGE_AT: usize = 0x528_3bf0;
const LARGE_ENTRY: [u8; 19] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0x18, 0x07, 0x00, 0x00,
];
/// The title's way for a mesh that reaches behind the camera; stays as it is.
const CLIPPED_MESH_AT: usize = 0x4de_a190;

/// Where the title's image lies, for the function above.
static TITLE: AtomicUsize = AtomicUsize::new(0);

type ClipAndBinMeshFn = unsafe extern "win64" fn(*mut u8, *const [f32; 4], *const u8, i32, i32, *mut u8, i32) -> i32;
type TransformAndBinMeshFn = unsafe extern "win64" fn(*mut u8, *const [f32; 4], *const u8, i32, i32, i32);

/// A corner in the small picture: x, y, z, w.
#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
struct Vertex([f32; 4]);

/// The title's object for one such search: per tile the number of large triangles and the place of the next small one
/// (its list fills from both ends), the matrix, the flags and the depth limit for tiny triangles, the triangles so
/// far, the tiles' lists of 0x700 numbers, and the triangles, 64 bytes each.
const GRAPH_COUNTS_LARGE_OFF: usize = 0x00;
const GRAPH_COUNTS_SMALL_OFF: usize = 0x30;
const GRAPH_MATRIX_OFF: usize = 0x60;
const GRAPH_Z_THRESH_OFF: usize = 0xf0;
const GRAPH_FLAGS_OFF: usize = 0xf4;
const GRAPH_TRI_COUNT_OFF: usize = 0xf8;
const GRAPH_TILE_LISTS_OFF: usize = 0xfc;
const GRAPH_TILE_STRIDE: usize = 0xe00;
const GRAPH_TRI_BUFFER_OFF: usize = 0xa900;
const MAX_BATCH_TRIS: i32 = 0x700;
/// A mesh begins only while fewer triangles than this are in.
const LAST_OPEN_TRI: i32 = 0x6fd;
/// A corner's number is a byte.
const STACK_VERTS: usize = 256;

fn on(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// Puts the three functions in if `WINMAC_HIDDEN_CHECK=1`; `size` is the image's. All three or none: each is compared
/// before the first is written.
///
/// # Safety
/// The title's image is mapped at `base` for `size` bytes and stays mapped; no thread runs its code yet.
pub unsafe fn install(base: usize, size: usize) {
    if !on(std::env::var(SWITCH).ok().as_deref()) {
        return;
    }
    // SAFETY: the caller's promise.
    match unsafe { place(base, size) } {
        Ok(()) => tracing::info!("hidden objects: the search's three functions are ours ({SWITCH})"),
        Err(why) => tracing::warn!("hidden objects: the search stays the title's: {why}"),
    }
}

unsafe fn place(base: usize, size: usize) -> Result<(), String> {
    if !(std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")) {
        return Err("AVX2 and FMA are not announced (ROSETTA_ADVERTISE_AVX=1)".to_owned());
    }
    let sites: [(usize, &[u8], usize); 3] = [
        (MESH_AT, &MESH_ENTRY, mesh_entry as *const () as usize),
        (TRIANGLE_AT, &TRIANGLE_ENTRY, triangle_entry as *const () as usize),
        (LARGE_AT, &LARGE_ENTRY, large_entry as *const () as usize),
    ];
    if size < LARGE_AT + LARGE_ENTRY.len() {
        return Err("the image is too small to be the known build".to_owned());
    }
    for (at, entry, _) in &sites {
        // SAFETY: inside the image, by the size.
        if unsafe { std::slice::from_raw_parts((base + at) as *const u8, entry.len()) } != *entry {
            return Err(DetourError::OtherCode(base + at).to_string());
        }
    }
    TITLE.store(base, Ordering::Release);
    for (at, entry, ours) in sites {
        // SAFETY: whole functions whose first instructions these are, ours with the same signatures; nothing runs yet.
        unsafe { replace(base + at, entry, ours) }.map_err(|why| why.to_string())?;
    }
    Ok(())
}

use ours::{large_entry, mesh_entry, triangle_entry};

#[allow(clippy::undocumented_unsafe_blocks)] // All of it reads and writes the title's object, laid out as above.
mod ours {
    use super::*;

    /// 1/x as the title works it out: the processor's estimate, then two Newton steps with these very instructions, so
    /// that every bit is the same.
    #[target_feature(enable = "avx2,fma")]
    #[inline]
    unsafe fn rcp_nr2_ps(x: __m128, one: __m128) -> __m128 {
        // Keep the signs of propagated NaNs identical to the retail NR steps.
        // Negating an operand before an ordinary FMA can flip the payload sign.
        let mut result = x;
        unsafe {
            core::arch::asm!(
                "vrcpps {r}, {x}",
                "vmovaps {tmp}, {r}",
                "vfmsub213ps {tmp}, {x}, {one}",
                "vfnmadd132ps {tmp}, {r}, {r}",
                "vfmsub213ps {x}, {tmp}, {one}",
                "vfnmadd132ps {x}, {tmp}, {tmp}",
                x = inout(xmm_reg) result,
                one = in(xmm_reg) one,
                r = out(xmm_reg) _,
                tmp = out(xmm_reg) _,
                options(nomem, nostack)
            );
        }
        result
    }

    // `a * b - c` with the title's instruction and order of operands (+0x4de9b3a, +0x4de9b4d): the compiler may turn it
    // into one that gives a NaN the other sign.
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn slope_numerator(mut a: __m128, b: __m128, c: __m128) -> __m128 {
        unsafe {
            core::arch::asm!(
                "vfmsub213ps {a}, {b}, {c}",
                a = inout(xmm_reg) a,
                b = in(xmm_reg) b,
                c = in(xmm_reg) c,
                options(nomem, nostack)
            );
        }
        a
    }

    /// The corners of a mesh in the small picture (as +0x4dea0f0 does one at a time), four with each 1/w.
    #[target_feature(enable = "avx2,fma")]
    #[inline]
    unsafe fn transform_vertices(
        mat_ptr: *const u8,
        verts_in: *const [f32; 4],
        verts_out: *mut Vertex,
        vert_count: i32,
    ) {
        if vert_count <= 0 {
            return;
        }
        let count = vert_count as usize;
        let r0 = unsafe { _mm_loadu_ps(mat_ptr.cast()) };
        let r1 = unsafe { _mm_loadu_ps(mat_ptr.add(0x10).cast()) };
        let r2 = unsafe { _mm_loadu_ps(mat_ptr.add(0x20).cast()) };
        let r3 = unsafe { _mm_loadu_ps(mat_ptr.add(0x30).cast()) };
        let z_scale = unsafe { _mm_broadcast_ss(&*(mat_ptr.add(0x6c) as *const f32)) };
        let one = _mm_set1_ps(1.0);

        let mut i = 0usize;
        while i + 4 <= count {
            let p0 = unsafe {
                let vp = verts_in.add(i) as *const f32;
                let x = _mm_broadcast_ss(&*vp);
                let y = _mm_broadcast_ss(&*vp.add(1));
                let z = _mm_broadcast_ss(&*vp.add(2));
                _mm_fmadd_ps(z, r2, _mm_fmadd_ps(y, r1, _mm_fmadd_ps(x, r0, r3)))
            };
            let p1 = unsafe {
                let vp = verts_in.add(i + 1) as *const f32;
                let x = _mm_broadcast_ss(&*vp);
                let y = _mm_broadcast_ss(&*vp.add(1));
                let z = _mm_broadcast_ss(&*vp.add(2));
                _mm_fmadd_ps(z, r2, _mm_fmadd_ps(y, r1, _mm_fmadd_ps(x, r0, r3)))
            };
            let p2 = unsafe {
                let vp = verts_in.add(i + 2) as *const f32;
                let x = _mm_broadcast_ss(&*vp);
                let y = _mm_broadcast_ss(&*vp.add(1));
                let z = _mm_broadcast_ss(&*vp.add(2));
                _mm_fmadd_ps(z, r2, _mm_fmadd_ps(y, r1, _mm_fmadd_ps(x, r0, r3)))
            };
            let p3 = unsafe {
                let vp = verts_in.add(i + 3) as *const f32;
                let x = _mm_broadcast_ss(&*vp);
                let y = _mm_broadcast_ss(&*vp.add(1));
                let z = _mm_broadcast_ss(&*vp.add(2));
                _mm_fmadd_ps(z, r2, _mm_fmadd_ps(y, r1, _mm_fmadd_ps(x, r0, r3)))
            };

            // Pack [p0.w, p1.w, p2.w, p3.w] into one XMM for a single 4-lane vrcpps + 2x NR.
            let w01 = _mm_unpackhi_ps(p0, p1); // [p0.z, p1.z, p0.w, p1.w]
            let w23 = _mm_unpackhi_ps(p2, p3); // [p2.z, p3.z, p2.w, p3.w]
            let ws = _mm_movehl_ps(w23, w01); // [p0.w, p1.w, p2.w, p3.w]
            let inv_ws = unsafe { rcp_nr2_ps(ws, one) };

            let iw0 = _mm_shuffle_ps::<0x00>(inv_ws, inv_ws);
            let iw1 = _mm_shuffle_ps::<0x55>(inv_ws, inv_ws);
            let iw2 = _mm_shuffle_ps::<0xaa>(inv_ws, inv_ws);
            let iw3 = _mm_shuffle_ps::<0xff>(inv_ws, inv_ws);

            let o0 = _mm_blend_ps::<0x04>(_mm_mul_ps(iw0, p0), _mm_mul_ps(p0, z_scale));
            let o1 = _mm_blend_ps::<0x04>(_mm_mul_ps(iw1, p1), _mm_mul_ps(p1, z_scale));
            let o2 = _mm_blend_ps::<0x04>(_mm_mul_ps(iw2, p2), _mm_mul_ps(p2, z_scale));
            let o3 = _mm_blend_ps::<0x04>(_mm_mul_ps(iw3, p3), _mm_mul_ps(p3, z_scale));

            unsafe {
                _mm_store_ps(verts_out.add(i).cast(), o0);
                _mm_store_ps(verts_out.add(i + 1).cast(), o1);
                _mm_store_ps(verts_out.add(i + 2).cast(), o2);
                _mm_store_ps(verts_out.add(i + 3).cast(), o3);
            }
            i += 4;
        }

        while i < count {
            unsafe {
                let vp = verts_in.add(i) as *const f32;
                let x = _mm_broadcast_ss(&*vp);
                let y = _mm_broadcast_ss(&*vp.add(1));
                let z = _mm_broadcast_ss(&*vp.add(2));
                let p = _mm_fmadd_ps(z, r2, _mm_fmadd_ps(y, r1, _mm_fmadd_ps(x, r0, r3)));
                let w = _mm_shuffle_ps::<0xff>(p, p);
                let inv_w = rcp_nr2_ps(w, one);
                let out = _mm_blend_ps::<0x04>(_mm_mul_ps(inv_w, p), _mm_mul_ps(p, z_scale));
                _mm_store_ps(verts_out.add(i).cast(), out);
            }
            i += 1;
        }
    }

    /// Whether a triangle of at most two pixels covers one of their 4x4 samples (+0x4de9f00).
    #[target_feature(enable = "avx2,fma")]
    #[inline]
    unsafe fn covers_a_sample(c: __m128, a: __m128, b: __m128, bbox: __m128) -> bool {
        let two = _mm_set1_ps(2.0);
        // Meant as wider or higher than two pixels, but the title subtracts x from y here (+0x4de9f31). Kept.
        let diff = _mm_sub_ps(_mm_shuffle_ps::<0xfe>(bbox, bbox), bbox);
        let cmp = _mm_cmp_ps::<_CMP_LE_OS>(diff, two);
        if (!_mm_movemask_ps(cmp) & 3) != 0 {
            return true;
        }

        let sub_y = _mm_set_ps(0.5, 0.5, 0.0, 0.0);
        let sub_x = _mm_set_ps(0.5, 0.0, 0.5, 0.0);
        let sign = _mm_set1_ps(-0.0);
        let sign256 = _mm256_set1_ps(-0.0);

        let a0 = _mm_shuffle_ps::<0x00>(a, a);
        let a1 = _mm_shuffle_ps::<0x55>(a, a);
        let a2 = _mm_shuffle_ps::<0xaa>(a, a);
        let b0 = _mm_shuffle_ps::<0x00>(b, b);
        let b1 = _mm_shuffle_ps::<0x55>(b, b);
        let b2 = _mm_shuffle_ps::<0xaa>(b, b);

        let off0_128 = _mm_fnmadd_ps(sub_x, b0, _mm_mul_ps(a0, sub_y));
        let off1_128 = _mm_fnmadd_ps(sub_x, b1, _mm_mul_ps(a1, sub_y));
        let off2_128 = _mm_fnmadd_ps(sub_x, b2, _mm_mul_ps(a2, sub_y));

        let mut off0 = _mm256_set_m128(off0_128, off0_128);
        let mut off1 = _mm256_set_m128(off1_128, off1_128);
        let mut off2 = _mm256_set_m128(off2_128, off2_128);

        let neg_b_128 = _mm_xor_ps(b, sign);
        let neg_b = _mm256_set_m128(neg_b_128, neg_b_128);

        let bx = _mm_shuffle_ps::<0x00>(bbox, bbox);
        let by = _mm_shuffle_ps::<0xaa>(bbox, bbox);
        let base_128 = _mm_fnmadd_ps(b, bx, _mm_fmadd_ps(by, a, c));
        let base = _mm256_set_m128(base_128, base_128);
        let q01 = _mm256_fmadd_ps(
            neg_b,
            _mm256_set_ps(1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0),
            base,
        );

        let e0 = _mm256_shuffle_ps::<0x00>(q01, q01);
        let e1 = _mm256_shuffle_ps::<0x55>(q01, q01);
        let e2 = _mm256_shuffle_ps::<0xaa>(q01, q01);

        // Row 0
        let m0 = _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_xor_ps(off0, sign256), e0);
        let m1 = _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_xor_ps(off1, sign256), e1);
        let m2 = _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_xor_ps(off2, sign256), e2);
        if _mm256_testz_ps(_mm256_and_ps(m1, m2), m0) == 0 {
            return true;
        }

        let neg_a = _mm_xor_ps(a, sign);
        let da0 = _mm256_broadcastss_ps(neg_a);
        let da1 = _mm256_broadcastss_ps(_mm_shuffle_ps::<0x55>(neg_a, neg_a));
        let da2 = _mm256_broadcastss_ps(_mm_shuffle_ps::<0xaa>(neg_a, neg_a));

        // Row 1
        off0 = _mm256_sub_ps(da0, off0);
        off1 = _mm256_sub_ps(da1, off1);
        off2 = _mm256_sub_ps(da2, off2);
        let m0 = _mm256_cmp_ps::<_CMP_LT_OS>(off0, e0);
        let m1 = _mm256_cmp_ps::<_CMP_LT_OS>(off1, e1);
        let m2 = _mm256_cmp_ps::<_CMP_LT_OS>(off2, e2);
        if _mm256_testz_ps(_mm256_and_ps(m1, m2), m0) == 0 {
            return true;
        }

        // Row 2
        off0 = _mm256_add_ps(off0, da0);
        off1 = _mm256_add_ps(off1, da1);
        off2 = _mm256_add_ps(off2, da2);
        let m0 = _mm256_cmp_ps::<_CMP_LT_OS>(off0, e0);
        let m1 = _mm256_cmp_ps::<_CMP_LT_OS>(off1, e1);
        let m2 = _mm256_cmp_ps::<_CMP_LT_OS>(off2, e2);
        if _mm256_testz_ps(_mm256_and_ps(m1, m2), m0) == 0 {
            return true;
        }

        // Row 3
        off0 = _mm256_add_ps(off0, da0);
        off1 = _mm256_add_ps(off1, da1);
        off2 = _mm256_add_ps(off2, da2);
        let m0 = _mm256_cmp_ps::<_CMP_LT_OS>(off0, e0);
        let m1 = _mm256_cmp_ps::<_CMP_LT_OS>(off1, e1);
        let m2 = _mm256_cmp_ps::<_CMP_LT_OS>(off2, e2);
        _mm256_testz_ps(_mm256_and_ps(m1, m2), m0) == 0
    }

    /// One triangle set up and entered in the lists of the 4x3 tiles it touches (+0x4de98b0); gives how many those are.
    /// A macro and not a function: a call would save and restore ten registers for every triangle.
    macro_rules! bin_triangle {
        ($graph:expr, $v0:expr, $v1:expr, $v2:expr, $tri_out_base:expr, $local_tri_idx:expr, $base_tri_idx:expr) => {{
            let graph: *mut u8 = $graph;
            let v0: __m128 = $v0;
            let v1: __m128 = $v1;
            let v2: __m128 = $v2;
            let tri_out_base: *mut u8 = $tri_out_base;
            let local_tri_idx: i32 = $local_tri_idx;
            let base_tri_idx: i32 = $base_tri_idx;
            'bin: {
                let zero = _mm_setzero_ps();
                let t0 = _mm_unpacklo_ps(v0, v2); // [x0, x2, y0, y2]
                let t1 = _mm_unpacklo_ps(v1, zero); // [x1,  0, y1,  0]
                let xs = _mm_unpacklo_ps(t0, t1); // [x0, x1, x2,  0]
                let ys = _mm_unpackhi_ps(t0, t1); // [y0, y1, y2,  0]

                let dx = _mm_sub_ps(xs, _mm_shuffle_ps::<0xc9>(xs, xs)); // [x0-x1, x1-x2, x2-x0, 0]
                let dy = _mm_sub_ps(ys, _mm_shuffle_ps::<0xc9>(ys, ys)); // [y0-y1, y1-y2, y2-y0, 0]

                let dy0 = _mm_shuffle_ps::<0x00>(dy, dy);
                let dx2 = _mm_shuffle_ps::<0xaa>(dx, dx);
                let dy2 = _mm_shuffle_ps::<0xaa>(dy, dy);
                let dx0 = _mm_shuffle_ps::<0x00>(dx, dx);
                // area = (x0-x1)*(y2-y0) - (y0-y1)*(x2-x0)
                let area = _mm_fmsub_ps(dx0, dy2, _mm_mul_ps(dy0, dx2));
                let area_nle = _mm_cmp_ps::<_CMP_NLE_US>(area, zero);
                if _mm_testz_ps(area_nle, area_nle) != 0 {
                    break 'bin 0u32;
                }

                let flags = unsafe { (graph.add(GRAPH_FLAGS_OFF) as *const u32).read() };
                let vmin = _mm_min_ps(_mm_min_ps(v0, v1), v2);
                let floor_min = _mm_round_ps::<0x01>(vmin);
                let vmax = _mm_max_ps(_mm_max_ps(v0, v1), v2);
                let extent = _mm_sub_ps(vmax, floor_min);
                let size_v = _mm_max_ss(extent, _mm_movehdup_ps(extent));
                let size = _mm_cvtss_f32(size_v);

                // Not `size <= 4.0` turned round: a NaN is not small.
                let is_small = 4.0_f32 >= size;

                let is_tiny = 2.0_f32 >= size;
                if is_tiny {
                    if flags & 1 != 0 {
                        let z_thresh = unsafe { (graph.add(GRAPH_Z_THRESH_OFF) as *const f32).read() };
                        let z0 = _mm_cvtss_f32(_mm_castpd_ps(_mm_shuffle_pd::<1>(
                            _mm_castps_pd(v0),
                            _mm_castps_pd(v0),
                        )));
                        let z1 = _mm_cvtss_f32(_mm_castpd_ps(_mm_shuffle_pd::<1>(
                            _mm_castps_pd(v1),
                            _mm_castps_pd(v1),
                        )));
                        let z2 = _mm_cvtss_f32(_mm_castpd_ps(_mm_shuffle_pd::<1>(
                            _mm_castps_pd(v2),
                            _mm_castps_pd(v2),
                        )));
                        if z0 > z_thresh && z1 > z_thresh && z2 > z_thresh {
                            break 'bin 0u32;
                        }
                    }
                    if flags & 2 != 0 {
                        let half = _mm_set1_ps(0.5);
                        let r0 = _mm_round_ps::<0x03>(_mm_add_ps(half, v0));
                        let r1 = _mm_round_ps::<0x03>(_mm_add_ps(v1, half));
                        if (!_mm_movemask_ps(_mm_cmp_ps::<_CMP_EQ_OQ>(r0, r1)) & 3) == 0 {
                            let r2 = _mm_round_ps::<0x03>(_mm_add_ps(half, v2));
                            if (!_mm_movemask_ps(_mm_cmp_ps::<_CMP_EQ_OQ>(r2, r1)) & 3) == 0 {
                                break 'bin 0u32;
                            }
                        }
                    }
                }

                let one = _mm_set1_ps(1.0);
                let sign = _mm_set1_ps(-0.0);

                // 1 / [z0, z1, z2, 0].
                let zs = _mm_unpacklo_ps(_mm_unpackhi_ps(v0, v2), _mm_unpackhi_ps(v1, zero));
                let inv_z = unsafe { rcp_nr2_ps(zs, one) };

                let dz = _mm_sub_ps(inv_z, _mm_shuffle_ps::<0xc9>(inv_z, inv_z));
                let dz0 = _mm_shuffle_ps::<0x00>(dz, dz);
                let dz2 = _mm_shuffle_ps::<0xaa>(dz, dz);

                let num_x = unsafe { slope_numerator(dy0, dz2, _mm_mul_ps(dy2, dz0)) };
                let num_y = unsafe { slope_numerator(dx2, dz0, _mm_mul_ps(dz2, dx0)) };

                let inv_area = unsafe { rcp_nr2_ps(area, one) };
                let dz_dx = _mm_mul_ps(inv_area, num_x);
                let dz_dy = _mm_mul_ps(inv_area, num_y);

                let v0x = _mm_shuffle_ps::<0x00>(v0, v0);
                let v0y = _mm_shuffle_ps::<0x55>(v0, v0);
                let z_base = _mm_fmadd_ps(
                    dz_dy,
                    v0y,
                    _mm_fmadd_ps(dz_dx, v0x, _mm_shuffle_ps::<0x00>(inv_z, inv_z)),
                );

                let edge_c = _mm_fnmadd_ps(ys, dx, _mm_mul_ps(dy, xs));

                let tri_c = _mm_insert_ps::<0x30>(edge_c, z_base);
                let neg_dz_dy = _mm_xor_ps(sign, _mm_shuffle_ps::<0x00>(dz_dy, dz_dy));
                let tri_a = _mm_blend_ps::<0x08>(dx, neg_dz_dy);
                let tri_b = _mm_insert_ps::<0x30>(dy, dz_dx);
                let tri_bbox = _mm_unpacklo_ps(floor_min, vmax);

                if is_tiny
                    && (flags & 4 != 0)
                    && !unsafe { covers_a_sample(tri_c, tri_a, tri_b, tri_bbox) }
                {
                    break 'bin 0u32;
                }

                // Which of the 4x3 tiles (+0x4de9bf0 to +0x4de9dc0).
                let area_ok = _mm_cmp_ps::<_CMP_LT_OS>(_mm_xor_ps(area, sign), area);

                let c32 = _mm_set1_ps(32.0);
                let c24 = _mm_set1_ps(24.0);
                let corner_x = _mm_and_ps(_mm_cmp_ps::<_CMP_LT_OS>(tri_b, zero), c32);
                let corner_y = _mm_and_ps(_mm_cmp_ps::<_CMP_NLT_US>(tri_a, zero), c24);
                let step_y24 = _mm_mul_ps(tri_a, c24);
                let base_e = _mm_fmsub_ps(tri_b, corner_x, _mm_mul_ps(tri_a, corner_y));

                let col_x_lo = _mm_set_ps(96.0, 64.0, 32.0, 0.0);
                let col_x_hi = _mm_set_ps(128.0, 96.0, 64.0, 32.0);

                let rhs_e0 = _mm_fnmadd_ps(
                    col_x_lo,
                    _mm_shuffle_ps::<0x00>(tri_b, tri_b),
                    _mm_shuffle_ps::<0x00>(tri_c, tri_c),
                );
                let rhs_e1 = _mm_fnmadd_ps(
                    col_x_lo,
                    _mm_shuffle_ps::<0x55>(tri_b, tri_b),
                    _mm_shuffle_ps::<0x55>(tri_c, tri_c),
                );
                let rhs_e2 = _mm_fnmadd_ps(
                    col_x_lo,
                    _mm_shuffle_ps::<0xaa>(tri_b, tri_b),
                    _mm_shuffle_ps::<0xaa>(tri_c, tri_c),
                );

                let col_ok = _mm_and_ps(
                    _mm_and_ps(
                        _mm_cmp_ps::<_CMP_LT_OS>(col_x_lo, _mm_shuffle_ps::<0x00>(vmax, vmax)),
                        _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0x00>(floor_min, floor_min), col_x_hi),
                    ),
                    area_ok,
                );

                let min_y_s = _mm_movehdup_ps(floor_min);
                let max_y_s = _mm_movehdup_ps(vmax);

                // Row 0: y in [0, 24)
                let r0_s = _mm_and_ps(
                    _mm_cmp_ps::<_CMP_LT_OS>(min_y_s, _mm_set_ss(24.0)),
                    _mm_cmp_ps::<_CMP_LT_OS>(zero, max_y_s),
                );
                let r0_ok = _mm_shuffle_ps::<0x00>(r0_s, r0_s);
                let hit_r0 = _mm_and_ps(
                    _mm_and_ps(
                        _mm_and_ps(
                            _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0x00>(base_e, base_e), rhs_e0),
                            _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0x55>(base_e, base_e), rhs_e1),
                        ),
                        _mm_and_ps(
                            _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0xaa>(base_e, base_e), rhs_e2),
                            col_ok,
                        ),
                    ),
                    r0_ok,
                );

                // Row 1: y in [24, 48)
                let lhs1 = _mm_sub_ps(base_e, step_y24);
                let r1_s = _mm_and_ps(
                    _mm_cmp_ps::<_CMP_LT_OS>(min_y_s, _mm_set_ss(48.0)),
                    _mm_cmp_ps::<_CMP_LT_OS>(_mm_set_ss(24.0), max_y_s),
                );
                let r1_ok = _mm_shuffle_ps::<0x00>(r1_s, r1_s);
                let hit_r1 = _mm_and_ps(
                    _mm_and_ps(
                        _mm_and_ps(
                            _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0x00>(lhs1, lhs1), rhs_e0),
                            _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0x55>(lhs1, lhs1), rhs_e1),
                        ),
                        _mm_and_ps(
                            _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0xaa>(lhs1, lhs1), rhs_e2),
                            col_ok,
                        ),
                    ),
                    r1_ok,
                );

                // Row 2: y in [48, 72)
                let lhs2 = _mm_sub_ps(lhs1, step_y24);
                let r2_s = _mm_and_ps(
                    _mm_cmp_ps::<_CMP_LT_OS>(min_y_s, _mm_set_ss(72.0)),
                    _mm_cmp_ps::<_CMP_LT_OS>(_mm_set_ss(48.0), max_y_s),
                );
                let r2_ok = _mm_shuffle_ps::<0x00>(r2_s, r2_s);
                let hit_r2 = _mm_and_ps(
                    _mm_and_ps(
                        _mm_and_ps(
                            _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0x00>(lhs2, lhs2), rhs_e0),
                            _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0x55>(lhs2, lhs2), rhs_e1),
                        ),
                        _mm_and_ps(
                            _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0xaa>(lhs2, lhs2), rhs_e2),
                            col_ok,
                        ),
                    ),
                    r2_ok,
                );

                let k_tiles = (_mm_movemask_ps(hit_r0) as u32)
                    | ((_mm_movemask_ps(hit_r1) as u32) << 4)
                    | ((_mm_movemask_ps(hit_r2) as u32) << 8);
                if k_tiles == 0 {
                    break 'bin 0u32;
                }

                // The title writes the number into all twelve lists and moves the counts of the tiles touched. What lies
                // past a count is never read, so only those are written here.
                let dst = unsafe { tri_out_base.offset((local_tri_idx as isize) << 6) };
                unsafe {
                    _mm_storeu_ps(dst.cast(), tri_c);
                    _mm_storeu_ps(dst.add(0x10).cast(), tri_a);
                    _mm_storeu_ps(dst.add(0x20).cast(), tri_b);
                    _mm_storeu_ps(dst.add(0x30).cast(), tri_bbox);
                }

                let tri_id = local_tri_idx.wrapping_add(base_tri_idx) as u16;
                let (counts_off, step): (usize, i32) = if is_small {
                    (GRAPH_COUNTS_SMALL_OFF, -1)
                } else {
                    (GRAPH_COUNTS_LARGE_OFF, 1)
                };
                let counts_ptr = unsafe { graph.add(counts_off) as *mut i32 };
                let tiles_hit = k_tiles.count_ones();
                let mut mask = k_tiles;
                while mask != 0 {
                    let t = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    unsafe {
                        let count_ptr = counts_ptr.add(t);
                        let slot = count_ptr.read();
                        count_ptr.write(slot.wrapping_add(step));
                        let list_base =
                            graph.add(GRAPH_TILE_LISTS_OFF + t * GRAPH_TILE_STRIDE) as *mut u16;
                        list_base.offset(slot as isize).write(tri_id);
                    }
                }
                tiles_hit
            }
        }};
    }

    unsafe fn triangles_from(graph: *mut u8, base_tri_idx: i32) -> *mut u8 {
        unsafe {
            graph
                .add(GRAPH_TRI_BUFFER_OFF)
                .offset((base_tri_idx as isize) << 6)
        }
    }

    unsafe fn add_triangles(graph: *mut u8, added: i32) {
        unsafe {
            let p = graph.add(GRAPH_TRI_COUNT_OFF) as *mut i32;
            p.write(p.read().wrapping_add(added));
        }
    }

    #[inline(never)]
    unsafe extern "win64" fn clip_and_bin_mesh(
        graph: *mut u8,
        verts_in: *const [f32; 4],
        indices: *const u8,
        index_count: i32,
        vert_count: i32,
        base_tri_idx: i32,
    ) {
        let img = TITLE.load(Ordering::Relaxed);
        if img == 0 {
            return;
        }
        unsafe {
            let clip_fn: ClipAndBinMeshFn = std::mem::transmute(img + CLIPPED_MESH_AT);
            let added = clip_fn(
                graph,
                verts_in,
                indices,
                index_count,
                vert_count,
                triangles_from(graph, base_tri_idx),
                base_tri_idx,
            );
            add_triangles(graph, added);
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    unsafe fn dispatch_mesh(
        graph: *mut u8,
        verts_in: *const [f32; 4],
        indices: *const u8,
        index_count: i32,
        vert_count: i32,
        clip_flag: u8,
        on_stack: TransformAndBinMeshFn,
        on_heap: TransformAndBinMeshFn,
    ) {
        unsafe {
            let base_tri_idx = (graph.add(GRAPH_TRI_COUNT_OFF) as *const i32).read();
            if base_tri_idx > LAST_OPEN_TRI {
                return;
            }
            if clip_flag != 0 {
                clip_and_bin_mesh(graph, verts_in, indices, index_count, vert_count, base_tri_idx);
                return;
            }
            if index_count <= 0 {
                return;
            }
            if vert_count <= STACK_VERTS as i32 {
                on_stack(graph, verts_in, indices, index_count, vert_count, base_tri_idx);
            } else {
                on_heap(graph, verts_in, indices, index_count, vert_count, base_tri_idx);
            }
        }
    }

    /// A whole mesh (+0x4de9760): its corners, then its triangles.
    #[target_feature(enable = "avx2,fma")]
    #[inline]
    unsafe fn bin_mesh(
        graph: *mut u8,
        verts_in: *const [f32; 4],
        indices: *const u8,
        index_count: i32,
        vert_count: i32,
        base_tri_idx: i32,
        verts_out_ptr: *mut Vertex,
    ) {
        let tri_out_base = unsafe { triangles_from(graph, base_tri_idx) };
        unsafe {
            transform_vertices(
                graph.add(GRAPH_MATRIX_OFF),
                verts_in,
                verts_out_ptr,
                vert_count,
            );
        }

        let limit = (index_count as u32) as usize;
        let mut rbx = 3usize;
        let mut emitted = 0i32;
        loop {
            let v0 = unsafe {
                let idx = indices.add(rbx - 3).read() as usize;
                _mm_load_ps(verts_out_ptr.add(idx).cast())
            };
            let v1 = unsafe {
                let idx = indices.add(rbx - 2).read() as usize;
                _mm_load_ps(verts_out_ptr.add(idx).cast())
            };
            let v2 = unsafe {
                let idx = indices.add(rbx - 1).read() as usize;
                _mm_load_ps(verts_out_ptr.add(idx).cast())
            };
            let tiles_hit =
                bin_triangle!(graph, v0, v1, v2, tri_out_base, emitted, base_tri_idx);
            emitted = emitted.wrapping_add(i32::from(tiles_hit != 0));
            if rbx >= limit {
                break;
            }
            rbx += 3;
            if emitted.wrapping_add(base_tri_idx) >= MAX_BATCH_TRIS {
                break;
            }
        }

        unsafe { add_triangles(graph, emitted) };
    }

    #[target_feature(enable = "avx2,fma")]
    #[inline(never)]
    unsafe extern "win64" fn bin_mesh_on_stack(
        graph: *mut u8,
        verts_in: *const [f32; 4],
        indices: *const u8,
        index_count: i32,
        vert_count: i32,
        base_tri_idx: i32,
    ) {
        let mut verts = std::mem::MaybeUninit::<[Vertex; STACK_VERTS]>::uninit();
        unsafe {
            bin_mesh(
                graph,
                verts_in,
                indices,
                index_count,
                vert_count,
                base_tri_idx,
                verts.as_mut_ptr().cast(),
            );
        }
    }

    #[target_feature(enable = "avx2,fma")]
    #[cold]
    #[inline(never)]
    unsafe extern "win64" fn bin_mesh_on_heap(
        graph: *mut u8,
        verts_in: *const [f32; 4],
        indices: *const u8,
        index_count: i32,
        vert_count: i32,
        base_tri_idx: i32,
    ) {
        let mut verts = vec![Vertex::default(); vert_count as usize];
        unsafe {
            bin_mesh(
                graph,
                verts_in,
                indices,
                index_count,
                vert_count,
                base_tri_idx,
                verts.as_mut_ptr(),
            );
        }
    }

    /// Draws the large triangles of one tile into its depth (+0x5283bf0): which of the 4x4 parts of the tile a triangle
    /// touches, then two 4x4 blocks of samples at a time.
    #[target_feature(enable = "avx2,fma")]
    unsafe fn draw_large(
        tri_indices: *const u16,
        tri_count: i32,
        tri_data: *const u8,
        depth_tile: *mut f32,
        tile_origin: *const [f32; 4],
    ) {
        if tri_count <= 0 {
            return;
        }
        let orig = unsafe { _mm_loadu_ps(tile_origin.cast()) };
        let tile_x = _mm_shuffle_ps::<0x00>(orig, orig);
        let tile_y = _mm_shuffle_ps::<0x55>(orig, orig);

        let sub_x_base = _mm_add_ps(tile_x, _mm_set_ps(0.5, 0.0, 0.5, 0.0));
        let sub_y_neg = _mm_sub_ps(_mm_set_ps(-0.5, -0.5, -0.0, -0.0), tile_y);

        let sub_x_lo = _mm_add_ps(tile_x, _mm_set_ps(24.0, 16.0, 8.0, 0.0));
        let sub_x_hi = _mm_add_ps(tile_x, _mm_set_ps(32.0, 24.0, 16.0, 8.0));
        let sub_y_lo = _mm_add_ps(tile_y, _mm_set_ps(18.0, 12.0, 6.0, 0.0));
        let sub_y_hi = _mm_add_ps(tile_y, _mm_set_ps(24.0, 18.0, 12.0, 6.0));

        let sign = _mm_set1_ps(-0.0);
        let eight = _mm_set1_ps(8.0);
        let six = _mm_set1_ps(6.0);
        let col_offs256 = _mm256_set_ps(24.0, 16.0, 8.0, 0.0, 24.0, 16.0, 8.0, 0.0);
        let r01_mul = _mm256_set_ps(-1.0, -1.0, -1.0, -1.0, -0.0, -0.0, -0.0, -0.0);
        let r23_mul = _mm256_set_ps(-3.0, -3.0, -3.0, -3.0, -2.0, -2.0, -2.0, -2.0);
        let q01_mul = _mm256_set_ps(1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0);
        let q23_mul = _mm256_set_ps(3.0, 3.0, 3.0, 3.0, 2.0, 2.0, 2.0, 2.0);
        let q45_mul = _mm256_set_ps(5.0, 5.0, 5.0, 5.0, 4.0, 4.0, 4.0, 4.0);
        let q67_mul = _mm256_set_ps(7.0, 7.0, 7.0, 7.0, 6.0, 6.0, 6.0, 6.0);

        for i in 0..(tri_count as usize) {
            let tri_idx = unsafe { tri_indices.add(i).read() as usize };
            let tp = unsafe { tri_data.add(tri_idx << 6) };

            let c = unsafe { _mm_loadu_ps(tp.cast()) };
            let a = unsafe { _mm_loadu_ps(tp.add(0x10).cast()) };
            let b = unsafe { _mm_loadu_ps(tp.add(0x20).cast()) };
            let bbox = unsafe { _mm_loadu_ps(tp.add(0x30).cast()) };

            let min_x = _mm_shuffle_ps::<0x00>(bbox, bbox);
            let max_x = _mm_shuffle_ps::<0x55>(bbox, bbox);
            let min_y = _mm_shuffle_ps::<0xaa>(bbox, bbox);
            let max_y = _mm_shuffle_ps::<0xff>(bbox, bbox);

            let col_ok4 = (_mm_movemask_ps(_mm_and_ps(
                _mm_cmp_ps::<_CMP_LT_OS>(min_x, sub_x_hi),
                _mm_cmp_ps::<_CMP_LT_OS>(sub_x_lo, max_x),
            )) & 0x0f) as u16;
            let row_ok4 = _mm_movemask_ps(_mm_and_ps(
                _mm_cmp_ps::<_CMP_LT_OS>(min_y, sub_y_hi),
                _mm_cmp_ps::<_CMP_LT_OS>(sub_y_lo, max_y),
            )) & 0x0f;
            // Spread the row bits into nibble positions and intersect the
            // resulting 4x4 mask with the repeated column mask.
            let rows = (row_ok4 | (row_ok4 << 6)) & 0x0303;
            let rows = ((rows | (rows << 3)) & 0x1111) as u16;
            let bbox_mask16 = col_ok4.wrapping_mul(0x1111) & (rows * 15);
            if bbox_mask16 == 0 {
                continue;
            }

            let neg_b = _mm_xor_ps(sign, b);
            let neg_a = _mm_xor_ps(sign, a);
            let corner_x = _mm_and_ps(_mm_cmp_ps::<_CMP_LT_OS>(b, neg_b), eight);
            let corner_y = _mm_and_ps(_mm_cmp_ps::<_CMP_NLT_US>(a, neg_a), six);

            let mut corner_e = _mm_mul_ps(b, tile_x);
            corner_e = _mm_fnmadd_ps(a, tile_y, corner_e);
            corner_e = _mm_fnmadd_ps(a, corner_y, corner_e);
            corner_e = _mm_fmadd_ps(b, corner_x, corner_e);

            let step6a = _mm_mul_ps(six, a);
            let step6a256 = _mm256_set_m128(step6a, step6a);
            let ce256 = _mm256_set_m128(corner_e, corner_e);
            let rows01 = _mm256_fmadd_ps(step6a256, r01_mul, ce256);
            let rows23 = _mm256_fmadd_ps(step6a256, r23_mul, ce256);

            let rhs0 = _mm256_fmadd_ps(
                col_offs256,
                _mm256_broadcastss_ps(neg_b),
                _mm256_broadcastss_ps(c),
            );
            let rhs1 = _mm256_fmadd_ps(
                col_offs256,
                _mm256_broadcastss_ps(_mm_shuffle_ps::<0x55>(neg_b, neg_b)),
                _mm256_broadcastss_ps(_mm_shuffle_ps::<0x55>(c, c)),
            );
            let rhs2 = _mm256_fmadd_ps(
                col_offs256,
                _mm256_broadcastss_ps(_mm_shuffle_ps::<0xaa>(neg_b, neg_b)),
                _mm256_broadcastss_ps(_mm_shuffle_ps::<0xaa>(c, c)),
            );

            let hit01 = _mm256_movemask_ps(_mm256_and_ps(
                _mm256_and_ps(
                    _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_shuffle_ps::<0x00>(rows01, rows01), rhs0),
                    _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_shuffle_ps::<0x55>(rows01, rows01), rhs1),
                ),
                _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_shuffle_ps::<0xaa>(rows01, rows01), rhs2),
            )) as u16;
            let hit23 = _mm256_movemask_ps(_mm256_and_ps(
                _mm256_and_ps(
                    _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_shuffle_ps::<0x00>(rows23, rows23), rhs0),
                    _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_shuffle_ps::<0x55>(rows23, rows23), rhs1),
                ),
                _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_shuffle_ps::<0xaa>(rows23, rows23), rhs2),
            )) as u16;

            let mut active_mask = (hit01 | (hit23 << 8)) & bbox_mask16;
            if active_mask == 0 {
                continue;
            }

            // Compute row-0 subpixel quad offsets and per-row increments once per triangle.
            let r0_e0 = _mm_fmadd_ps(
                sub_y_neg,
                _mm_shuffle_ps::<0x00>(a, a),
                _mm_mul_ps(sub_x_base, _mm_shuffle_ps::<0x00>(b, b)),
            );
            let r0_e1 = _mm_fmadd_ps(
                sub_y_neg,
                _mm_shuffle_ps::<0x55>(a, a),
                _mm_mul_ps(sub_x_base, _mm_shuffle_ps::<0x55>(b, b)),
            );
            let r0_e2 = _mm_fmadd_ps(
                sub_y_neg,
                _mm_shuffle_ps::<0xaa>(a, a),
                _mm_mul_ps(sub_x_base, _mm_shuffle_ps::<0xaa>(b, b)),
            );
            let r0_zz = _mm_fmadd_ps(
                sub_y_neg,
                _mm_shuffle_ps::<0xff>(a, a),
                _mm_mul_ps(sub_x_base, _mm_shuffle_ps::<0xff>(b, b)),
            );

            let da0 = _mm_shuffle_ps::<0x00>(neg_a, neg_a);
            let da1 = _mm_shuffle_ps::<0x55>(neg_a, neg_a);
            let da2 = _mm_shuffle_ps::<0xaa>(neg_a, neg_a);
            let da3 = _mm_shuffle_ps::<0xff>(neg_a, neg_a);

            // These offsets are shared by every pair of quads in every
            // active subtile. Keep the original successive rounding per row.
            let zero = _mm256_setzero_ps();
            let mut offsets = [(zero, zero, zero, zero); 6];
            let mut e0 = r0_e0;
            let mut e1 = r0_e1;
            let mut e2 = r0_e2;
            let mut zz = r0_zz;
            for (row, offset) in offsets.iter_mut().enumerate() {
                *offset = (
                    _mm256_set_m128(e0, e0),
                    _mm256_set_m128(e1, e1),
                    _mm256_set_m128(e2, e2),
                    _mm256_set_m128(zz, zz),
                );
                if row < 5 {
                    e0 = _mm_add_ps(e0, da0);
                    e1 = _mm_add_ps(e1, da1);
                    e2 = _mm_add_ps(e2, da2);
                    zz = _mm_add_ps(zz, da3);
                }
            }
            let neg_b256 = _mm256_set_m128(neg_b, neg_b);

            while active_mask != 0 {
                let sub = active_mask.trailing_zeros() as usize;
                active_mask &= active_mask - 1;
                let sx = sub & 3;
                let sy = sub >> 2;

                let sub_ox = _mm_set1_ps((sx * 8) as f32);
                let sub_oy = _mm_set1_ps((sy * 6) as f32);
                let sub_base_128 = _mm_fnmadd_ps(sub_ox, b, _mm_fmadd_ps(a, sub_oy, c));
                let sub_base = _mm256_set_m128(sub_base_128, sub_base_128);

                let sub_ptr = unsafe { depth_tile.add(sy * 768 + sx * 32) };
                // Finish a pair of quads before creating the next pair's
                // edge vectors so their live ranges do not overlap.
                for (chunk, mult) in [q01_mul, q23_mul, q45_mul, q67_mul].into_iter().enumerate() {
                    let q = _mm256_fmadd_ps(neg_b256, mult, sub_base);
                    let e0 = _mm256_shuffle_ps::<0>(q, q);
                    let e1 = _mm256_shuffle_ps::<0x55>(q, q);
                    let e2 = _mm256_shuffle_ps::<0xaa>(q, q);
                    let zz = _mm256_shuffle_ps::<0xff>(q, q);
                    for (row, &(t0, t1, t2, tz)) in offsets.iter().enumerate() {
                        let m = _mm256_and_ps(
                            _mm256_and_ps(
                                _mm256_cmp_ps::<_CMP_LT_OS>(t0, e0),
                                _mm256_cmp_ps::<_CMP_LT_OS>(t1, e1),
                            ),
                            _mm256_cmp_ps::<_CMP_LT_OS>(t2, e2),
                        );
                        if _mm256_testz_ps(m, m) == 0 {
                            let d = _mm256_and_ps(m, _mm256_sub_ps(zz, tz));
                            let p = unsafe { sub_ptr.add(row * 128 + chunk * 8) };
                            let old = unsafe { _mm256_loadu_ps(p) };
                            unsafe { _mm256_storeu_ps(p, _mm256_max_ps(old, d)) };
                        }
                    }
                }
            }
        }
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe extern "win64" fn mesh_entry(
        graph: *mut u8,
        verts_in: *const [f32; 4],
        indices: *const u8,
        index_count: i32,
        vert_count: i32,
        clip_flag: u8,
    ) {
        unsafe {
            dispatch_mesh(
                graph,
                verts_in,
                indices,
                index_count,
                vert_count,
                clip_flag,
                bin_mesh_on_stack,
                bin_mesh_on_heap,
            );
        }
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe extern "win64" fn triangle_entry(
        graph: *mut u8,
        v0_ptr: *const [f32; 4],
        v1_ptr: *const [f32; 4],
        v2_ptr: *const [f32; 4],
        tri_out_base: *mut u8,
        local_tri_idx: i32,
        base_tri_idx: i32,
    ) -> u64 {
        let (v0, v1, v2) = unsafe {
            (
                _mm_loadu_ps(v0_ptr.cast()),
                _mm_loadu_ps(v1_ptr.cast()),
                _mm_loadu_ps(v2_ptr.cast()),
            )
        };
        let tiles_hit =
            bin_triangle!(graph, v0, v1, v2, tri_out_base, local_tri_idx, base_tri_idx);
        u64::from(tiles_hit != 0)
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe extern "win64" fn large_entry(
        tri_indices: *const u16,
        tri_count: i32,
        tri_data: *const u8,
        depth_tile: *mut f32,
        tile_origin: *const [f32; 4],
    ) {
        unsafe {
            draw_large(tri_indices, tri_count, tri_data, depth_tile, tile_origin);
        }
    }
}

#[cfg(test)]
mod tests;
