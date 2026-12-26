//! Mac (`WINMAC_TYPED_FUSE=1`, `emit::Options::typed_fuse`): one branch for
//! reads that branch the same way one after another.
//!
//! The lowering reads a typed buffer as `if (the view is of integers) read
//! integers; else read floats;`, for every read again. Two such in a row on
//! one condition become one: the first's arms take the second's code.
//!
//! ```text
//! head: if c { t1 } else { f1 }   j1: ...; if c { t2 } else { f2 }   j2:
//! head: ...; if c { t1; t2 } else { f1; f2 }                         j2:
//! ```
//!
//! Exact: `c` is one value, so a lane that took `t1` takes `t2`; nothing that
//! moves writes, or asks which lanes run it. What stands between the two and
//! does not need the first's results is done before the branch, the rest
//! after it; the second's arms must not need them.
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use std::collections::HashSet;

use super::super::{Module, Op, Term, V, for_each_operand};
use super::{DEAD, Effect, FOLD, REUSE, TABLES};

/// `head: if c { yes } else { no }  join:`, each arm one block of its own.
struct Diamond {
    cond: V,
    yes: usize,
    no: usize,
    join: usize,
}

impl Module {
    /// Runs the pass; how many branches went.
    pub(crate) fn typed_fuse(&mut self) -> usize {
        if self.blocks.len() < 7 {
            return 0;
        }
        // One read of the host's table for one view: one condition.
        self.optimise(FOLD | REUSE | TABLES | DEAD);
        let effects = self.effects();
        let mut preds = self.dominator_tree().preds;
        let mut gone = 0;
        let mut head = 0;
        while head < self.blocks.len() {
            // The same head again: a third read may follow.
            if self.fuse_at(head, &effects, &mut preds) {
                gone += 1;
            } else {
                head += 1;
            }
        }
        gone
    }

    fn diamond(&self, head: usize, preds: &[Vec<usize>]) -> Option<Diamond> {
        let Some(Term::CondBr(cond, yes, no)) = self.blocks[head].term else { return None };
        let arm = |b: usize| match self.blocks[b].term {
            Some(Term::Br(to)) if preds[b] == [head] && self.blocks[b].phis.is_empty() => Some(to),
            _ => None,
        };
        let (a, b) = (arm(yes)?, arm(no)?);
        let apart = yes != no && a == b && ![head, yes, no].contains(&a);
        (apart && preds[a].len() == 2).then_some(Diamond { cond, yes, no, join: a })
    }

    fn fuse_at(&mut self, head: usize, effects: &[Effect], preds: &mut [Vec<usize>]) -> bool {
        // An unreached head has no reached arms.
        let Some(one) = self.diamond(head, preds) else { return false };
        let Some(two) = self.diamond(one.join, preds) else { return false };
        if one.cond != two.cond || [head, one.yes, one.no].contains(&two.join) {
            return false;
        }
        let still = |b: usize| {
            self.blocks[b].body.iter().all(|&i| matches!(self.class(effects, i), Effect::Pure | Effect::Reads))
        };
        if ![one.yes, one.no, one.join, two.yes, two.no].into_iter().all(still) {
            return false;
        }
        // What stands on the first's results.
        let mut later: HashSet<V> = self.blocks[one.join].phis.iter().map(|&p| V::Inst(p)).collect();
        let needs = |i: u32, later: &HashSet<V>| {
            let mut found = false;
            for_each_operand(&self.insts[i as usize].op, |v| found |= later.contains(&v));
            found
        };
        let (mut before, mut after) = (Vec::new(), Vec::new());
        for &i in &self.blocks[one.join].body {
            if needs(i, &later) {
                later.insert(V::Inst(i));
                after.push(i);
            } else {
                before.push(i);
            }
        }
        let arms = self.blocks[two.yes].body.iter().chain(&self.blocks[two.no].body);
        if arms.chain(&self.blocks[two.join].phis).any(|&i| needs(i, &later)) {
            return false;
        }

        self.blocks[head].body.extend(before);
        self.blocks[one.join].body.clear();
        for (into, from) in [(one.yes, two.yes), (one.no, two.no)] {
            let moved = std::mem::take(&mut self.blocks[from].body);
            self.blocks[into].body.extend(moved);
            self.blocks[into].term = Some(Term::Br(two.join));
        }
        for &p in &self.blocks[two.join].phis {
            if let Op::Phi(edges) = &mut self.insts[p as usize].op {
                for (_, from) in edges {
                    *from = match *from {
                        b if b == two.yes => one.yes,
                        b if b == two.no => one.no,
                        b => b,
                    };
                }
            }
        }
        // The first's joins come from the same two arms.
        let joins = std::mem::take(&mut self.blocks[one.join].phis);
        self.blocks[two.join].phis.extend(joins);
        self.blocks[two.join].body.splice(0..0, after);
        // Reached no more.
        for b in [one.join, two.yes, two.no] {
            self.blocks[b].term = Some(Term::Br(two.join));
            preds[b].clear();
        }
        preds[two.join] = vec![one.yes, one.no];
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::check;
    use super::*;
    use crate::emit::bitcode::{Attr, Bin, Ty, pred};

    struct Kit {
        m: Module,
        t: Ty,
        b: usize,
        read: V,
        put: V,
        cond: V,
        x: V,
    }

    fn kit() -> Kit {
        let mut m = Module::default();
        let (t, void) = (m.int(32), m.void());
        let two = m.func_ty(t, vec![t, t]);
        m.ptr(two);
        let put = m.func_ty(void, vec![t]);
        m.ptr(put);
        let input = m.function("dx.op.loadInput.i32", two, Some(Attr::ReadNone), false);
        let read = m.function("dx.op.bufferLoad.i32", two, Some(Attr::ReadOnly), false);
        let put = m.function("dx.op.rawBufferStore.i32", put, Some(Attr::NoUnwind), false);
        let b = m.new_block();
        let (zero, one) = (m.i32(0), m.i32(1));
        let x = m.call(b, input, vec![zero, zero]);
        let bit = m.bin(b, Bin::And, x, one);
        let cond = m.cmp(b, pred::NE, bit, zero);
        Kit { m, t, b, read, put, cond, x }
    }

    impl Kit {
        /// One typed read at `at`, on its own branch.
        fn typed(&mut self, cond: V, at: V) -> V {
            let [yes, no, join] = [0; 3].map(|_| self.m.new_block());
            self.m.terminate(self.b, Term::CondBr(cond, yes, no));
            let (one, two) = (self.m.i32(1), self.m.i32(2));
            let a = self.m.call(yes, self.read, vec![one, at]);
            let b = self.m.call(no, self.read, vec![two, at]);
            self.m.terminate(yes, Term::Br(join));
            self.m.terminate(no, Term::Br(join));
            let p = self.m.phi(join, self.t);
            self.m.set_phi(p, vec![(a, yes), (b, no)]);
            self.b = join;
            p
        }

        fn op(&mut self, x: V, k: u32) -> V {
            let k = self.m.i32(k);
            self.m.bin(self.b, Bin::Add, x, k)
        }

        fn end(mut self, all: &[V]) -> Module {
            for &x in all {
                self.m.call(self.b, self.put, vec![x]);
            }
            self.m.terminate(self.b, Term::Ret);
            check::ssa(&self.m).unwrap();
            self.m
        }
    }

    fn branches(m: &Module) -> usize {
        let reached = m.reached();
        (0..m.blocks.len()).filter(|&b| reached[b] && matches!(m.blocks[b].term, Some(Term::CondBr(..)))).count()
    }

    fn runs(m: &Module) -> Vec<(Vec<check::Event>, bool)> {
        (0..16).map(|s| check::run(m, s)).collect()
    }

    #[test]
    fn reads_that_branch_alike_share_one_branch() {
        let mut k = kit();
        let (c, x) = (k.cond, k.x);
        let a = k.typed(c, x);
        // The next place, and work on what was read.
        let (at, half) = (k.op(x, 4), k.op(a, 9));
        let b = k.typed(c, at);
        let (at, both) = (k.op(at, 4), k.m.bin(k.b, Bin::Xor, b, half));
        let d = k.typed(c, at);
        let mut m = k.end(&[a, both, d]);
        let before = runs(&m);
        assert_eq!(branches(&m), 3);
        assert_eq!(m.typed_fuse(), 2);
        check::ssa(&m).unwrap();
        assert_eq!(branches(&m), 1);
        assert!(runs(&m) == before);
        m.write();
    }

    #[test]
    fn a_read_that_needs_the_one_before_keeps_its_branch() {
        let mut k = kit();
        let (c, x) = (k.cond, k.x);
        let a = k.typed(c, x);
        let b = k.typed(c, a);
        let at = k.op(x, 1);
        let other = {
            let zero = k.m.i32(0);
            k.m.cmp(k.b, pred::EQ, at, zero)
        };
        let d = k.typed(other, x);
        let mut m = k.end(&[a, b, d]);
        let before = runs(&m);
        assert_eq!(m.typed_fuse(), 0);
        assert_eq!(branches(&m), 3);
        assert!(runs(&m) == before);
    }

    #[test]
    fn a_store_between_keeps_them_apart() {
        let mut k = kit();
        let (c, x) = (k.cond, k.x);
        let a = k.typed(c, x);
        k.m.call(k.b, k.put, vec![x]);
        let b = k.typed(c, x);
        let mut m = k.end(&[a, b]);
        assert_eq!(m.typed_fuse(), 0);
        assert_eq!(branches(&m), 2);
    }

    /// A diamond that a loop goes round: the second one's join is its head.
    #[test]
    fn a_loop_of_them_does_what_it_did() {
        let mut k = kit();
        let (c, x, entry) = (k.cond, k.x, k.b);
        let head = k.m.new_block();
        k.m.terminate(entry, Term::Br(head));
        k.b = head;
        let (n, zero, three) = (k.m.phi(head, k.t), k.m.i32(0), k.m.i32(3));
        let at = k.m.bin(head, Bin::Add, x, n);
        let a = k.typed(c, at);
        let next = k.op(n, 1);
        let b = k.typed(c, next);
        let (sum, b_end) = (k.m.bin(k.b, Bin::Add, a, b), k.b);
        k.m.call(b_end, k.put, vec![sum]);
        let more = k.m.cmp(b_end, pred::IULT, next, three);
        let exit = k.m.new_block();
        k.m.terminate(b_end, Term::CondBr(more, head, exit));
        k.m.set_phi(n, vec![(zero, entry), (next, b_end)]);
        k.b = exit;
        let mut m = k.end(&[next]);
        let before = runs(&m);
        assert_eq!(m.typed_fuse(), 1);
        check::ssa(&m).unwrap();
        assert!(runs(&m) == before);
        m.write();
    }
}
