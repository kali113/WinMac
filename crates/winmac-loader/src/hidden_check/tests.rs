//! The three functions against the same sums written out one number at a time.

use super::*;
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree};

const TILES: usize = 12;
const GRAPH_Z_SCALE_OFF: usize = 0xcc;
const GRAPH_BYTES: usize = GRAPH_TRI_BUFFER_OFF + MAX_BATCH_TRIS as usize * 64 + 0x40;
/// The depth of one tile: 24 rows of 32 pixels, four samples each.
const DEPTHS: usize = 3072;
/// Where a tile's small triangles begin; the list fills downwards.
const SMALL_END: i32 = 0x6ff;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 >> 16
    }

    fn within(&mut self, low: f32, high: f32) -> f32 {
        low + (self.next() as u32 as f32 / u32::MAX as f32) * (high - low)
    }
}

/// The title's object, aligned as it is there.
#[derive(Clone, PartialEq)]
struct Graph(Vec<u32>);

impl Graph {
    fn new(flags: u32, limit: f32) -> Self {
        let mut graph = Self(vec![0; GRAPH_BYTES / 4]);
        for tile in 0..TILES {
            graph.set(GRAPH_COUNTS_SMALL_OFF + tile * 4, SMALL_END as u32);
        }
        graph.set(GRAPH_Z_THRESH_OFF, limit.to_bits());
        graph.set(GRAPH_FLAGS_OFF, flags);
        graph
    }

    fn set(&mut self, at: usize, value: u32) {
        self.0[at / 4] = value;
    }

    fn int(&self, at: usize) -> i32 {
        self.0[at / 4] as i32
    }

    fn float(&self, at: usize) -> f32 {
        f32::from_bits(self.0[at / 4])
    }

    fn at(&mut self) -> *mut u8 {
        self.0.as_mut_ptr().cast()
    }

    /// What the title reads of the object: counts, triangles, and per tile the numbers its counts span.
    fn read(&self) -> (Vec<i32>, Vec<u32>, Vec<Vec<u16>>) {
        let number = |tile: usize, i: usize| {
            let at = GRAPH_TILE_LISTS_OFF + tile * GRAPH_TILE_STRIDE + i * 2;
            (self.0[at / 4] >> (at % 4 * 8)) as u16
        };
        let lists = (0..TILES).map(|tile| {
            let large = self.int(GRAPH_COUNTS_LARGE_OFF + tile * 4) as usize;
            let small = (self.int(GRAPH_COUNTS_SMALL_OFF + tile * 4) + 1) as usize;
            (0..large).chain(small..=SMALL_END as usize).map(|i| number(tile, i)).collect()
        });
        let counts = (0..24).map(|i| self.0[i] as i32).chain([self.int(GRAPH_TRI_COUNT_OFF)]).collect();
        (counts, self.0[GRAPH_TRI_BUFFER_OFF / 4..].to_vec(), lists.collect())
    }
}

/// `a * b + c` rounded once, by the processor: the C library's own can round twice.
trait Fused {
    fn fused(self, by: f32, plus: f32) -> f32;
}

impl Fused for f32 {
    fn fused(self, by: f32, plus: f32) -> f32 {
        #[target_feature(enable = "fma")]
        fn fused(a: f32, b: f32, c: f32) -> f32 {
            _mm_cvtss_f32(_mm_fmadd_ss(_mm_set_ss(a), _mm_set_ss(b), _mm_set_ss(c)))
        }
        // SAFETY: every test asks for FMA first.
        unsafe { fused(self, by, plus) }
    }
}

/// The processor's estimate of 1/x and two Newton steps.
fn inverse(x: f32) -> f32 {
    // SAFETY: SSE, which x86-64 always has.
    let r0 = unsafe { _mm_cvtss_f32(_mm_rcp_ss(_mm_set_ss(x))) };
    let r1 = (-r0.fused(x, -1.0)).fused(r0, r0);
    (-x.fused(r1, -1.0)).fused(r1, r1)
}

fn plain_corner(graph: &Graph, v: [f32; 4]) -> [f32; 4] {
    let m = |row: usize, i: usize| graph.float(GRAPH_MATRIX_OFF + (row * 4 + i) * 4);
    let p: [f32; 4] =
        std::array::from_fn(|i| v[2].fused(m(2, i), v[1].fused(m(1, i), v[0].fused(m(0, i), m(3, i)))));
    let over_w = inverse(p[3]);
    [over_w * p[0], over_w * p[1], p[2] * graph.float(GRAPH_Z_SCALE_OFF), over_w * p[3]]
}

struct Triangle {
    c: [f32; 4],
    a: [f32; 4],
    b: [f32; 4],
    /// Smallest x, largest x, smallest y, largest y.
    bounds: [f32; 4],
    small: bool,
    tiles: Vec<usize>,
}

/// The title's sums for one triangle; `None`: it isn't entered.
fn plain_triangle(flags: u32, limit: f32, v: [[f32; 4]; 3]) -> Option<Triangle> {
    let next = |i: usize| (i + 1) % 3;
    let dx: [f32; 3] = std::array::from_fn(|i| v[i][0] - v[next(i)][0]);
    let dy: [f32; 3] = std::array::from_fn(|i| v[i][1] - v[next(i)][1]);
    let area = dx[0].fused(dy[2], -(dy[0] * dx[2]));
    if area <= 0.0 {
        return None;
    }
    let low: [f32; 2] = std::array::from_fn(|i| v[0][i].min(v[1][i]).min(v[2][i]).floor());
    let high: [f32; 2] = std::array::from_fn(|i| v[0][i].max(v[1][i]).max(v[2][i]));
    let size = (high[0] - low[0]).max(high[1] - low[1]);
    let tiny = size <= 2.0;
    if tiny && flags & 1 != 0 && v.iter().all(|v| v[2] > limit) {
        return None;
    }
    let pixel = |v: [f32; 4]| [(0.5 + v[0]).trunc(), (0.5 + v[1]).trunc()];
    if tiny && flags & 2 != 0 && pixel(v[0]) == pixel(v[1]) && pixel(v[2]) == pixel(v[1]) {
        return None;
    }
    let near: [f32; 3] = std::array::from_fn(|i| inverse(v[i][2]));
    let dz: [f32; 3] = std::array::from_fn(|i| near[i] - near[next(i)]);
    let over_area = inverse(area);
    let slope_x = over_area * dy[0].fused(dz[2], -(dy[2] * dz[0]));
    let slope_y = over_area * dx[2].fused(dz[0], -(dz[2] * dx[0]));
    let start = slope_y.fused(v[0][1], slope_x.fused(v[0][0], near[0]));
    let edge = |i: usize| (-v[i][1]).fused(dx[i], dy[i] * v[i][0]);
    let c = [edge(0), edge(1), edge(2), start];
    let a = [dx[0], dx[1], dx[2], -slope_y];
    let b = [dy[0], dy[1], dy[2], slope_x];
    let bounds = [low[0], high[0], low[1], high[1]];
    if tiny && flags & 4 != 0 && !plain_covers(c, a, b, bounds) {
        return None;
    }
    let touches = |tile: usize| {
        let (x, y) = ((tile % 4 * 32) as f32, (tile / 4 * 24) as f32);
        let inside = |e: usize| {
            let corner_x = if b[e] < 0.0 { 32.0 } else { 0.0 };
            let corner_y = if a[e] >= 0.0 { 24.0 } else { 0.0 };
            let first = b[e].fused(corner_x, -(a[e] * corner_y));
            let row = (0..tile / 4).fold(first, |at, _| at - a[e] * 24.0);
            row < (-x).fused(b[e], c[e])
        };
        x < high[0] && low[0] < x + 32.0 && low[1] < y + 24.0 && y < high[1] && (0..3).all(inside)
    };
    let tiles: Vec<usize> = (0..TILES).filter(|&tile| touches(tile)).collect();
    (!tiles.is_empty()).then_some(Triangle { c, a, b, bounds, small: size <= 4.0, tiles })
}

/// Whether one of the samples of the two by two pixels from the bounds' corner lies inside all three edges.
fn plain_covers(c: [f32; 4], a: [f32; 4], b: [f32; 4], bounds: [f32; 4]) -> bool {
    // Meant as the width and the height, but the title takes smallest y - smallest x and largest y - largest x. A
    // triangle that only this lets through draws no sample, so it costs a little and shows nowhere; kept as it is.
    if bounds[2] - bounds[0] > 2.0 || bounds[3] - bounds[1] > 2.0 {
        return true;
    }
    let inside = |row: usize, column: usize, sample: usize| {
        (0..3).all(|e| {
            let (sub_x, sub_y) = ((sample % 2) as f32 * 0.5, (sample / 2) as f32 * 0.5);
            let first = (-sub_x).fused(b[e], a[e] * sub_y);
            let base = (-b[e]).fused(bounds[0], bounds[2].fused(a[e], c[e]));
            let right = (-b[e]).fused(column as f32, base);
            let left = match row {
                0 => -first,
                _ => (1..row).fold(-a[e] - first, |at, _| at + -a[e]),
            };
            left < right
        })
    };
    (0..4).any(|row| (0..2).any(|column| (0..4).any(|sample| inside(row, column, sample))))
}

fn enter(graph: &mut Graph, number: i32, triangle: &Triangle) {
    let at = GRAPH_TRI_BUFFER_OFF + number as usize * 64;
    let words = [triangle.c, triangle.a, triangle.b, triangle.bounds];
    for (i, word) in words.iter().flatten().enumerate() {
        graph.set(at + i * 4, word.to_bits());
    }
    let (counts, step) = if triangle.small { (GRAPH_COUNTS_SMALL_OFF, -1) } else { (GRAPH_COUNTS_LARGE_OFF, 1) };
    for &tile in &triangle.tiles {
        let place = graph.int(counts + tile * 4);
        graph.set(counts + tile * 4, (place + step) as u32);
        let at = GRAPH_TILE_LISTS_OFF + tile * GRAPH_TILE_STRIDE + place as usize * 2;
        // SAFETY: inside the object: a list has 0x700 places.
        unsafe { graph.at().add(at).cast::<u16>().write(number as u16) };
    }
}

fn plain_mesh(graph: &mut Graph, verts: &[[f32; 4]], indices: &[u8]) {
    let first = graph.int(GRAPH_TRI_COUNT_OFF);
    if first > LAST_OPEN_TRI {
        return;
    }
    let corners: Vec<[f32; 4]> = verts.iter().map(|&v| plain_corner(graph, v)).collect();
    let mut number = first;
    for three in indices.as_chunks::<3>().0 {
        let corners = [0, 1, 2].map(|i| corners[usize::from(three[i])]);
        let (flags, limit) = (graph.int(GRAPH_FLAGS_OFF) as u32, graph.float(GRAPH_Z_THRESH_OFF));
        if let Some(triangle) = plain_triangle(flags, limit, corners) {
            enter(graph, number, &triangle);
            number += 1;
        }
        if number >= MAX_BATCH_TRIS {
            break;
        }
    }
    graph.set(GRAPH_TRI_COUNT_OFF, number as u32);
}

/// Every sample of the tile on its own.
fn plain_large(t: [[f32; 4]; 4], depth: &mut [f32], [tile_x, tile_y]: [f32; 2]) {
    let [c, a, b, bounds] = t;
    for part in 0..16 {
        let (x, y) = ((part % 4 * 8) as f32, (part / 4 * 6) as f32);
        let touches = |e: usize| {
            let corner_x = if b[e] < -b[e] { 8.0 } else { 0.0 };
            let corner_y = if a[e] >= -a[e] { 6.0 } else { 0.0 };
            let at = (-a[e]).fused(corner_y, (-a[e]).fused(tile_y, b[e] * tile_x));
            let at = (6.0 * a[e]).fused(-((part / 4) as f32), b[e].fused(corner_x, at));
            at < x.fused(-b[e], c[e])
        };
        let near = bounds[0] < tile_x + x + 8.0
            && tile_x + x < bounds[1]
            && bounds[2] < tile_y + y + 6.0
            && tile_y + y < bounds[3];
        if !near || !(0..3).all(touches) {
            continue;
        }
        for i in 0..6 * 8 * 4 {
            let (row, column, sample) = (i / 32, i / 4 % 8, i % 4);
            let left = |e: usize| {
                let sample_x = tile_x + (sample % 2) as f32 * 0.5;
                let sample_y = [-0.0, -0.5][sample / 2] - tile_y;
                (0..row).fold(sample_y.fused(a[e], sample_x * b[e]), |at, _| at + -a[e])
            };
            let right = |e: usize| (-b[e]).fused(column as f32, (-x).fused(b[e], a[e].fused(y, c[e])));
            if (0..3).all(|e| left(e) < right(e)) {
                let at = part / 4 * 768 + part % 4 * 32 + row * 128 + column * 4 + sample;
                depth[at] = depth[at].max(right(3) - left(3));
            }
        }
    }
}

fn can_run() -> bool {
    std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")
}

fn random_mesh(rng: &mut Rng, corners: usize, flags: u32, spread: f32) -> (Graph, Vec<[f32; 4]>, Vec<u8>) {
    let mut graph = Graph::new(flags, 6.0);
    let matrix = [26.0, 0.5, 0.0, 0.0, -0.3, 18.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.1, 64.0, 36.0, 2.0, 1.0f32];
    for (i, value) in matrix.iter().enumerate() {
        graph.set(GRAPH_MATRIX_OFF + i * 4, value.to_bits());
    }
    graph.set(GRAPH_Z_SCALE_OFF, 1.25f32.to_bits());
    let near = [rng.within(-2.0, 2.0), rng.within(-1.8, 1.8)];
    let verts = (0..corners)
        .map(|_| {
            let mut off = || rng.within(-spread, spread);
            [near[0] + off(), near[1] + off(), 4.0 + off().clamp(-3.5, 3.5), 1.0]
        })
        .collect();
    let indices = (0..288).map(|_| (rng.next() as usize % corners.min(256)) as u8).collect();
    (graph, verts, indices)
}

fn run_mesh(graph: &mut Graph, verts: &[[f32; 4]], indices: &[u8], clip: u8) {
    // SAFETY: the object has the title's layout, and the counts are the slices' own.
    unsafe {
        mesh_entry(graph.at(), verts.as_ptr(), indices.as_ptr(), indices.len() as i32, verts.len() as i32, clip);
    }
}

#[test]
fn a_mesh_leaves_what_the_plain_sums_leave() {
    if !can_run() {
        return;
    }
    let mut rng = Rng(0x57AC_4EA9_2026_1226);
    let (mut entered, mut small, mut large) = (0, 0, 0);
    for round in 0..600 {
        let corners = [1, 3, 5, 24, 255, 256, 257, 400][round % 8];
        let spread = [2.5, 0.6, 0.12, 0.03][round / 8 % 4];
        let (mut ours, verts, indices) = random_mesh(&mut rng, corners, round as u32 / 32 % 8, spread);
        let mut plain = ours.clone();
        run_mesh(&mut ours, &verts, &indices, 0);
        plain_mesh(&mut plain, &verts, &indices);
        assert!(ours.read() == plain.read(), "round {round}");
        entered += ours.int(GRAPH_TRI_COUNT_OFF);
        large += (0..TILES).map(|t| ours.int(GRAPH_COUNTS_LARGE_OFF + t * 4)).sum::<i32>();
        small += (0..TILES).map(|t| SMALL_END - ours.int(GRAPH_COUNTS_SMALL_OFF + t * 4)).sum::<i32>();
    }
    assert!(entered > 5_000 && small > 1_000 && large > 5_000, "{entered} {small} {large}");
}

#[test]
fn a_triangle_alone_is_entered_like_one_of_a_mesh() {
    if !can_run() {
        return;
    }
    let mut rng = Rng(0x0BAD_5EED_2026_1226);
    let mut answers = [0; 2];
    for round in 0..20_000 {
        let spread = [40.0, 4.0, 1.5, 0.7][round % 4];
        let near = [rng.within(-10.0, 138.0), rng.within(-10.0, 82.0)];
        let v: [[f32; 4]; 3] = std::array::from_fn(|_| {
            let mut off = || rng.within(-spread, spread);
            [near[0] + off(), near[1] + off(), 5.0 + off().clamp(-4.0, 4.0), 1.0]
        });
        let flags = rng.next() as u32 % 8;
        let mut ours = Graph::new(flags, 5.5);
        let mut plain = ours.clone();
        // SAFETY: as in `run_mesh`; the title hands over where the triangles from number 7 on lie.
        let answer = unsafe {
            let from = ours.at().add(GRAPH_TRI_BUFFER_OFF + 7 * 64);
            triangle_entry(ours.at(), &v[0], &v[1], &v[2], from, 3, 7)
        };
        let expected = plain_triangle(flags, 5.5, v);
        assert_eq!(answer, u64::from(expected.is_some()), "round {round}");
        if let Some(triangle) = expected {
            enter(&mut plain, 10, &triangle);
        }
        assert!(ours.read() == plain.read(), "round {round}");
        answers[answer as usize] += 1;
    }
    assert!(answers.iter().all(|&n| n > 4_000), "{answers:?}");
}

#[test]
fn a_tile_of_large_triangles_has_the_plain_depth() {
    if !can_run() {
        return;
    }
    let mut rng = Rng(0xDE97_4000_2026_1226);
    let mut covered = 0;
    for round in 0..60 {
        let (mut graph, verts, indices) = random_mesh(&mut rng, 60, 0, [2.5, 0.6][round % 2]);
        run_mesh(&mut graph, &verts, &indices, 0);
        let (_, triangles, lists) = graph.read();
        for (tile, list) in lists.iter().enumerate() {
            let count = graph.int(GRAPH_COUNTS_LARGE_OFF + tile * 4);
            let list = &list[..count as usize];
            let origin = [(tile % 4 * 32) as f32, (tile / 4 * 24) as f32, 0.0, 0.0];
            let mut ours = vec![0.0f32; DEPTHS];
            let mut plain = ours.clone();
            // SAFETY: the list, the triangles it names, and a tile's depth.
            unsafe { large_entry(list.as_ptr(), count, triangles.as_ptr().cast(), ours.as_mut_ptr(), &origin) };
            for &number in list {
                let word = |row: usize, i: usize| f32::from_bits(triangles[usize::from(number) * 16 + row * 4 + i]);
                let triangle = std::array::from_fn(|row| std::array::from_fn(|i| word(row, i)));
                plain_large(triangle, &mut plain, [origin[0], origin[1]]);
            }
            let bits = |depth: &[f32]| depth.iter().map(|d| d.to_bits()).collect::<Vec<_>>();
            assert!(bits(&ours) == bits(&plain), "round {round}, tile {tile}");
            covered += ours.iter().filter(|&&d| d > 0.0).count();
        }
    }
    assert!(covered > 100_000, "{covered}");
}

#[test]
fn a_full_object_and_a_mesh_without_triangles_change_nothing() {
    if !can_run() {
        return;
    }
    let mut rng = Rng(0xEA41_E817_2026_1226);
    let (mut graph, verts, indices) = random_mesh(&mut rng, 300, 7, 2.5);
    graph.set(GRAPH_TRI_COUNT_OFF, LAST_OPEN_TRI as u32 + 1);
    let before = graph.clone();
    run_mesh(&mut graph, &verts, &indices, 0);
    assert!(graph == before);
    graph.set(GRAPH_TRI_COUNT_OFF, 0);
    let before = graph.clone();
    run_mesh(&mut graph, &verts, &[], 0);
    assert!(graph == before);
    // Nearly full: it stops at the object's last triangle, as the title does.
    graph.set(GRAPH_TRI_COUNT_OFF, LAST_OPEN_TRI as u32);
    run_mesh(&mut graph, &verts, &indices, 0);
    assert_eq!(graph.int(GRAPH_TRI_COUNT_OFF), MAX_BATCH_TRIS);
}

#[test]
fn only_an_image_with_all_three_functions_is_changed_and_clipped_meshes_stay_the_titles() {
    if !can_run() {
        return;
    }
    unsafe extern "win64" fn clipped(
        graph: *mut u8,
        _verts: *const [f32; 4],
        _indices: *const u8,
        index_count: i32,
        vert_count: i32,
        triangles: *mut u8,
        first: i32,
    ) -> i32 {
        assert_eq!((index_count, vert_count, first), (288, 24, 5));
        assert_eq!(triangles as usize, graph as usize + GRAPH_TRI_BUFFER_OFF + 5 * 64);
        9
    }
    let size = LARGE_AT + 0x1000;
    // SAFETY: memory of our own, laid out as the title's image is at the places used, and only those run.
    unsafe {
        let base = VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE).cast::<u8>();
        assert!(!base.is_null());
        let write = |at: usize, bytes: &[u8]| std::ptr::copy_nonoverlapping(bytes.as_ptr(), base.add(at), bytes.len());
        write(MESH_AT, &MESH_ENTRY);
        write(TRIANGLE_AT, &TRIANGLE_ENTRY);
        assert!(place(base as usize, size).is_err());
        assert_eq!(std::slice::from_raw_parts(base.add(MESH_AT), MESH_ENTRY.len()), MESH_ENTRY);
        write(LARGE_AT, &LARGE_ENTRY);
        assert!(place(base as usize, LARGE_AT).is_err());
        write(CLIPPED_MESH_AT, &[0xff, 0x25, 0, 0, 0, 0]);
        write(CLIPPED_MESH_AT + 6, &(clipped as *const () as usize).to_le_bytes());
        place(base as usize, size).unwrap();

        let mut rng = Rng(0xC11B_2026_1226);
        let (mut graph, verts, indices) = random_mesh(&mut rng, 24, 0, 2.5);
        let mut plain = graph.clone();
        type Mesh = unsafe extern "win64" fn(*mut u8, *const [f32; 4], *const u8, i32, i32, u8);
        let mesh = std::mem::transmute::<usize, Mesh>(base as usize + MESH_AT);
        mesh(graph.at(), verts.as_ptr(), indices.as_ptr(), 288, 24, 0);
        plain_mesh(&mut plain, &verts, &indices);
        assert!(graph.read() == plain.read());
        graph.set(GRAPH_TRI_COUNT_OFF, 5);
        let before = graph.clone();
        mesh(graph.at(), verts.as_ptr(), indices.as_ptr(), 288, 24, 1);
        assert_eq!(graph.int(GRAPH_TRI_COUNT_OFF), 14);
        graph.set(GRAPH_TRI_COUNT_OFF, 5);
        assert!(graph == before);
        VirtualFree(base.cast(), 0, MEM_RELEASE);
    }
}

#[test]
fn the_switch_is_off_unless_it_says_1() {
    assert!([None, Some(""), Some("0"), Some("on"), Some("11")].iter().all(|v| !on(*v)));
    assert!(on(Some("1")) && on(Some(" 1 ")));
}
