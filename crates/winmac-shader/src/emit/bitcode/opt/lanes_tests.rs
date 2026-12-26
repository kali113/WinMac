//! [`super::lanes`] on small programs of the shape it is for, each run as a whole thread group before and after
//! ([`super::group`]); the random ones are beside the other passes' (`super::tests`, [`super::meet_tests`]).

use super::super::{Attr, Bin, Module, Op, Term, V, pred};
use super::check::ssa;
use super::group::{Did, Group, differs};
use super::{ALL, LANES};

/// Two waves of 32 lanes.
const SIZE: [u32; 3] = [8, 8, 1];
const RUNS: [(u64, bool); 4] = [(3, false), (5 | 1 << 63, true), (7 | 1 << 63, false), (13, true)];

struct Kit {
    m: Module,
    b: usize,
    texel: V,
    handle: V,
    store: V,
    barrier: V,
    flat: V,
}

impl Kit {
    fn new() -> Self {
        let mut m = Module::default();
        let (i32t, i1, void) = (m.int(32), m.int(1), m.void());
        let function = |m: &mut Module, name: &str, ret, params: Vec<_>, attr| {
            let ty = m.func_ty(ret, params);
            m.ptr(ty);
            m.function(name, ty, Some(attr), false)
        };
        let i8t = m.int(8);
        let bytes = m.ptr(i8t);
        let h = m.named_struct("dx.types.Handle", vec![bytes]);
        let texel = function(&mut m, "dx.op.textureLoad.i32", i32t, vec![i32t, h, i32t], Attr::ReadOnly);
        let handle = function(&mut m, "dx.op.createHandleFromHeap", h, vec![i32t, i32t, i1, i1], Attr::ReadNone);
        let store = function(&mut m, "dx.op.bufferStore.i32", void, vec![i32t, i32t, i32t], Attr::NoUnwind);
        let barrier = function(&mut m, "dx.op.barrier", void, vec![i32t, i32t], Attr::NoDuplicate);
        let id = function(&mut m, "dx.op.flattenedThreadIdInGroup.i32", i32t, vec![i32t], Attr::ReadNone);
        let main = m.func_ty(void, vec![]);
        m.ptr(main);
        m.function("main", main, None, true);
        let b = m.new_block();
        let k = m.i32(96);
        let flat = m.call(b, id, vec![k]);
        Kit { m, b, texel, handle, store, barrier, flat }
    }

    /// The lanes below `n`.
    fn below(&mut self, n: u32) -> V {
        let n = self.m.i32(n);
        self.m.cmp(self.b, pred::IULT, self.flat, n)
    }

    /// A texel at `at`, of the texture `slot` names.
    fn read(&mut self, slot: V, at: V) -> V {
        let (k, l) = (self.m.i32(218), self.m.i32(66));
        let no = self.m.bool(false);
        let h = self.m.call(self.b, self.handle, vec![k, slot, no, no]);
        self.m.call(self.b, self.texel, vec![l, h, at])
    }

    fn write(&mut self, at: u32, x: V) {
        let (k, at) = (self.m.i32(69), self.m.i32(at));
        self.m.call(self.b, self.store, vec![k, at, x]);
    }

    fn write_if(&mut self, own: V, at: u32, x: V) {
        let (then, on) = (self.m.new_block(), self.m.new_block());
        self.m.terminate(self.b, Term::CondBr(own, then, on));
        self.b = then;
        self.write(at, x);
        self.m.terminate(then, Term::Br(on));
        self.b = on;
    }

    fn meet(&mut self) {
        let (k, mode) = (self.m.i32(80), self.m.i32(9));
        self.m.call(self.b, self.barrier, vec![k, mode]);
    }

    /// Runs the program, moves what there is to move, and runs it again: what it did, before and after.
    fn runs(mut self, clean: u32) -> (Vec<Did>, Vec<Did>, Module) {
        self.m.terminate(self.b, Term::Ret);
        let run = |m: &Module| RUNS.map(|(seed, back)| Group::run(m, seed, SIZE, back)).to_vec();
        self.m.optimise(clean & !LANES);
        let before = run(&self.m);
        assert_eq!(before.iter().find_map(|d| d.fault.clone()), None, "the program as made");
        self.m.optimise(clean);
        ssa(&self.m).unwrap();
        let after = run(&self.m);
        for (a, b) in before.iter().zip(&after) {
            assert_eq!(differs(a, b), None);
        }
        self.m.write();
        (before, after, self.m)
    }
}

/// Lanes that left early, as code opened round its skip leaves them: `steps` reads, each at a place made of the last, all
/// under `inside`, and the count of lanes that go on handed over at a barrier behind them.
fn march(steps: u32, inside: u32) -> Kit {
    let mut k = Kit::new();
    let bit = k.below(inside);
    let zero = k.m.i32(0);
    let mut x = zero;
    for n in 0..steps {
        let slot = k.m.i32(n);
        let at = k.m.bin(k.b, Bin::Add, x, k.flat);
        let new = k.read(slot, at);
        x = k.m.select(k.b, bit, new, x);
    }
    let one = k.m.i32(1);
    let more = k.m.bin(k.b, Bin::And, x, one);
    let more = k.m.cmp(k.b, pred::NE, more, zero);
    let more = k.m.bin(k.b, Bin::And, bit, more);
    k.meet();
    k.write_if(more, 0, x);
    k
}

/// Lanes outside read no texture, and a wave with none inside runs none of it: with the passes that leave the old values
/// out and without them.
#[test]
fn lanes_that_left_do_not_read_for_the_others() {
    for clean in [ALL, 31] {
        for (inside, lanes) in [(20, 20), (32, 32), (40, 40), (64, 64), (0, 0)] {
            let (before, after, _) = march(4, inside).runs(clean | LANES);
            for (a, b) in before.iter().zip(&after) {
                assert_eq!((a.reads, b.reads), (4 * 64, 4 * lanes), "{inside} inside, passes {clean}");
                // At most the branch's joins more where every lane is inside, and far less where a wave is outside.
                assert!(b.ran <= a.ran && (inside > 32 || b.ran < a.ran), "{inside} inside: {} to {}", a.ran, b.ran);
            }
        }
    }
}

/// Little work stays where it is.
#[test]
fn a_short_stretch_is_not_worth_a_branch() {
    let (before, after, m) = march(1, 20).runs(ALL | LANES);
    assert_eq!(before[0].reads, after[0].reads);
    assert_eq!(m.written_shape().2, 1, "only the store's");
}

/// What every lane reads, and a read with a store or a barrier behind it, stay before them.
#[test]
fn nothing_moves_past_a_store_or_from_a_lane_that_needs_it() {
    for (what, moves) in [("shared", false), ("stored between", true), ("barrier between", true)] {
        let mut k = Kit::new();
        let bit = k.below(20);
        let (one, two) = (k.m.i32(1), k.m.i32(2));
        let a = k.read(one, k.flat);
        let b = k.read(two, a);
        let c = k.read(two, b);
        match what {
            "shared" => k.write(0, c),
            "stored between" => k.write(0, k.flat),
            _ => k.meet(),
        }
        let r = k.m.bin(k.b, Bin::Add, c, b);
        k.write_if(bit, 1, r);
        let (before, after, m) = k.runs(ALL | LANES);
        assert_eq!(after[0].reads < before[0].reads, moves, "{what}");
        // In the module's order, no read stands behind the store or the barrier.
        let named = |i: u32, n: &str| matches!(m.insts[i as usize].op, Op::Call(f, _) if m.funcs[f as usize].name == n);
        let order = m.dominator_tree().order;
        let all: Vec<u32> = order.iter().flat_map(|&b| m.blocks[b].body.iter().copied()).collect();
        let read = all.iter().rposition(|&i| named(i, "dx.op.textureLoad.i32")).expect("a read");
        let met = all.iter().position(|&i| named(i, "dx.op.bufferStore.i32") || named(i, "dx.op.barrier")).expect("one");
        assert!(read < met, "{what}");
    }
}

/// What looks at the other lanes is asked by all of them, whoever needs the answer.
#[test]
fn work_that_looks_at_other_lanes_stays() {
    let name = "dx.op.waveReadLaneFirst.i32";
    let mut k = Kit::new();
    // Lanes 10 on: the first lane of the first wave is outside.
    let bit = k.below(10);
    let set = k.m.bool(true);
    let bit = k.m.bin(k.b, Bin::Xor, bit, set);
    let i32t = k.m.int(32);
    let ty = k.m.func_ty(i32t, vec![i32t, i32t]);
    k.m.ptr(ty);
    let wave = k.m.function(name, ty, Some(Attr::NoUnwind), false);
    let (code, one) = (k.m.i32(118), k.m.i32(1));
    let mut x = k.m.call(k.b, wave, vec![code, k.flat]);
    for _ in 0..4 {
        x = k.read(one, x);
    }
    k.write_if(bit, 0, x);
    let (before, after, m) = k.runs(ALL | LANES);
    assert_eq!((before[0].reads, after[0].reads), (4 * 64, 4 * 54));
    let asked = |&i: &u32| matches!(m.insts[i as usize].op, Op::Call(f, _) if m.funcs[f as usize].name == name);
    assert!(m.blocks[0].body.iter().any(asked));
}

/// A branch on what the wave shares, round work only some lanes read, asks for the lane's own condition too.
#[test]
fn a_shared_branch_asks_for_the_lanes_own_bit() {
    for (read_by_all, stores) in [(false, false), (true, false), (false, true)] {
        let mut k = Kit::new();
        let bit = k.below(20);
        let (zero, one) = (k.m.i32(0), k.m.i32(1));
        // The same in every lane.
        let flag = k.read(one, one);
        let flag = k.m.cmp(k.b, pred::NE, flag, zero);
        let (then, inner, join) = (k.m.new_block(), k.m.new_block(), k.m.new_block());
        let head = k.b;
        k.m.terminate(head, Term::CondBr(flag, then, join));
        k.b = then;
        let mut x = k.read(zero, k.flat);
        if stores {
            k.write(3, x);
        }
        // Two blocks: no stretch of one block holds it.
        k.m.terminate(then, Term::Br(inner));
        k.b = inner;
        for _ in 0..3 {
            x = k.read(one, x);
        }
        k.m.terminate(inner, Term::Br(join));
        k.b = join;
        let i32t = k.m.int(32);
        let r = k.m.phi(join, i32t);
        k.m.set_phi(r, vec![(x, inner), (zero, head)]);
        if read_by_all {
            k.write(0, r);
        } else {
            k.write_if(bit, 0, r);
        }
        let (before, after, _) = k.runs(LANES);
        let taken = before.iter().zip(&after).filter(|(a, _)| a.reads > 64).collect::<Vec<_>>();
        assert!(!taken.is_empty(), "the flag is set in some run");
        for (a, b) in taken {
            let want = match (read_by_all, stores) {
                (true, _) => a.reads,
                // The store stays in every lane, and so does the read it stores.
                (_, true) => 2 * 64 + 3 * 20,
                _ => 64 + 4 * 20,
            };
            assert_eq!(b.reads, want, "read by all: {read_by_all}, stores: {stores}");
        }
    }
}
