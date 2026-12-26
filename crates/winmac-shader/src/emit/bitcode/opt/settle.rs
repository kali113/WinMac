//! [`SETTLED`](super::SETTLED): a way to a join brings what its own branch chose, not the choice.
//!
//! A loop that a lane leaves at its own pass writes its result under the condition it then leaves by. Of
//!
//! ```text
//! for i < n { if past(i) { v = 0; break } v = x } v = 1
//! ```
//!
//! the lowering makes `v = i < n ? x : 1` at the end of a pass, branches on `i < n`, and gives that choice to the join
//! behind the loop. Whoever comes to the join from there has left, so the choice is always 1, and the module is right.
//! But another translation of the same kind was measured to come out wrong of Metal's compiler in this one place: lanes
//! that ended the loop had the `x` of their last pass, or of one they never ran, behind it (Apple family 10, macOS 27.2;
//! earlier GPL-3.0-or-later projects, see `NOTICE`). With the chosen value written on the way itself they were right.
//!
//! The lowering also counts a loop's passes and leaves it after `LOOP_LIMIT` of them: the branch is then on
//! `i < n && passes < limit`, and only one of its two ways out settles the choice. Such a branch is taken apart into one
//! for each condition.
//!
//! [`NEED`](super::NEED) does not see to either: a choice with a second reader inside the loop stays, and one by half of
//! the branch's condition is a choice still.
//!
//! Exact: a lane takes a way only where the conditions have the values its choices are settled with.

use super::super::{Const, Module, Op, Term, TypeDef, V, successors};
use super::{DEAD, NEED, opposite};

/// How many branches one module's joins may take apart, and how deep a condition is looked into.
const MOST: usize = 256;
const DEPTH: u32 = 8;

impl Module {
    /// Gives each join what its ways' own branches chose, and lets [`NEED`] and [`DEAD`] (as `passes` has them) take out
    /// what that leaves. The number of choices settled.
    pub(super) fn settle_joins(&mut self, passes: u32) -> usize {
        let mut settled = 0;
        let mut apart = 0;
        loop {
            let from = self.ways_in();
            let mut now = 0;
            let mut split = None;
            for join in (0..self.blocks.len()).filter(|&b| !from[b].is_empty()) {
                for phi in self.blocks[join].phis.clone() {
                    let Op::Phi(mut ways) = self.insts[phi as usize].op.clone() else { continue };
                    let before = now;
                    for (v, last) in ways.iter_mut() {
                        let Some((b, to)) = self.decided(&from, *last, join) else { continue };
                        let known = self.known(&from, b, to);
                        while let V::Inst(i) = *v
                            && let Op::Select(by, x, y) = self.insts[i as usize].op
                        {
                            let Some(holds) = known.iter().find_map(|&(c, is)| Some(self.agrees(by, c)? == is)) else {
                                split = split.or_else(|| self.splits(&from, (b, to), (*last, join), by));
                                break;
                            };
                            *v = if holds { x } else { y };
                            now += 1;
                        }
                    }
                    if now != before {
                        self.insts[phi as usize].op = Op::Phi(ways);
                    }
                }
            }
            settled += now;
            if let Some(split) = split.filter(|_| apart < MOST) {
                // Its two ways are settled in the next round.
                self.take_apart(split);
                apart += 1;
            } else if now == 0 {
                return settled;
            }
            if passes & DEAD != 0 {
                self.drop_dead();
            }
            if passes & NEED != 0 && self.drop_unneeded() && passes & DEAD != 0 {
                self.drop_dead();
            }
        }
    }

    /// Per block: the reached blocks that branch to it, once per edge (none: the entry, or not reached).
    fn ways_in(&self) -> Vec<Vec<usize>> {
        let reached = self.reached();
        let mut from = vec![Vec::new(); self.blocks.len()];
        for b in (0..self.blocks.len()).filter(|&b| reached[b]) {
            successors(self.blocks[b].term).iter().for_each(|&q| from[q].push(b));
        }
        from
    }

    /// The branch that decided on the way from `last` to `join`, back over blocks with one way in and one way out, and
    /// the block it goes to on that way.
    fn decided(&self, from: &[Vec<usize>], last: usize, join: usize) -> Option<(usize, usize)> {
        let (mut b, mut to) = (last, join);
        // (Ends: a round of such blocks has no way in but the entry.)
        while let (Some(Term::Br(_)), &[up], true) = (self.blocks[b].term, &from[b][..], b != 0) {
            (b, to) = (up, b);
        }
        matches!(self.blocks[b].term, Some(Term::CondBr(_, yes, no)) if yes != no).then_some((b, to))
    }

    /// The conditions that hold on the way from `b` to `to`: those of `b`'s branch, and of the branches above it that
    /// lead nowhere else.
    fn known(&self, from: &[Vec<usize>], mut b: usize, mut to: usize) -> Vec<(V, bool)> {
        let mut known = Vec::new();
        loop {
            if let Some(Term::CondBr(on, yes, no)) = self.blocks[b].term
                && yes != no
            {
                self.terms(on, to == yes, DEPTH, &mut known);
            }
            // The entry has a way in of its own.
            let (&[up], true) = (&from[b][..], b != 0) else { return known };
            (b, to) = (up, b);
        }
    }

    /// The constant `v` is, as a condition.
    fn bit(&self, v: V) -> Option<bool> {
        let V::Const(c) = v else { return None };
        match &self.consts[c as usize] {
            (ty, Const::Int(x)) if matches!(self.types[ty.0 as usize], TypeDef::Int(1)) => Some(x & 1 != 0),
            _ => None,
        }
    }

    /// `on` as two conditions that both hold (`true`) or of which one does (`false`).
    fn two(&self, on: V) -> Option<(V, V, bool)> {
        let V::Inst(i) = on else { return None };
        let Op::Select(a, x, y) = self.insts[i as usize].op else { return None };
        match (self.bit(x), self.bit(y)) {
            (None, Some(false)) => Some((a, x, true)),
            (Some(true), None) => Some((a, y, false)),
            _ => None,
        }
    }

    /// What is known where `on` is `is`: it, and what it was made of.
    fn terms(&self, on: V, is: bool, depth: u32, known: &mut Vec<(V, bool)>) {
        known.push((on, is));
        if let Some((a, b, _)) = self.two(on).filter(|t| depth > 0 && t.2 == is) {
            self.terms(a, is, depth - 1, known);
            self.terms(b, is, depth - 1, known);
        }
    }

    /// Whether `a` is `b` (`true`) or its opposite (`false`), where either can be seen: the same value, or the two
    /// comparisons of the same operands that never agree.
    fn agrees(&self, a: V, b: V) -> Option<bool> {
        if a == b {
            return Some(true);
        }
        let (V::Inst(i), V::Inst(j)) = (a, b) else { return None };
        match (&self.insts[i as usize].op, &self.insts[j as usize].op) {
            (&Op::Cmp(p, x, y), &Op::Cmp(q, z, w)) if (x, y) == (z, w) && opposite(p) == q => Some(false),
            _ => None,
        }
    }

    /// How to take the branch of `b` apart so that a choice by `by` is settled on one of the two ways it then has from
    /// there to `join`: where it goes to `to` as soon as one of two conditions says so, and one of them is `by`.
    fn splits(&self, from: &[Vec<usize>], (b, to): (usize, usize), (last, join): (usize, usize), by: V) -> Option<Split> {
        let Some(Term::CondBr(on, yes, no)) = self.blocks[b].term else { return None };
        let out = to == yes;
        let (first, second, all) = self.two(on)?;
        if all == out {
            return None;
        }
        let (first, second) = if self.agrees(by, first).is_some() {
            (first, second)
        } else if self.agrees(by, second).is_some() {
            (second, first)
        } else {
            return None;
        };
        let stay = if out { no } else { yes };
        // Nothing may stand on the way, as the second way does not come by there.
        let (mut at, mut idle) = (last, true);
        while at != b {
            idle &= self.blocks[at].phis.is_empty() && self.blocks[at].body.is_empty();
            at = from[at][0];
        }
        (idle && stay != join).then_some(Split { b, first, second, to, stay, out, last, join })
    }

    fn take_apart(&mut self, s: Split) {
        let then = self.new_block();
        let ways = |on, out_to, else_to| if s.out { Term::CondBr(on, out_to, else_to) } else { Term::CondBr(on, else_to, out_to) };
        self.blocks[s.b].term = Some(ways(s.first, s.to, then));
        self.blocks[then].term = Some(ways(s.second, s.join, s.stay));
        for phi in self.blocks[s.join].phis.clone() {
            if let Op::Phi(ways) = &mut self.insts[phi as usize].op
                && let Some(&(v, _)) = ways.iter().find(|w| w.1 == s.last)
            {
                ways.push((v, then));
            }
        }
        for phi in self.blocks[s.stay].phis.clone() {
            if let Op::Phi(ways) = &mut self.insts[phi as usize].op {
                ways.iter_mut().filter(|w| w.1 == s.b).for_each(|w| w.1 = then);
            }
        }
    }
}

/// A branch to take apart: `b` goes to `to`, and on to `join` by way of `last`, where `first` or `second` is `out`, and
/// to `stay` otherwise.
#[derive(Clone, Copy)]
struct Split {
    b: usize,
    first: V,
    second: V,
    to: usize,
    stay: usize,
    out: bool,
    last: usize,
    join: usize,
}

#[cfg(test)]
mod tests {
    use super::super::super::{Attr, Bin, Module, Op, Term, pred};
    use super::super::check;
    use super::super::{ALL, DEAD, NEED, SETTLED};

    /// How a pass of [`left_two_ways`] ends.
    #[derive(Debug, Clone, Copy, Default)]
    struct End {
        /// The last value is chosen by the opposite of the condition the pass ends on.
        turned: bool,
        /// The way out has a block of its own.
        by_block: bool,
        /// The loop also ends after 5 passes, as the lowering ends one after `LOOP_LIMIT`; `1` tests that second, `2` first.
        counted: u8,
        /// The choice is by a condition that says nothing of the way.
        other: bool,
    }

    /// `for i < n { x = load(i); if x == 3 { v = 0; break } v = x } v = 1`, then `v` is stored.
    fn left_two_ways(end: End) -> Module {
        let mut m = Module::default();
        let (i32t, void) = (m.int(32), m.void());
        let two = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(two);
        let load = m.function("dx.op.bufferLoad.i32", two, Some(Attr::ReadOnly), false);
        let store = m.function("dx.op.bufferStore.i32", two, Some(Attr::NoUnwind), false);
        let main = m.func_ty(void, vec![]);
        m.ptr(main);
        m.function("main", main, None, true);
        let [entry, pass, on, way, out] = [(); 5].map(|()| m.new_block());
        let [zero, one, three, five, seven] = [0, 1, 3, 5, 7].map(|k| m.i32(k));
        let n = m.call(entry, load, vec![seven, seven]);
        let n = m.bin(entry, Bin::And, n, seven);
        let any = m.cmp(entry, pred::NE, n, zero);
        m.terminate(entry, Term::CondBr(any, pass, out));
        let i = m.phi(pass, i32t);
        let x = m.call(pass, load, vec![zero, i]);
        let x = m.bin(pass, Bin::And, x, seven);
        let past = m.cmp(pass, pred::EQ, x, three);
        m.terminate(pass, Term::CondBr(past, out, on));
        let next = m.bin(on, Bin::Add, i, one);
        let more = m.cmp(on, pred::IULT, next, n);
        let last = if end.other {
            let odd = m.cmp(on, pred::IUGT, x, five);
            m.select(on, odd, x, one)
        } else if end.turned {
            let done = m.cmp(on, pred::IUGE, next, n);
            m.select(on, done, one, x)
        } else {
            m.select(on, more, x, one)
        };
        let below = m.cmp(on, pred::IULT, next, five);
        let no = m.bool(false);
        let again = match end.counted {
            0 => more,
            1 => m.select(on, more, below, no),
            _ => m.select(on, below, more, no),
        };
        m.terminate(on, Term::CondBr(again, pass, if end.by_block { way } else { out }));
        m.terminate(way, Term::Br(out));
        m.set_phi(i, vec![(zero, entry), (next, on)]);
        let v = m.phi(out, i32t);
        m.set_phi(v, vec![(one, entry), (zero, pass), (last, if end.by_block { way } else { on })]);
        m.call(out, store, vec![zero, v]);
        m.terminate(out, Term::Ret);
        m
    }

    fn runs(m: &Module) -> Vec<(Vec<check::Event>, bool)> {
        (0..200).map(|seed| check::run(m, seed * 2 + 1 | check::SMALL * (seed % 2))).collect()
    }

    fn choices(m: &Module) -> usize {
        // (Not the conditions made of two.)
        let live = m.live();
        (0..m.insts.len()).filter(|&i| live[i] && matches!(m.insts[i].op, Op::Select(_, _, y) if m.bit(y).is_none())).count()
    }

    fn ends() -> impl Iterator<Item = End> {
        (0..12u8).map(|n| End { turned: n & 1 != 0, by_block: n & 2 != 0, counted: n >> 2, other: false })
    }

    /// Every way out brings a value, not a choice, and the program does what it did: by itself, and behind the other
    /// passes, which leave the choice where the loop also counts.
    #[test]
    fn a_way_out_of_a_loop_brings_what_was_chosen() {
        let mut took = std::collections::HashSet::new();
        for end in ends() {
            let mut m = left_two_ways(end);
            let want = runs(&m);
            took.extend(want.iter().map(|r| r.0.clone()));
            // (Taken apart, the branch gives the join two ways, each settled.)
            assert_eq!(m.settle_joins(0), if end.counted == 0 { 1 } else { 2 }, "{end:?}");
            assert_eq!((choices(&m), check::ssa(&m)), (0, Ok(())), "{end:?}");
            assert!(runs(&m) == want, "{end:?}");

            let mut m = left_two_ways(end);
            m.optimise(ALL);
            assert_eq!((ALL & NEED, choices(&m)), (NEED, usize::from(end.counted != 0)), "{end:?}");
            m.optimise(ALL | SETTLED);
            assert_eq!((choices(&m), check::ssa(&m)), (0, Ok(())), "{end:?}");
            assert!(runs(&m) == want, "{end:?}");
        }
        assert!(took.len() > 5, "the inputs take more than one way: {}", took.len());
    }

    /// A choice by another condition stays, and so does the branch.
    #[test]
    fn other_joins_are_left_alone() {
        for end in ends() {
            let mut m = left_two_ways(End { other: true, ..end });
            let (want, shape) = (runs(&m), m.written_shape());
            assert_eq!(m.settle_joins(0), 0, "{end:?}");
            assert_eq!(m.written_shape(), shape, "{end:?}");
            m.optimise(DEAD | SETTLED);
            assert_eq!(choices(&m), 1);
            assert!(runs(&m) == want, "{end:?}");
        }
    }
}
