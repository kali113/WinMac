//! Mac (`WINMAC_FIRST_LANE=1`, `emit::Options::first_lane`): fewer reads of
//! the wave's first lane, each of which every lane has to wait for.
//!
//! - [`Module::first_lanes`]: a read of the first lane's value of something
//!   every lane holds alike is the lane's own value; a second read of the
//!   same value in a block is the first one's result; and where a block has
//!   read `x`, a read of `x` and something alike in one integer operation is
//!   that operation on what was read.
//! - [`Module::small_group_ids`]: in a group of at most 32 threads, a value
//!   known to be under 32 (the thread's index in the group, the lane's) has
//!   no bits above them.
//!
//! Exact. Alike in every lane: constants, the group's id, constant buffers
//! and buffers that are not UAVs read with such operands, and what a wave
//! operation gave outside every loop (inside one, lanes that left in
//! different rounds hold different results behind it). What a block's own
//! wave operations gave is alike in that block, up to a discard.
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use std::collections::{HashMap, HashSet};

use super::super::{Bin, Const, Module, Op, Term, TypeDef, V, pred, successors};
use super::{DEAD, FOLD, map_operands, resolve};

impl Module {
    /// Runs both parts for a program of groups of `threads` (`None`: not a
    /// compute program). Returns whether anything changed.
    pub(crate) fn first_lane(&mut self, threads: Option<[u32; 3]>) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let mut changed = false;
        if threads.is_some_and(|t| t.iter().try_fold(1u32, |n, &d| n.checked_mul(d)).is_some_and(|n| (1..=32).contains(&n))) {
            changed |= self.small_group_ids();
        }
        changed |= self.first_lanes();
        if changed {
            self.optimise(FOLD | DEAD);
        }
        changed
    }

    /// The call `i`: its name without the prefix, and its operands.
    fn dx(&self, i: u32) -> Option<(&str, &[V])> {
        match &self.insts[i as usize].op {
            Op::Call(f, args) => {
                let name = self.funcs[*f as usize].name.as_str();
                Some((name.strip_prefix("dx.op.").unwrap_or(name), args))
            }
            _ => None,
        }
    }

    /// What the read of the first lane's value `i` reads.
    fn first_of(&self, i: u32) -> Option<V> {
        match self.dx(i)? {
            (name, &[_, x]) if name.starts_with("waveReadLaneFirst.") => Some(x),
            _ => None,
        }
    }

    /// Whether `i` gives every lane that runs it one value, whatever its
    /// operands are.
    fn wave_gives_one(&self, i: u32) -> bool {
        self.dx(i).is_some_and(|(name, _)| {
            ["waveReadLaneFirst.", "waveActiveOp.", "waveActiveBit.", "waveActiveBallot", "waveAnyTrue", "waveAllTrue", "waveActiveAllEqual"]
                .iter()
                .any(|n| name.starts_with(n))
        })
    }

    /// Whether `v` is the `annotateHandle` of a raw buffer that is no UAV.
    fn never_written_here(&self, v: V) -> bool {
        let V::Inst(i) = v else { return false };
        let Some(("annotateHandle", &[_, _, V::Const(c)])) = self.dx(i) else { return false };
        // The low byte is the resource kind (11: a raw buffer); bit 12 says
        // it is a UAV.
        matches!(&self.consts[c as usize].1, Const::Aggregate(f)
            if f.first().is_some_and(|&p| matches!(self.consts[p as usize].1, Const::Int(p) if p & 0x10FF == 11)))
    }

    /// Whether `i` gives one value in every lane if its operands for which
    /// `alike` holds do. `stores`: the program writes memory, and lanes may
    /// have read before and after.
    fn made_alike(&self, i: u32, stores: bool, alike: &dyn Fn(V) -> bool) -> bool {
        match &self.insts[i as usize].op {
            Op::Bin(_, a, b) | Op::Cmp(_, a, b) => alike(*a) && alike(*b),
            Op::Cast(_, a) | Op::Extract(a, _) => alike(*a),
            Op::Select(c, t, f) => alike(*c) && alike(*t) && alike(*f),
            Op::Call(..) => match self.dx(i) {
                Some(("groupId.i32", _)) => true,
                Some((name, args)) => {
                    let all = || args.iter().all(|&a| alike(a));
                    name.starts_with("cbufferLoadLegacy.") && all()
                        || ["createHandleFromHeap", "createHandleFromBinding", "annotateHandle"].contains(&name) && all()
                        || name.starts_with("rawBufferLoad.")
                            && !stores
                            && args.get(1).is_some_and(|&h| self.never_written_here(h))
                            && all()
                }
                None => false,
            },
            _ => false,
        }
    }

    /// The blocks that some loop goes round.
    fn looped(&self) -> Vec<bool> {
        let tree = self.dominator_tree();
        let mut parent = vec![0usize; self.blocks.len()];
        for (b, children) in tree.children.iter().enumerate() {
            for &c in children {
                parent[c] = b;
            }
        }
        let dominates = |a: usize, mut b: usize| {
            while b != a && b != 0 {
                b = parent[b];
            }
            b == a
        };
        let mut looped = vec![false; self.blocks.len()];
        let mut place = vec![usize::MAX; self.blocks.len()];
        for (n, &b) in tree.order.iter().enumerate() {
            place[b] = n;
        }
        for &u in &tree.order {
            for &h in successors(self.blocks[u].term).iter() {
                if !dominates(h, u) {
                    // A way back into the middle of a loop: nothing is known
                    // of what goes round.
                    if place[h] <= place[u] {
                        return vec![true; self.blocks.len()];
                    }
                    continue;
                }
                let mut stack = vec![u];
                let mut seen = HashSet::from([h]);
                while let Some(b) = stack.pop() {
                    if seen.insert(b) {
                        stack.extend(&tree.preds[b]);
                    }
                }
                seen.into_iter().for_each(|b| looped[b] = true);
            }
        }
        looped
    }

    fn first_lanes(&mut self) -> bool {
        let reached = self.reached();
        let blocks: Vec<usize> = (0..self.blocks.len()).filter(|&b| reached[b]).collect();
        if !blocks.iter().any(|&b| self.blocks[b].body.iter().any(|&i| self.first_of(i).is_some())) {
            return false;
        }
        let looped = self.looped();
        let effects = self.effects();
        let stores = blocks.iter().any(|&b| self.blocks[b].body.iter().any(|&i| self.has_effect(&effects, i)));

        // Alike wherever they can be read.
        let mut alike: HashSet<V> = HashSet::new();
        loop {
            let before = alike.len();
            for &b in &blocks {
                for &i in &self.blocks[b].body {
                    let known = |v: V| matches!(v, V::Const(_)) || alike.contains(&v);
                    if !looped[b] && self.wave_gives_one(i) || self.made_alike(i, stores, &known) {
                        alike.insert(V::Inst(i));
                    }
                }
            }
            if alike.len() == before {
                break;
            }
        }

        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut made: Vec<(u32, Op)> = Vec::new();
        for &b in &blocks {
            // This block's: what it has read, and what is alike in it.
            let mut read: HashMap<(super::super::Ty, V), V> = HashMap::new();
            let mut here: HashSet<V> = HashSet::new();
            for &i in &self.blocks[b].body {
                if matches!(self.dx(i), Some(("discard", _))) {
                    read.clear();
                    here.clear();
                    continue;
                }
                let known = |v: V| {
                    let v = resolve(&repl, v);
                    matches!(v, V::Const(_)) || alike.contains(&v) || here.contains(&v)
                };
                let Some(x) = self.first_of(i) else {
                    if self.wave_gives_one(i) || self.made_alike(i, stores, &known) {
                        here.insert(V::Inst(i));
                    }
                    continue;
                };
                let x = resolve(&repl, x);
                let ty = self.insts[i as usize].ty;
                if known(x) {
                    repl[i as usize] = Some(x);
                    continue;
                }
                if let Some(&first) = read.get(&(ty, x)) {
                    repl[i as usize] = Some(first);
                    continue;
                }
                if self.types[ty.0 as usize] == TypeDef::Int(32)
                    && let V::Inst(o) = x
                    && let Op::Bin(op, l, r) = self.insts[o as usize].op
                    && !matches!(op, Bin::UDiv | Bin::SDiv | Bin::URem)
                {
                    let (l, r) = (resolve(&repl, l), resolve(&repl, r));
                    let of = |v: V| read.get(&(ty, v)).copied();
                    if let Some(new) = match (of(l), of(r)) {
                        (Some(first), _) if known(r) => Some(Op::Bin(op, first, r)),
                        (_, Some(first)) if known(l) => Some(Op::Bin(op, l, first)),
                        (Some(a), Some(c)) => Some(Op::Bin(op, a, c)),
                        _ => None,
                    } {
                        made.push((i, new));
                    }
                }
                read.insert((ty, x), V::Inst(i));
                here.insert(V::Inst(i));
            }
        }
        if made.is_empty() && repl.iter().all(Option::is_none) {
            return false;
        }
        for (i, op) in made {
            self.insts[i as usize].op = op;
        }
        self.replace_all(&blocks, &repl);
        true
    }

    /// Reads `repl`'s values in place of those it has one for.
    fn replace_all(&mut self, blocks: &[usize], repl: &[Option<V>]) {
        for &b in blocks {
            for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                map_operands(&mut self.insts[i as usize].op, |v| resolve(repl, v));
            }
            if let Some(Term::CondBr(c, ..)) = &mut self.blocks[b].term {
                *c = resolve(repl, *c);
            }
        }
    }

    fn small_group_ids(&mut self) -> bool {
        let reached = self.reached();
        let blocks: Vec<usize> = (0..self.blocks.len()).filter(|&b| reached[b]).collect();
        let mut under: HashSet<V> = HashSet::new();
        loop {
            let before = under.len();
            for &b in &blocks {
                for &i in &self.blocks[b].body {
                    let is = |v: V| under.contains(&v) || self.int_value(v).is_some_and(|k| (0..32).contains(&k));
                    if match &self.insts[i as usize].op {
                        Op::Call(..) => match self.dx(i) {
                            Some(("flattenedThreadIdInGroup.i32" | "threadIdInGroup.i32" | "waveGetLaneIndex", _)) => true,
                            Some(("waveReadLaneFirst.i32", &[_, x])) => is(x),
                            _ => false,
                        },
                        Op::Bin(Bin::And, a, b) if self.types[self.insts[i as usize].ty.0 as usize] == TypeDef::Int(32) => is(*a) || is(*b),
                        Op::Select(_, t, f) if self.types[self.insts[i as usize].ty.0 as usize] == TypeDef::Int(32) => is(*t) && is(*f),
                        _ => false,
                    } {
                        under.insert(V::Inst(i));
                    }
                }
            }
            if under.len() == before {
                break;
            }
        }
        if under.is_empty() {
            return false;
        }
        let (zero, yes, no) = (self.i32(0), self.bool(true), self.bool(false));
        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        for &b in &blocks {
            for &i in &self.blocks[b].body {
                let k = |v: V| self.int_value(v).map(|k| k as u32);
                let is = |v: V| under.contains(&v);
                repl[i as usize] = match self.insts[i as usize].op {
                    Op::Bin(Bin::And, a, m) | Op::Bin(Bin::And, m, a) if is(a) && k(m).is_some_and(|m| m & 31 == 0) => Some(zero),
                    Op::Bin(Bin::And, a, m) | Op::Bin(Bin::And, m, a) if is(a) && k(m).is_some_and(|m| m & 31 == 31) => Some(a),
                    Op::Bin(Bin::LShr, a, by) if is(a) && k(by).is_some_and(|by| (5..32).contains(&by)) => Some(zero),
                    Op::Cmp(p @ (pred::IULT | pred::IUGE), a, m) if is(a) && k(m).is_some_and(|m| m >= 32) => {
                        Some(if p == pred::IULT { yes } else { no })
                    }
                    _ => None,
                };
            }
        }
        if repl.iter().all(Option::is_none) {
            return false;
        }
        self.replace_all(&blocks, &repl);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::check;
    use super::super::group::{Did, Group};
    use super::*;
    use crate::emit::bitcode::{Attr, Ty};

    struct Kit {
        m: Module,
        t: Ty,
        b: usize,
        first: V,
        store: V,
        flat: V,
        group: V,
    }

    fn kit() -> Kit {
        let mut m = Module::default();
        let (t, void) = (m.int(32), m.void());
        let one = m.func_ty(t, vec![t]);
        m.ptr(one);
        let two = m.func_ty(t, vec![t, t]);
        m.ptr(two);
        let put = m.func_ty(void, vec![t]);
        m.ptr(put);
        let id = m.function("dx.op.flattenedThreadIdInGroup.i32", one, Some(Attr::ReadNone), false);
        let gid = m.function("dx.op.groupId.i32", two, Some(Attr::ReadNone), false);
        let first = m.function("dx.op.waveReadLaneFirst.i32", two, Some(Attr::NoUnwind), false);
        let store = m.function("dx.op.rawBufferStore.i32", put, Some(Attr::NoUnwind), false);
        let b = m.new_block();
        let (k96, k94, zero) = (m.i32(96), m.i32(94), m.i32(0));
        let flat = m.call(b, id, vec![k96]);
        let group = m.call(b, gid, vec![k94, zero]);
        Kit { m, t, b, first, store, flat, group }
    }

    impl Kit {
        fn first(&mut self, x: V) -> V {
            let k = self.m.i32(118);
            self.m.call(self.b, self.first, vec![k, x])
        }

        fn op(&mut self, op: Bin, x: V, k: u32) -> V {
            let k = self.m.i32(k);
            self.m.bin(self.b, op, x, k)
        }

        fn put(&mut self, x: V) {
            self.m.call(self.b, self.store, vec![x]);
        }

        fn firsts(&self) -> usize {
            self.m.blocks.iter().flat_map(|b| &b.body).filter(|&&i| self.m.first_of(i).is_some()).count()
        }
    }

    fn runs(m: &Module, size: [u32; 3]) -> Vec<Did> {
        // (What it did, not how much work that was.)
        (0..6).map(|seed| Did { ran: 0, reads: 0, ..Group::run(m, seed, size, false) }).collect()
    }

    #[test]
    fn a_block_reads_the_first_lane_once() {
        let mut k = kit();
        let (flat, group) = (k.flat, k.group);
        let a = k.first(flat); // stays
        let alike = k.op(Bin::Add, group, 7);
        let sum = k.m.bin(k.b, Bin::Add, flat, alike);
        let all = [k.first(flat), k.first(a), k.first(alike), k.first(sum)];
        for x in all {
            k.put(x);
        }
        k.m.terminate(k.b, Term::Ret);
        let before = runs(&k.m, [8, 8, 1]);
        assert!(k.m.first_lane(Some([8, 8, 1])));
        check::ssa(&k.m).unwrap();
        assert_eq!(k.firsts(), 1);
        assert!(runs(&k.m, [8, 8, 1]) == before);
        k.m.write();
    }

    /// Another block has other lanes, and lanes that leave a loop in
    /// different rounds bring different first lanes' values out of it.
    #[test]
    fn what_other_lanes_read_is_read_again() {
        let mut k = kit();
        let (flat, group) = (k.flat, k.group);
        let [head, exit, some, end] = [0; 4].map(|_| k.m.new_block());
        let a = k.first(flat);
        k.put(a);
        k.m.terminate(k.b, Term::Br(head));
        k.b = head;
        let n = k.m.phi(head, k.t);
        let next = k.op(Bin::Add, n, 1);
        let mix = k.m.bin(head, Bin::Xor, flat, n);
        let inner = k.first(mix);
        let own = k.op(Bin::And, flat, 3);
        let more = k.m.cmp(head, pred::IULT, next, own);
        k.m.terminate(head, Term::CondBr(more, head, exit));
        let zero = k.m.i32(0);
        k.m.set_phi(n, vec![(zero, 0), (next, head)]);
        k.b = exit;
        let out = k.first(inner); // the lanes hold different rounds'
        k.put(out);
        let odd = k.op(Bin::And, flat, 1);
        let odd = k.m.cmp(exit, pred::NE, odd, zero);
        k.m.terminate(exit, Term::CondBr(odd, some, end));
        k.b = some;
        let again = k.first(flat); // lane 1 is the first here
        k.put(again);
        k.m.terminate(some, Term::Br(end));
        k.b = end;
        k.put(group);
        k.m.terminate(end, Term::Ret);
        let (before, had) = (runs(&k.m, [32, 1, 1]), k.firsts());
        k.m.first_lane(Some([32, 1, 1]));
        assert_eq!(k.firsts(), had);
        assert!(runs(&k.m, [32, 1, 1]) == before);
    }

    #[test]
    fn a_discard_changes_who_is_first() {
        let mut k = kit();
        let bit = k.m.int(1);
        let void = k.m.void();
        let ty = k.m.func_ty(void, vec![k.t, bit]);
        k.m.ptr(ty);
        let discard = k.m.function("dx.op.discard", ty, Some(Attr::NoUnwind), false);
        let (flat, code) = (k.flat, k.m.i32(82));
        let a = k.first(flat);
        let zero = k.m.i32(0);
        let kill = k.m.cmp(k.b, pred::EQ, flat, zero);
        k.m.call(k.b, discard, vec![code, kill]);
        let b = k.first(flat);
        let c = k.m.bin(k.b, Bin::Xor, a, b);
        k.put(c);
        k.m.terminate(k.b, Term::Ret);
        assert!(!k.m.first_lane(None));
        assert_eq!(k.firsts(), 2);
    }

    #[test]
    fn a_small_groups_indices_have_five_bits() {
        for (size, small) in [([8, 4, 1], true), ([8, 8, 1], false)] {
            let mut k = kit();
            let flat = k.flat;
            let a = k.first(flat);
            let high = k.op(Bin::And, a, !31);
            let half = k.op(Bin::LShr, flat, 5);
            let low = k.op(Bin::And, flat, 31);
            for x in [high, half, low] {
                k.put(x);
            }
            k.m.terminate(k.b, Term::Ret);
            let before = runs(&k.m, size);
            assert_eq!(k.m.first_lane(Some(size)), small);
            assert!(runs(&k.m, size) == before);
            let left = k.m.blocks[0].body.iter().filter(|&&i| matches!(k.m.insts[i as usize].op, Op::Bin(..))).count();
            assert_eq!(left, if small { 0 } else { 3 });
        }
    }

    /// Random programs whose lanes go different ways, with first-lane reads
    /// of what they hold.
    struct Gen {
        k: Kit,
        rng: u64,
        regs: Vec<V>,
    }

    impl Gen {
        fn next(&mut self, n: u64) -> u64 {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 7;
            self.rng ^= self.rng << 17;
            (self.rng >> 11) % n
        }

        fn reg(&mut self) -> V {
            let n = self.next(self.regs.len() as u64) as usize;
            self.regs[n]
        }

        fn cond(&mut self) -> V {
            let x = self.reg();
            let (mask, k) = ([1, 3, 7, 32][self.next(4) as usize], self.next(4) as u32);
            let x = self.k.op(Bin::And, x, mask);
            let k = self.k.m.i32(k);
            let p = [pred::EQ, pred::NE, pred::IULT][self.next(3) as usize];
            self.k.m.cmp(self.k.b, p, x, k)
        }

        fn code(&mut self, depth: u32) {
            for _ in 0..2 + self.next(5) {
                let d = self.next(self.regs.len() as u64) as usize;
                match self.next(10) {
                    0 | 1 if depth > 0 => self.branch(depth - 1),
                    2 if depth > 0 => self.rounds(depth - 1),
                    3..=5 => {
                        let x = self.reg();
                        self.regs[d] = self.k.first(x);
                    }
                    6 => {
                        let x = self.reg();
                        self.k.put(x);
                    }
                    _ => {
                        let op = [Bin::Add, Bin::Xor, Bin::Mul, Bin::And, Bin::Sub][self.next(5) as usize];
                        let (x, y) = (self.reg(), self.reg());
                        self.regs[d] = if self.next(3) == 0 {
                            let k = [31, !31, 5, 1][self.next(4) as usize];
                            self.k.op(op, x, k)
                        } else {
                            self.k.m.bin(self.k.b, op, x, y)
                        };
                    }
                }
            }
        }

        fn join(&mut self, join: usize, a: (Vec<V>, usize), b: (Vec<V>, usize)) {
            self.regs = (0..a.0.len())
                .map(|r| {
                    let p = self.k.m.phi(join, self.k.t);
                    self.k.m.set_phi(p, vec![(a.0[r], a.1), (b.0[r], b.1)]);
                    p
                })
                .collect();
            self.k.b = join;
        }

        fn branch(&mut self, depth: u32) {
            let c = self.cond();
            let [then, other, join] = [0; 3].map(|_| self.k.m.new_block());
            self.k.m.terminate(self.k.b, Term::CondBr(c, then, other));
            let regs = self.regs.clone();
            self.k.b = then;
            self.code(depth);
            let a = (std::mem::replace(&mut self.regs, regs), self.k.b);
            self.k.m.terminate(a.1, Term::Br(join));
            self.k.b = other;
            self.code(depth);
            let b = (self.regs.clone(), self.k.b);
            self.k.m.terminate(b.1, Term::Br(join));
            self.join(join, a, b);
        }

        fn rounds(&mut self, depth: u32) {
            let [head, exit] = [0; 2].map(|_| self.k.m.new_block());
            let (before, entering) = (self.k.b, self.regs.clone());
            self.k.m.terminate(before, Term::Br(head));
            let joins: Vec<V> = entering.iter().map(|_| self.k.m.phi(head, self.k.t)).collect();
            let count = self.k.m.phi(head, self.k.t);
            self.regs = joins.clone();
            self.k.b = head;
            self.code(depth);
            let next = self.k.op(Bin::Add, count, 1);
            let limit = self.k.m.i32(4);
            let few = self.k.m.cmp(self.k.b, pred::IULT, next, limit);
            let c = self.cond();
            let more = self.k.m.bin(self.k.b, Bin::And, few, c);
            let latch = self.k.b;
            self.k.m.terminate(latch, Term::CondBr(more, head, exit));
            for (r, &p) in joins.iter().enumerate() {
                self.k.m.set_phi(p, vec![(entering[r], before), (self.regs[r], latch)]);
            }
            let zero = self.k.m.i32(0);
            self.k.m.set_phi(count, vec![(zero, before), (next, latch)]);
            self.k.b = exit;
        }
    }

    #[test]
    fn random_waves_do_what_they_did() {
        let (mut had, mut left) = (0, 0);
        for seed in 1..=500u64 {
            let size = [[32, 1, 1], [8, 2, 1], [8, 8, 1]][seed as usize % 3];
            let k = kit();
            let regs = vec![k.flat, k.group, k.flat, k.group];
            let mut g = Gen { k, rng: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1, regs };
            g.code(2);
            g.code(1);
            for x in g.regs.clone() {
                g.k.put(x);
            }
            let mut k = g.k;
            k.m.terminate(k.b, Term::Ret);
            check::ssa(&k.m).unwrap();
            let before = runs(&k.m, size);
            assert!(before.iter().all(|d| d.fault.is_none() && !d.cut), "seed {seed}: {:?}", before[0].fault);
            had += k.firsts();
            k.m.first_lane(Some(size));
            left += k.firsts();
            check::ssa(&k.m).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
            assert!(runs(&k.m, size) == before, "seed {seed}");
        }
        assert!(left * 5 < had * 4, "{had} reads, {left} left");
    }
}
