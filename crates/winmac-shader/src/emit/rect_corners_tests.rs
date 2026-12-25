//! `Options::rect_corners`: a vertex program that completes rectangle lists itself gives, vertex for vertex and bit for
//! bit, what the geometry program made for it (`rect::rectangle_gs`) gives, for programs written by the console's
//! compiler's rules and for made-up ones with branches and loops. Both run in the interpreter of the clean-up passes'
//! checks (`bitcode::opt::check`): every program made under the option in a test is compared this way.

use std::collections::BTreeMap;

use super::bitcode::opt::check::{SEEDS, run_given, ssa};
use super::bitcode::{Attr, Bin, Cast, Module, Term, Ty, V, pred};
use super::container::SigElement;
use super::lower::{self, Mac};
use super::shader::{Shader, rect_corners_why};
use super::rect;
use crate::native::{HwStage, NativeProgram, StageIo, Usage, VsOutput};
use crate::{io, ir, resource, structure};

/// The rectangles compared of each program.
const RECTANGLES: [u64; 4] = [0, 1, 6, 1000];

/// What a vertex writes: bits by element and column.
type Vertex = BTreeMap<(u64, u64), u64>;

/// Vertex `n` of `m`, whose input `vertex` is its number;
/// `None` where it does more than write each output once.
fn vertex_of(m: &Module, vertex: usize, n: u64, seed: u64) -> Option<Vertex> {
    let (trace, cut) = run_given(m, seed, &|name, args| match name {
        "dx.op.loadInput.i32" if args[1] == vertex as u64 => Some(n),
        "dx.op.waveReadLaneFirst.i32" => Some(args[1]),
        _ => None,
    });
    if cut {
        return None;
    }
    let mut out = Vertex::new();
    for (what, args) in trace {
        match what.as_str() {
            "dx.op.storeOutput.f32" | "dx.op.storeOutput.i32" => {
                if out.insert((args[1], args[3]), args[4]).is_some() {
                    return None;
                }
            }
            "ret" => {}
            _ => return None,
        }
    }
    Some(out)
}

/// The title's own vertices of [`RECTANGLES`], for each seed, before the change.
pub(super) fn before(m: &Module, vertex: Option<usize>) -> Vec<[Vertex; 3]> {
    let Some(vertex) = vertex else { return Vec::new() };
    let of = |seed, r: u64| {
        let k = |k| vertex_of(m, vertex, 3 * r + k, seed);
        Some([k(0)?, k(1)?, k(2)?])
    };
    SEEDS.iter().flat_map(|&seed| RECTANGLES.map(|r| of(seed, r))).collect::<Option<_>>().unwrap_or_default()
}

/// The six vertices the geometry program for `outputs` makes of three.
fn geometry(outputs: &[SigElement], corners: &[Vertex; 3]) -> Vec<Vertex> {
    let kept: Vec<u64> = (0..outputs.len() as u64).filter(|&i| outputs[i as usize].row.is_some()).collect();
    let gs = rect::rectangle_program(outputs.to_vec()).expect("a geometry program");
    let (trace, _) = run_given(&gs.m, 1, &|name, args| {
        name.starts_with("dx.op.loadInput.").then(|| {
            let channel = (kept[args[1] as usize], args[3]);
            corners[args[4] as usize].get(&channel).copied().unwrap_or(0)
        })
    });
    let (mut all, mut one) = (Vec::new(), Vertex::new());
    for (what, args) in trace {
        match what.as_str() {
            "dx.op.emitStream" => all.push(one.clone()),
            "dx.op.storeOutput.f32" | "dx.op.storeOutput.i32" => {
                one.insert((kept[args[1] as usize], args[3]), args[4]);
            }
            _ => {}
        }
    }
    all
}

thread_local! {
    /// Vertices compared on this thread.
    static COMPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Compares the changed program with the geometry program over the vertices of before; an unchanged one with itself.
pub(super) fn after(m: &Module, vertex: Option<usize>, outputs: &[SigElement], was: &[[Vertex; 3]], changed: bool) {
    let Some(vertex) = vertex.filter(|_| !was.is_empty()) else { return };
    ssa(m).unwrap();
    let mut was = was.iter();
    for seed in SEEDS {
        for r in RECTANGLES {
            let corners = was.next().expect("one for each");
            if !changed {
                assert_eq!(&[0, 1, 2].map(|k| vertex_of(m, vertex, 3 * r + k, seed).unwrap()), corners);
                continue;
            }
            for (n, want) in geometry(outputs, corners).iter().enumerate() {
                let got = vertex_of(m, vertex, 6 * r + n as u64, seed).expect("outputs alone");
                assert_eq!(got.keys().collect::<Vec<_>>(), corners[0].keys().collect::<Vec<_>>());
                for (channel, bits) in &got {
                    assert_eq!(bits, &want[channel], "rectangle {r}, vertex {n}, channel {channel:?}, seed {seed:#x}");
                }
                COMPARED.set(COMPARED.get() + 1);
            }
        }
    }
}

pub(super) fn element(name: &str, kind: u8, comp: u8, row: u32, cols: u8) -> SigElement {
    SigElement { name: name.into(), index: 0, kind, comp, interp: 0, row: Some(row), col: 0, cols, usage: 0, half: false }
}

fn outputs() -> Vec<SigElement> {
    vec![element("SV_Position", 3, 9, 0, 4), element("TEXCOORD", 0, 9, 1, 2), element("TILE", 0, 5, 2, 1)]
}

/// Translates a console vertex program with [`outputs`].
fn translated(words: &[u32], rects: bool, clean: u32, mac: Mac) -> Vec<u8> {
    let native = NativeProgram {
        stage: HwStage::Vs,
        wave64: false,
        vgprs: 16,
        layout: vec![],
        used: vec![],
        io: StageIo::Vs {
            inputs: vec![],
            outputs: [0, 1]
                .map(|param| VsOutput { usage: Usage::Generic, row: param + 1, param, fp16: false, pack2: false })
                .to_vec(),
        },
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.patched_code(), native.wave64, native.vgprs).unwrap();
    let st = structure::structure(&p).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let io = io::raise(&p, &native).unwrap();
    let _clean = super::shader::CleanScope::new(clean);
    let _rects = super::shader::RectScope::new(rects);
    let made = lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![],
        outputs: outputs(),
        prims: vec![],
        mesh_stride: 0,
        atomic_locks: false,
        atomic_lock_rounds: false,
        atomic_umax: false,
        bias_as_gradients: false,
        host_wave32: false,
        narrow_waves: false,
        halves_local: Default::default(),
        mac,
        view_marks: false,
    });
    made.unwrap().dxil
}

pub(super) const fn vop1(op: u32, dst: u32, src: u32) -> u32 {
    0x7E00_0000 | dst << 17 | op << 9 | src
}
pub(super) const fn vop2(op: u32, dst: u32, a: u32, b: u32) -> u32 {
    op << 25 | dst << 17 | b << 9 | a
}
pub(super) const fn v(n: u32) -> u32 {
    256 + n
}
pub(super) const fn k(n: u32) -> u32 {
    128 + n
}

/// The blit's program: a corner of the unit square by the two low bits of the vertex's number, moved by its rectangle's
/// and instance's (`v0`, `v3`).
fn blit(branch: bool) -> Vec<u32> {
    const AND: u32 = 27;
    const SHR: u32 = 22;
    const ADD: u32 = 3;
    const MUL: u32 = 8;
    const TO_FLOAT: u32 = 6;
    let mut w = vec![
        vop2(AND, 1, k(1), 0),
        vop2(SHR, 2, k(1), 0),
        vop2(AND, 2, k(1), 2),
        vop1(TO_FLOAT, 4, v(1)),
        vop1(TO_FLOAT, 5, v(2)),
        vop1(TO_FLOAT, 6, v(0)),
        vop1(TO_FLOAT, 7, v(3)),
        vop2(MUL, 8, 0xF0, 6), // half of its number
        vop2(ADD, 9, v(4), 8),
        vop2(ADD, 10, v(5), 7),
        vop1(1, 11, k(0)),
        vop1(1, 12, 0xF2), // 1.0
    ];
    if branch {
        // v_cmp_lt_u32 vcc, 1, v0; s_cbranch_vccz past one instruction: an instance's worth further right.
        w.extend([0x7D82_0000 | k(1), 0xBF86_0001, vop2(ADD, 9, v(9), 7)]);
    }
    // The position, two floats and the number itself.
    w.extend([0xF800_08CF, 0x0C0B_0A09, 0xF800_0203, 0x0000_0504, 0xF800_0211, 0x0000_0000, 0xBF81_0000]);
    w
}

/// Programs as the console's compiler writes them, with the clean-up passes and without, with and without the host's
/// fast arithmetic: changed, and then the same six vertices as by the geometry program.
#[test]
fn console_programs_give_the_geometry_programs_vertices() {
    for branch in [false, true] {
        for clean in [0, super::clean::ALL] {
            for dxil_fast_math in [false, true] {
                let mac = Mac { dxil_fast_math, ..Default::default() };
                let _ = (rect_corners_why(), COMPARED.take());
                let whole = translated(&blit(branch), true, clean, mac);
                assert_eq!(rect_corners_why(), None);
                assert_eq!(COMPARED.take(), SEEDS.len() * RECTANGLES.len() * 6);
                assert_ne!(whole, translated(&blit(branch), false, clean, mac));
            }
        }
    }
}

/// A made-up vertex program under construction: registers of two kinds, joined at every join.
pub(super) struct Made {
    pub s: Shader,
    pub rng: u64,
    pub at: usize,
    pub ints: Vec<V>,
    pub floats: Vec<V>,
}

impl Made {
    pub fn new(seed: u64) -> Self {
        let _rects = super::shader::RectScope::new(true);
        let mut s = Shader::new(false);
        s.outputs = outputs();
        s.inputs = vec![element("SV_InstanceID", 2, 5, 0, 1), element("SV_VertexID", 1, 5, 1, 1)];
        let at = s.entry;
        let mut m = Made { s, rng: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1, at, ints: vec![], floats: vec![] };
        let ids = [m.input(1), m.input(0), m.input(1)];
        m.ints.extend(ids);
        let f32t = m.s.t.f32;
        for i in 0..2 {
            let f = m.s.m.cast(at, Cast::UiToFp, ids[i], f32t);
            m.floats.push(f);
        }
        m
    }

    fn input(&mut self, id: u32) -> V {
        let (i32t, m) = (self.s.t.i32, &mut self.s.m);
        let args = [m.i32(id), m.i32(0), m.i8(0), m.undef(i32t)];
        self.s.op(self.at, "loadInput.i32", Attr::ReadNone, i32t, 4, &args)
    }

    pub fn next(&mut self, n: u64) -> usize {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        ((self.rng >> 11) % n) as usize
    }

    pub fn any(&mut self, float: bool) -> V {
        let n = if float { self.floats.len() } else { self.ints.len() } as u64;
        let i = self.next(n);
        if float { self.floats[i] } else { self.ints[i] }
    }

    /// Sets a register to something made of others, now and then a read of memory at an address made of them.
    pub fn step(&mut self) {
        let float = self.next(2) == 0;
        let (a, b, at, how) = (self.any(float), self.any(float), self.at, self.next(5));
        let v = if float {
            self.s.m.bin(at, [Bin::Add, Bin::Sub, Bin::Mul, Bin::Add, Bin::Mul][how], a, b)
        } else if how == 0 {
            let i32t = self.s.t.i32;
            self.s.op(at, "readMemory.i32", Attr::ReadOnly, i32t, 139, &[a, b])
        } else {
            self.s.m.bin(at, [Bin::Add, Bin::Xor, Bin::And, Bin::Mul, Bin::Or][how], a, b)
        };
        let into = self.next(if float { self.floats.len() } else { self.ints.len() } as u64);
        if float { self.floats[into] = v } else { self.ints[into] = v }
    }

    pub fn condition(&mut self) -> V {
        let (a, b) = (self.any(false), self.any(false));
        let mask = self.s.m.i32(1);
        let a = self.s.m.bin(self.at, Bin::And, a, mask);
        let b = self.s.m.bin(self.at, Bin::And, b, mask);
        self.s.m.cmp(self.at, pred::EQ, a, b)
    }

    fn joined(&mut self, block: usize, ways: [(&[V], &[V], usize); 2]) {
        let [(ai, af, a), (bi, bf, b)] = ways;
        let mut join = |x: &[V], y: &[V]| -> Vec<V> {
            x.iter()
                .zip(y)
                .map(|(&x, &y)| {
                    let ty: Ty = self.s.m.type_of(x);
                    let p = self.s.m.phi(block, ty);
                    self.s.m.set_phi(p, vec![(x, a), (y, b)]);
                    p
                })
                .collect()
        };
        let (ints, floats) = (join(ai, bi), join(af, bf));
        (self.ints, self.floats, self.at) = (ints, floats, block);
    }

    /// Steps, with branches and loops of up to seven rounds between them, one in another `depth` deep.
    pub fn code(&mut self, depth: u32) {
        for _ in 0..2 + self.next(3) {
            match self.next(4) {
                0 if depth > 0 => {
                    let c = self.condition();
                    let [one, other, join] = [0; 3].map(|_| self.s.m.new_block());
                    self.s.m.terminate(self.at, Term::CondBr(c, one, other));
                    let was = (self.ints.clone(), self.floats.clone());
                    self.at = one;
                    self.code(depth - 1);
                    let first = (self.ints.clone(), self.floats.clone(), self.at);
                    self.s.m.terminate(self.at, Term::Br(join));
                    (self.ints, self.floats, self.at) = (was.0, was.1, other);
                    self.step();
                    let second = (self.ints.clone(), self.floats.clone(), self.at);
                    self.s.m.terminate(self.at, Term::Br(join));
                    self.joined(join, [(&first.0, &first.1, first.2), (&second.0, &second.1, second.2)]);
                }
                1 if depth > 0 => {
                    let rounds = self.any(false);
                    let (head, out) = (self.s.m.new_block(), self.s.m.new_block());
                    let before = self.at;
                    self.s.m.terminate(before, Term::Br(head));
                    let phis = |m: &mut Module, of: &[V]| -> Vec<V> {
                        of.iter().map(|&v| { let ty = m.type_of(v); m.phi(head, ty) }).collect()
                    };
                    let (ints, floats) = (self.ints.clone(), self.floats.clone());
                    (self.ints, self.floats) = (phis(&mut self.s.m, &ints), phis(&mut self.s.m, &floats));
                    let joins = (self.ints.clone(), self.floats.clone());
                    let i32t = self.s.t.i32;
                    let count = self.s.m.phi(head, i32t);
                    self.at = head;
                    self.code(depth - 1);
                    let (one, seven, zero) = (self.s.m.i32(1), self.s.m.i32(7), self.s.m.i32(0));
                    let most = self.s.m.bin(self.at, Bin::And, rounds, seven);
                    let count_on = self.s.m.bin(self.at, Bin::Add, count, one);
                    let again = self.s.m.cmp(self.at, pred::IULE, count_on, most);
                    self.s.m.terminate(self.at, Term::CondBr(again, head, out));
                    self.s.m.set_phi(count, vec![(zero, before), (count_on, self.at)]);
                    for (joins, (was, now)) in [(joins.0, (&ints, &self.ints)), (joins.1, (&floats, &self.floats))] {
                        for (&p, (&x, &y)) in joins.iter().zip(was.iter().zip(now)) {
                            self.s.m.set_phi(p, vec![(x, before), (y, self.at)]);
                        }
                    }
                    self.at = out;
                }
                _ => self.step(),
            }
        }
    }

    fn write(&mut self, id: u32, col: u8, v: V) {
        let float = id != 2;
        let args = [self.s.m.i32(id), self.s.m.i32(0), self.s.m.i8(col), v];
        let void = self.s.t.void;
        self.s.op(self.at, if float { "storeOutput.f32" } else { "storeOutput.i32" }, Attr::NoUnwind, void, 5, &args);
    }

    /// Writes every output, the second half in another block than the first.
    fn finish(mut self) -> Vec<u8> {
        for n in 0..7 {
            if n == 3 {
                let next = self.s.m.new_block();
                self.s.m.terminate(self.at, Term::Br(next));
                self.at = next;
            }
            let v = self.any(n != 6);
            self.write(if n < 4 { 0 } else { n / 3 }, [0, 1, 2, 3, 0, 1, 0][n as usize], v);
        }
        self.s.m.terminate(self.at, Term::Ret);
        self.s.finish()
    }
}

/// Made-up programs with branches and loops inside each other, reads of memory and values joined.
#[test]
fn made_up_programs_give_the_geometry_programs_vertices() {
    COMPARED.set(0);
    for seed in 1..=400 {
        let mut made = Made::new(seed);
        made.code(3);
        made.finish();
        assert_eq!(rect_corners_why(), None, "program {seed}");
    }
    assert_eq!(COMPARED.take(), 400 * SEEDS.len() * RECTANGLES.len() * 6);
}

/// Programs three runs in one could change stay as they are, down to the byte, and say why.
#[test]
fn other_programs_stay_as_they_are() {
    type Extra = fn(&mut Made);
    let cases: [(Extra, Option<&str>); 9] = [
        (|_| {}, None),
        (
            |m| {
                let (void, a) = (m.s.t.void, m.ints[0]);
                m.s.op(m.at, "bufferStore.i32", Attr::NoUnwind, void, 69, &[a]);
            },
            Some("it writes more than its outputs"),
        ),
        (
            |m| {
                let (i1, a) = (m.s.t.i1, m.ints[0]);
                m.s.op(m.at, "waveActiveAllEqual.i32", Attr::NoUnwind, i1, 115, &[a]);
            },
            Some("it asks other vertices"),
        ),
        (
            |m| {
                let (i32t, a) = (m.s.t.i32, m.ints[0]);
                m.s.op(m.at, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[a]);
            },
            Some("it asks other vertices"),
        ),
        (
            |m| {
                let (i32t, a) = (m.s.t.i32, m.s.m.i32(5));
                m.ints[0] = m.s.op(m.at, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[a]);
            },
            None,
        ),
        (
            |m| {
                let v = m.floats[0];
                m.write(0, 0, v);
            },
            Some("an output is not written once on every way through it"),
        ),
        (
            |m| {
                // An output only one way writes.
                let c = m.condition();
                let (one, join) = (m.s.m.new_block(), m.s.m.new_block());
                m.s.m.terminate(m.at, Term::CondBr(c, one, join));
                let v = m.floats[0];
                m.at = one;
                m.write(1, 2, v);
                m.s.m.terminate(one, Term::Br(join));
                m.at = join;
            },
            Some("an output is not written once on every way through it"),
        ),
        (
            |m| {
                // And one written in a loop.
                let (around, out) = (m.s.m.new_block(), m.s.m.new_block());
                m.s.m.terminate(m.at, Term::Br(around));
                m.at = around;
                let (v, c) = (m.floats[0], m.condition());
                m.write(1, 2, v);
                m.s.m.terminate(around, Term::CondBr(c, around, out));
                m.at = out;
            },
            Some("an output is not written once on every way through it"),
        ),
        (|m| m.s.inputs[1].kind = 0, Some("it never asks which vertex it is")),
    ];
    for (n, (extra, why)) in cases.into_iter().enumerate() {
        let made = |rects: bool| {
            let mut m = Made::new(7);
            m.s.rect_corners = rects;
            extra(&mut m);
            m.finish()
        };
        let (plain, asked) = (made(false), made(true));
        assert_eq!(rect_corners_why(), why, "case {n}");
        assert_eq!(plain == asked, why.is_some(), "case {n}");
    }
}
