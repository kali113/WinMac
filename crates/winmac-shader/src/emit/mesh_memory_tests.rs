//! `Options::mesh_memory`: a mesh program made a compute program puts into memory, lane for lane and bit for bit, the
//! vertices and triangles the mesh program hands the rasterizer, and does everything else it did in the same order;
//! and the vertex program reads each output where it was put. All run in the interpreter of the clean-up passes' checks
//! (`bitcode::opt::check`): every program made under the option in a test is compared this way.

use std::collections::BTreeMap;

use super::bitcode::opt::check::{SEEDS, field, run_given, ssa};
use super::bitcode::{Attr, Module, Term, V};
use super::container::{self, SigElement};
use super::mesh_memory::{self, MeshMemory, mesh_memory_vs};
use super::rect_corners_tests::{Made, element, k, v, vop1, vop2};
use super::shader::{MESH_INDICES, MESH_VERTICES, Mesh, Shader, mesh_memory_why};
use super::{Options, emit_with};
use crate::dxbc::{Container, FourCC};
use crate::native::{HwStage, MeshIo, NativeProgram, StageIo, Usage, VsOutput};
use crate::{io, ir, resource, structure};

/// The groups compared of each program.
const GROUPS: [u64; 2] = [0, 5];

/// Calls that write, in order: name and arguments.
type Calls = Vec<(String, Vec<u64>)>;

/// What one lane does: its mesh output calls, or its stores to the record (buffer, byte: dword), and the rest.
pub(super) struct Lane {
    outputs: Calls,
    record: BTreeMap<(u64, u64), u64>,
    rest: Calls,
}

fn lanes(threads: u32) -> [u64; 4] {
    let n = u64::from(threads);
    [0, 1 % n, n / 2, n - 1]
}

fn run(m: &Module, group: u64, lane: u64, threads: u32, seed: u64) -> Option<Lane> {
    let buffer = |h: u64| (h == u64::from(MESH_VERTICES) << 40 || h == u64::from(MESH_INDICES) << 40).then_some(h);
    let (trace, cut) = run_given(m, seed, &|name, args| match name.strip_prefix("dx.op.").unwrap_or(name) {
        "groupId.i32" => Some(if args[1] == 0 { group } else { 0 }),
        "threadIdInGroup.i32" => Some(if args[1] == 0 { lane } else { 0 }),
        "flattenedThreadIdInGroup.i32" => Some(lane),
        "threadId.i32" => Some(if args[1] == 0 { group * u64::from(threads) + lane } else { 0 }),
        "waveReadLaneFirst.i32" => Some(args[1]),
        // The record's buffers are known by their registers, which are the index of their handles too.
        "createHandleFromBinding" => buffer(args[2] << 40),
        "annotateHandle" => buffer(args[1]),
        // What memory and the other lanes hold does not hang on how many stores came before.
        name if name.contains("Load") || name.starts_with("readMemory") || name.starts_with("wave") => {
            Some(args.iter().fold(name.len() as u64, |h, a| (h ^ a).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29)))
        }
        _ => None,
    });
    if cut {
        return None;
    }
    let mut did = Lane { outputs: vec![], record: BTreeMap::new(), rest: vec![] };
    for (name, args) in trace {
        let short = name.strip_prefix("dx.op.").unwrap_or(&name);
        if short.starts_with("storeVertexOutput.") || matches!(short, "emitIndices" | "setMeshOutputCounts") {
            did.outputs.push((short.to_string(), args));
        } else if let Some(buffer) = args.get(1).and_then(|&h| buffer(h)) {
            assert_eq!((short, args[2] % 4, args[9]), ("rawBufferStore.i32", 0, 4), "a store of whole dwords");
            for n in (0..4).filter(|n| args[8] >> n & 1 == 1) {
                did.record.insert((buffer, args[2] + 4 * n), args[4 + n as usize]);
            }
        } else {
            assert_ne!(short, "error", "{args:?}");
            did.rest.push((name, args));
        }
    }
    Some(did)
}

/// What the program does before the change, for each seed, group and lane; empty where one runs too long.
pub(super) fn before(m: &Module, threads: u32) -> Vec<Lane> {
    let all = SEEDS.iter().flat_map(|&s| GROUPS.map(|g| (s, g))).flat_map(|(s, g)| lanes(threads).map(|l| (s, g, l)));
    all.map(|(s, g, l)| run(m, g, l, threads, s)).collect::<Option<_>>().unwrap_or_default()
}

thread_local! {
    /// Lanes compared on this thread.
    static COMPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Compares the compute program with what the mesh program did; an unchanged one with itself.
pub(super) fn after(m: &Module, threads: u32, mesh: Mesh, outputs: &[SigElement], was: &[Lane], changed: bool) {
    if was.is_empty() {
        return;
    }
    ssa(m).unwrap();
    let (places, bytes) = mesh_memory::places(outputs);
    let [vertices, indices] = [MESH_VERTICES, MESH_INDICES].map(|r| u64::from(r) << 40);
    let mut was = was.iter();
    for seed in SEEDS {
        for group in GROUPS {
            for lane in lanes(threads) {
                let was = was.next().expect("one for each");
                let now = run(m, group, lane, threads, seed).expect("as long as before");
                assert_eq!(now.rest, was.rest, "group {group}, lane {lane}, seed {seed:#x}");
                if !changed {
                    assert_eq!((&now.outputs, now.record.len()), (&was.outputs, 0));
                    continue;
                }
                assert!(now.outputs.is_empty(), "mesh calls are left");
                let first = group * u64::from(threads);
                let mut want = BTreeMap::new();
                let mut triangle = |lane: u64, corners: [u64; 3]| {
                    for (n, i) in (0..).zip(corners) {
                        let drawn = lane < u64::from(mesh.max_primitives) && i < u64::from(threads);
                        want.insert((indices, (first + lane) * 12 + 4 * n), first + if drawn { i } else { 0 });
                    }
                };
                // No lane leaves its slot as it was.
                triangle(lane, [0; 3]);
                for (name, args) in &was.outputs {
                    if name == "emitIndices" {
                        triangle(args[1], [args[2], args[3], args[4]]);
                    }
                }
                for (_, args) in was.outputs.iter().filter(|o| o.0.starts_with("storeVertexOutput.")) {
                    let start = places.iter().find(|p| p.0 as u64 == args[1]).expect("an output with a row").1;
                    let at = (first + args[5]) * u64::from(bytes) + u64::from(start) + 4 * args[3];
                    want.insert((vertices, at), args[4] & 0xFFFF_FFFF);
                }
                assert_eq!(now.record, want, "group {group}, lane {lane}, seed {seed:#x}");
                COMPARED.set(COMPARED.get() + 1);
            }
        }
    }
    if changed {
        reads_back(outputs);
    }
}

/// The vertex program for `outputs` gives each the dwords at its place in the vertex's record.
fn reads_back(outputs: &[SigElement]) {
    let kept: Vec<SigElement> = outputs.iter().filter(|e| e.row.is_some()).cloned().collect();
    let (places, bytes) = mesh_memory::places(&kept);
    let s = mesh_memory::reader(kept.clone());
    for seed in SEEDS {
        for n in [0u64, 1, 4095] {
            let loads = std::cell::RefCell::new(Vec::new());
            let (trace, _) = run_given(&s.m, seed, &|name, args| match name {
                "dx.op.loadInput.i32" => Some(n),
                "dx.op.rawBufferLoad.i32" => {
                    loads.borrow_mut().push((args[2], args[4]));
                    Some(args[2] | 1 << 50)
                }
                _ => None,
            });
            let mut written = 0;
            for (name, args) in trace.iter().filter(|t| t.0.starts_with("dx.op.storeOutput.")) {
                let (id, col) = (args[1] as usize, args[3] as u32);
                assert_eq!(name.ends_with(".f32"), kept[id].comp == 9);
                let at = n * u64::from(bytes) + u64::from(places.iter().find(|p| p.0 == id).unwrap().1);
                assert!(loads.borrow().iter().any(|&(place, mask)| place == at && mask >> col & 1 == 1));
                assert_eq!(args[4], field(seed, at | 1 << 50, col) & 0xFFFF_FFFF, "output {id}, column {col}");
                written += 1;
            }
            assert_eq!(written, kept.iter().map(|e| u32::from(e.cols)).sum::<u32>());
        }
    }
}

fn outputs() -> Vec<SigElement> {
    // Registers not in the elements' order, and one element without a register.
    let mut gone = element("GONE", 0, 9, 9, 4);
    gone.row = None;
    let mut last = element("LAST", 0, 9, 1, 1);
    last.col = 3;
    vec![element("TEXCOORD", 0, 9, 1, 3), element("SV_Position", 3, 9, 0, 4), gone, element("TILE", 0, 5, 2, 2), last]
}

/// A console mesh program whose lane n writes the corner of its number, three values of it and one more (`words` go
/// before that), and triangle (n, n + 1, n + 2), culled for odd n.
fn console(threads: u32, max_vertices: u32, max_primitives: u32, options: Options) -> (Vec<u8>, Vec<u8>) {
    const AND: u32 = 27;
    const OR: u32 = 28;
    const SHL: u32 = 26;
    const ADD: u32 = 37;
    const MUL: u32 = 8;
    const TO_FLOAT: u32 = 6;
    #[rustfmt::skip]
    let words = [
        0xD765_0001, 0x0001_00C1, // v1: mbcnt_lo(-1, 0)
        0xD766_0001, 0x0002_02C1, // v1: mbcnt_hi(-1, v1)
        vop1(TO_FLOAT, 2, v(1)),
        vop2(MUL, 3, 0xF0, 2), vop2(MUL, 4, 0xF6, 2), vop1(1, 5, 0xF0), vop1(1, 6, 0xF2),
        // The triangle: n | n + 1 << 10 | n + 2 << 20 | (n & 1) << 31.
        vop2(ADD, 7, k(1), 1), vop2(SHL, 7, k(10), 7), vop2(ADD, 8, k(2), 1), vop2(SHL, 8, k(20), 8),
        vop2(OR, 7, v(7), 8), vop2(OR, 7, v(7), 1), vop2(AND, 9, k(1), 1), vop2(SHL, 9, k(31), 9), vop2(OR, 7, v(7), 9),
        0xF800_0941, 0x0000_0007, // exp prim v7 done
        0xF800_08CF, 0x0605_0403, // exp pos0 v3, v4, v5, v6 done
        0xF800_020F, 0x0203_0402, // exp param0 v2, v4, v3, v2
        0xF800_0213, 0x0000_0701, // exp param1 v1, v7
        0xBF81_0000,
    ];
    let native = NativeProgram {
        stage: HwStage::Ms,
        wave64: threads > 32,
        vgprs: 16,
        layout: vec![],
        used: vec![],
        io: StageIo::Ms(MeshIo {
            outputs: [0, 1]
                .map(|param| VsOutput { usage: Usage::Generic, row: param + 1, param, fp16: false, pack2: false })
                .to_vec(),
            clip_cntl: 0,
            threads,
            max_vertices,
            max_primitives,
            topology: 2,
            lds_bytes: 0,
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let osg1 = container::signature(&outputs(), false);
    let bytes = crate::dxbc::build(&[(FourCC::OSG1, &osg1)]);
    let c = Container::parse(&bytes).unwrap();
    let p = ir::build(&native.patched_code(), native.wave64, native.vgprs).unwrap();
    let st = structure::structure(&p).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let io = io::raise(&p, &native).unwrap();
    let make = |options| emit_with(&c, &native, &p, &st, &io, &res, options).unwrap().dxil;
    (make(options), make(Options { mesh_memory: true, ..options }))
}

fn kind(container: &[u8]) -> u8 {
    Container::parse(container).unwrap().part(FourCC::PSV0).unwrap().data[4 + 24]
}

/// Programs as the console's compiler writes them, with groups that have as many lanes as vertices and primitives,
/// more or fewer, with the clean-up passes and without: compared as they are made, and all three containers whole.
#[test]
fn console_meshes_write_what_they_drew() {
    for (threads, vertices, primitives) in [(32, 32, 32), (64, 64, 64), (64, 48, 20), (32, 81, 128), (128, 128, 64)] {
        for shader_clean in [0, super::clean::ALL] {
            let _ = (mesh_memory_why(), COMPARED.take());
            let (mesh, compute) = console(threads, vertices, primitives, Options { shader_clean, ..Options::default() });
            assert_eq!(mesh_memory_why(), None);
            assert_eq!(COMPARED.take(), SEEDS.len() * GROUPS.len() * 4, "{threads} lanes");
            assert_eq!((kind(&mesh), kind(&compute)), (13, 5), "a mesh and a compute program");
            let record = MeshMemory::of(&mesh).unwrap();
            assert_eq!(record, MeshMemory { vertex_bytes: 4 * (4 + 3 + 1 + 2), slots: threads });
            assert_eq!(record.bytes(3), [u64::from(threads) * 3 * 40, u64::from(threads) * 3 * 12]);
            assert_eq!(record.indices(3), u64::from(threads) * 9);
            assert_eq!(MeshMemory::of(&compute), None);
            let vertex = mesh_memory_vs(&mesh).unwrap();
            assert_eq!(kind(&vertex), 1, "a vertex program");
            // The pixel program finds the mesh program's outputs, all but the one without a register.
            let outputs = |c: &[u8]| {
                let part = Container::parse(c).unwrap().part(FourCC::OSG1).unwrap().data.to_vec();
                let all = super::signature(&part).unwrap().into_iter();
                all.filter(|e| e.row.is_some()).map(|e| (e.name, e.index, e.kind, e.comp, e.row, e.col, e.cols)).collect::<Vec<_>>()
            };
            assert_eq!(outputs(&vertex).len(), 4);
            assert_eq!(outputs(&vertex), outputs(&mesh));
        }
    }
}

const THREADS: u32 = 64;

/// A made-up mesh program: [`Made`]'s code from the lane's and group's numbers, with writes of memory, and its outputs
/// each written once or twice where conditions of its own hold.
fn made_up(seed: u64, primitives: u32, last: impl Fn(&mut Made)) {
    let _meshes = super::shader::MeshScope::new(true);
    let mut m = Made::new(seed);
    m.s.rect_corners = false;
    m.s.inputs.clear();
    m.s.outputs = outputs();
    m.s.threads = Some([THREADS, 1, 1]);
    m.s.mesh = Some(Mesh { max_vertices: THREADS, max_primitives: primitives, topology: 2 });
    m.s.mesh_memory = true;
    let (at, i32t, void) = (m.at, m.s.t.i32, m.s.t.void);
    let zero = m.s.m.i32(0);
    let lane = m.s.op(at, "flattenedThreadIdInGroup.i32", Attr::ReadNone, i32t, 96, &[]);
    let group = m.s.op(at, "groupId.i32", Attr::ReadNone, i32t, 94, &[zero]);
    let floats = [lane, group].map(|x| { let f32t = m.s.t.f32; m.s.m.cast(at, super::bitcode::Cast::UiToFp, x, f32t) });
    m.ints = vec![lane, group, lane];
    m.floats = floats.to_vec();
    let counts = [m.s.m.i32(THREADS), m.s.m.i32(primitives)];
    m.s.op(at, "setMeshOutputCounts", Attr::NoUnwind, void, 168, &counts);
    m.s.op(at, "emitIndices", Attr::NoUnwind, void, 169, &[lane, zero, zero, zero]);
    m.code(3);
    for n in 0..8 {
        let c = m.condition();
        let (then, join) = (m.s.m.new_block(), m.s.m.new_block());
        m.s.m.terminate(m.at, Term::CondBr(c, then, join));
        m.at = then;
        if n % 4 == 1 {
            let mask = m.s.m.i32(THREADS * 2 - 1);
            let corners = [0; 3].map(|_| { let v = m.any(false); m.s.m.bin(then, super::bitcode::Bin::And, v, mask) });
            m.s.op(then, "emitIndices", Attr::NoUnwind, void, 169, &[lane, corners[0], corners[1], corners[2]]);
        } else if n % 4 == 2 {
            let v = m.any(false);
            m.s.op(then, "bufferStore.i32", Attr::NoUnwind, void, 69, &[v, lane]);
        } else {
            let id = [0u32, 1, 3, 4][m.next(4)];
            for col in 0..m.s.outputs[id as usize].cols {
                let (float, skip) = (id != 3, m.next(5) == 0);
                let args = [m.s.m.i32(id), zero, m.s.m.i8(col), m.any(float), lane];
                if !skip {
                    m.s.op(then, if float { "storeVertexOutput.f32" } else { "storeVertexOutput.i32" }, Attr::NoUnwind, void, 171, &args);
                }
            }
        }
        m.s.m.terminate(then, Term::Br(join));
        m.at = join;
    }
    last(&mut m);
    m.s.m.terminate(m.at, Term::Ret);
    m.s.finish();
}

#[test]
fn made_up_meshes_write_what_they_drew() {
    COMPARED.set(0);
    for seed in 1..=400 {
        made_up(seed, if seed % 2 == 0 { THREADS } else { 24 }, |_| {});
        assert_eq!(mesh_memory_why(), None, "program {seed}");
    }
    assert_eq!(COMPARED.take(), 400 * SEEDS.len() * GROUPS.len() * 4);
}

/// What has no place in the record leaves the program as it was.
#[test]
fn other_meshes_stay_meshes() {
    let store = |m: &mut Made, name: &str, id: V, lane: Option<V>| {
        let (at, i32t, void) = (m.at, m.s.t.i32, m.s.t.void);
        let lane = lane.unwrap_or_else(|| m.s.op(at, "flattenedThreadIdInGroup.i32", Attr::ReadNone, i32t, 96, &[]));
        let args = [id, m.s.m.i32(0), m.s.m.i8(0), m.s.m.f32(0), lane];
        m.s.op(at, name, Attr::NoUnwind, void, 171, &args);
    };
    made_up(1, THREADS, |m| { let id = m.s.m.i32(0); store(m, "storePrimitiveOutput.f32", id, None) });
    assert_eq!(mesh_memory_why(), Some("its primitives have values of their own"));
    made_up(2, THREADS, |m| { let (id, lane) = (m.s.m.i32(1), m.s.m.i32(7)); store(m, "storeVertexOutput.f32", id, Some(lane)) });
    assert_eq!(mesh_memory_why(), Some("a lane writes a vertex or primitive that is not its own"));
    made_up(3, THREADS, |m| { let id = m.any(false); store(m, "storeVertexOutput.f32", id, None) });
    assert_eq!(mesh_memory_why(), Some("it chooses which output to write"));
    made_up(4, THREADS, |m| { let id = m.s.m.i32(2); store(m, "storeVertexOutput.f32", id, None) });
    assert_eq!(mesh_memory_why(), Some("it writes an output without a row"));
    made_up(5, THREADS, |m| m.s.prims = vec![element("LAYER", 0, 5, 0, 1)]);
    assert_eq!(mesh_memory_why(), Some("its primitives have values of their own"));
    made_up(6, THREADS, |m| m.s.mesh.as_mut().unwrap().topology = 1);
    assert_eq!(mesh_memory_why(), Some("it draws no triangles, or its group is no line"));
    assert!(mesh_memory_vs(&{ let mut s = Shader::new(false); s.m.terminate(s.entry, Term::Ret); s.finish() }).is_err());
}
