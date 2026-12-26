use super::super::check::{self, Event};
use super::*;
use crate::emit::bitcode::Ty;

struct Kit {
    m: Module,
    b: usize,
    t: Ty,
    lane: V,
    sink: V,
}

/// A program with a lane index and an effect to read values with.
fn kit() -> Kit {
    let mut m = Module::default();
    let void = m.void();
    let t = m.int(32);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();
    let tid_ty = m.func_ty(t, vec![t]);
    m.ptr(tid_ty);
    let tid = m.function("dx.op.flattenedThreadIdInGroup.i32", tid_ty, Some(Attr::ReadNone), false);
    let sink_ty = m.func_ty(void, vec![t]);
    m.ptr(sink_ty);
    let sink = m.function("dx.op.bufferStore.i32", sink_ty, Some(Attr::NoUnwind), false);
    let opcode = m.i32(96);
    let lane = m.call(b, tid, vec![opcode]);
    Kit { m, b, t, lane, sink }
}

impl Kit {
    fn add(&mut self, b: usize, v: V, k: u32) -> V {
        let k = self.m.i32(k);
        self.m.bin(b, Bin::Add, v, k)
    }

    /// Some work between a value and its late use.
    fn chain(&mut self, b: usize, mut v: V, n: u32) -> V {
        for k in 0..n {
            v = self.add(b, v, k + 1);
        }
        v
    }

    fn read(&mut self, b: usize, v: V) {
        self.m.call(b, self.sink, vec![v]);
    }
}

fn count(m: &Module, want: fn(&Op) -> bool) -> usize {
    m.blocks
        .iter()
        .flat_map(|b| &b.body)
        .filter(|&&i| want(&m.insts[i as usize].op))
        .count()
}

fn stores(m: &Module) -> usize {
    count(m, |op| matches!(op, Op::Store(..)))
}

fn loads(m: &Module) -> usize {
    count(m, |op| matches!(op, Op::Load(..)))
}

fn places(m: &Module) -> u32 {
    let g = m.globals.iter().find(|g| g.name == SPILL).expect("spill memory");
    assert_eq!(g.space, 3);
    match m.types[g.ty.0 as usize] {
        TypeDef::Array(n, _) => n,
        ref t => panic!("{t:?}"),
    }
}

fn effects(m: &Module) -> Vec<(Vec<Event>, bool)> {
    (0..6).map(|s| check::run(m, s)).collect()
}

/// One value made early and read late.
fn waiting() -> Kit {
    let mut k = kit();
    let b = k.b;
    let early = k.add(b, k.lane, 7);
    let late = k.chain(b, k.lane, 8);
    let both = k.m.bin(b, Bin::Xor, late, early);
    k.read(b, both);
    k.m.terminate(b, Term::Ret);
    k
}

#[test]
fn a_long_lived_value_waits_in_the_threads_own_place() {
    for (level, threads) in [(1, 32), (2, 32), (2, 64)] {
        let mut m = waiting().m;
        let before = effects(&m);
        assert!(m.tgsm_spill_from(level, threads, true));
        check::ssa(&m).unwrap();
        assert!(stores(&m) >= 1 && loads(&m) >= stores(&m));
        assert_eq!(places(&m) % threads, 0);
        assert_eq!(count(&m, |op| matches!(op, Op::Call(..))), 2, "no barrier, one index");
        assert_eq!(effects(&m), before);
        m.write();
    }
}

#[test]
fn programs_it_must_leave_alone() {
    let unchanged = |m: &mut Module, level, threads, force| {
        let before = m.blocks.iter().map(|b| b.body.clone()).collect::<Vec<_>>();
        assert!(!m.tgsm_spill_from(level, threads, force), "level {level}, {threads} threads");
        assert_eq!(before, m.blocks.iter().map(|b| b.body.clone()).collect::<Vec<_>>());
    };
    // Off; groups of other sizes; 64 threads at level 1.
    for (level, threads) in [(0, 32), (1, 64), (1, 16), (2, 16), (2, 128)] {
        unchanged(&mut waiting().m, level, threads, true);
    }
    // Too small.
    unchanged(&mut waiting().m, 1, 32, false);
    unchanged(&mut waiting().m, 2, 32, false);
    // Shared memory of its own.
    let mut m = waiting().m;
    let i32t = m.int(32);
    let arr = m.array(4, i32t);
    m.global("lds", arr, 3);
    unchanged(&mut m, 2, 32, true);
    // A barrier.
    let mut k = kit();
    let b = k.b;
    let void = k.m.void();
    let fty = k.m.func_ty(void, vec![k.t, k.t]);
    k.m.ptr(fty);
    let barrier = k.m.function("dx.op.barrier", fty, Some(Attr::NoDuplicate), false);
    let early = k.add(b, k.lane, 7);
    let late = k.chain(b, k.lane, 8);
    let both = k.m.bin(b, Bin::Xor, late, early);
    let (a, f) = (k.m.i32(80), k.m.i32(9));
    k.m.call(b, barrier, vec![a, f]);
    k.read(b, both);
    k.m.terminate(b, Term::Ret);
    unchanged(&mut k.m, 2, 32, true);
}

/// Two values whose waits are in different blocks, and one read in a loop.
#[test]
fn places_are_shared_only_between_blocks_that_do_not_overlap() {
    let mut k = kit();
    let blocks: Vec<usize> = (0..3).map(|_| k.m.new_block()).collect();
    let a = k.add(k.b, k.lane, 7);
    let cur = k.chain(k.b, k.lane, 6);
    k.m.terminate(k.b, Term::Br(blocks[0]));
    let x = k.m.bin(blocks[0], Bin::Xor, cur, a);
    k.read(blocks[0], x);
    k.m.terminate(blocks[0], Term::Br(blocks[1]));
    let c = k.add(blocks[1], k.lane, 13);
    let cur = k.chain(blocks[1], k.lane, 6);
    k.m.terminate(blocks[1], Term::Br(blocks[2]));
    let y = k.m.bin(blocks[2], Bin::Xor, cur, c);
    k.read(blocks[2], y);
    k.m.terminate(blocks[2], Term::Ret);
    let before = effects(&k.m);
    assert!(k.m.tgsm_spill_from(2, 32, true));
    check::ssa(&k.m).unwrap();
    assert!(stores(&k.m) >= 2 && loads(&k.m) >= 2);
    assert!(places(&k.m) < 32 * stores(&k.m) as u32, "no place was shared");
    assert_eq!(effects(&k.m), before);
    k.m.write();
}

/// A loop of four rounds: a value from before it read inside, and one the
/// loop carries for the code after it, changed on some rounds only.
fn looped() -> Kit {
    let mut k = kit();
    let [head, update, keep, join, exit] = [0; 5].map(|_| k.m.new_block());
    let zero = k.m.i32(0);
    let early = k.add(k.b, k.lane, 7);
    let work = k.chain(k.b, k.lane, 6);
    k.read(k.b, work);
    k.m.terminate(k.b, Term::Br(head));
    let t = k.t;
    let n = k.m.phi(head, t);
    let carried = k.m.phi(head, t);
    let one = k.m.i32(1);
    let bit = k.m.bin(head, Bin::And, n, one);
    let odd = k.m.cmp(head, super::super::super::pred::NE, bit, zero);
    k.m.terminate(head, Term::CondBr(odd, update, keep));
    let fresh = k.add(update, n, 100);
    k.m.terminate(update, Term::Br(join));
    k.m.terminate(keep, Term::Br(join));
    let joined = k.m.phi(join, t);
    k.m.set_phi(joined, vec![(fresh, update), (carried, keep)]);
    let used = k.m.bin(join, Bin::Xor, n, early);
    k.read(join, used);
    let next = k.add(join, n, 1);
    let four = k.m.i32(4);
    let again = k.m.cmp(join, super::super::super::pred::NE, next, four);
    k.m.terminate(join, Term::CondBr(again, head, exit));
    k.m.set_phi(n, vec![(zero, k.b), (next, join)]);
    k.m.set_phi(carried, vec![(zero, k.b), (joined, join)]);
    let out = k.m.phi(exit, t);
    k.m.set_phi(out, vec![(joined, join)]);
    k.read(exit, out);
    k.m.terminate(exit, Term::Ret);
    k
}

#[test]
fn a_loop_keeps_its_results() {
    let joins = |m: &Module| m.blocks.iter().map(|b| b.phis.len()).sum::<usize>();
    for level in [1, 2] {
        let mut m = looped().m;
        check::ssa(&m).unwrap();
        let (before, had) = (effects(&m), joins(&m));
        let changed = m.tgsm_spill_from(level, 32, true);
        check::ssa(&m).unwrap();
        assert_eq!(effects(&m), before, "level {level}");
        // Level 2 takes the carried value's two joins away; level 1 leaves
        // loops as they are.
        assert!(changed || level == 1);
        assert_eq!(joins(&m), had - if level == 2 { 2 } else { 0 });
        m.write();
    }
}
