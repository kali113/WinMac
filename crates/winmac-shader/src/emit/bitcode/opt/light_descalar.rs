//! Mac (`WINMAC_LIGHT_DESCALAR=1`, `emit::Options::light_descalar`): in a
//! compute program's loop over a mask of lights that the whole wave walks
//! together, each lane takes its own next light instead.
//!
//! The loop as programs write it, with `mine` the lane's mask:
//!
//! ```text
//! rem = <union of the lanes' masks>;
//! while (...) {
//!     all  = waveReadLaneFirst(rem);
//!     bit  = 1 << firstbitlow(all);
//!     if (bit & mine) body(firstbitlow(all));
//!     rem  = all ^ bit;
//! }
//! ```
//!
//! and afterwards, with `cur` starting as `mine`:
//!
//! ```text
//!     avail = all & cur;
//!     if (avail) body(firstbitlow(avail));
//!     cur = avail & (avail - 1);
//! ```
//!
//! Exact: `all` loses its lowest bit each round and a lane its own lowest
//! bit of `cur`, which is never below it, so `cur` stays inside `all` and a
//! lane runs the body for the same lights, each once, in the same ascending
//! order. The loop runs as often as before. Only where the body has nothing
//! another lane could see or be seen by: no write, atomic, barrier, wave or
//! quad operation, derivative, discard or implicit-level sample, no handle
//! picked by a changing index that is not marked as differing between
//! lanes, and no read of the loop's own `rem`, `all`, `bit` or counters.
//! Only where the loop has one way out, taken when `rem` is empty and not
//! before: a loop that a count could cut short gives a lane those of its
//! lights that are among the first of the wave's. (The lowering ends every
//! loop after so many rounds that 32 lights never come to it.) And of what the body
//! makes, only the totals each round ends with are read after the loop: what
//! the last round started from depends on when a lane had its lights.
//! (`rem` starting empty for a lane that has lights is not told apart: such
//! a program would light with lamp -1.)
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use std::collections::HashSet;

use super::super::{Bin, Cast, Inst, Module, Op, Term, V, for_each_operand, pred, successors};
use super::{Effect, map_operands};

/// One round of a loop: where it starts, comes from and ends, and the mask
/// it leaves for the next.
struct Round {
    head: usize,
    before: usize,
    latch: usize,
    next: V,
}

struct Loop {
    head: usize,
    before: usize,
    body: usize,
    latch: usize,
    inside: HashSet<usize>,
    mine: V,
    all: V,
    pick: V,
    and: u32,
}

impl Module {
    /// The operands of `v` where it is the call of `name` with opcode `code`.
    fn call_of(&self, v: V, name: &str, code: i64) -> Option<&[V]> {
        let V::Inst(i) = v else { return None };
        match &self.insts[i as usize].op {
            Op::Call(f, args)
                if self.funcs[*f as usize].name == name
                    && args.first().and_then(|&a| self.int_value(a)) == Some(code) =>
            {
                Some(args)
            }
            _ => None,
        }
    }

    /// Whether `v` is the lowering's own limit on a loop's rounds
    /// (`LOOP_LIMIT`), or another that a walk over 32 bits, one bit gone a
    /// round, never comes to: `count + 1 < k`, `count` from 0 by 1 a round.
    fn rounds_left(&self, v: V, r: &Round) -> bool {
        let Some(&Op::Cmp(pred::IULT, count, k)) = self.lamp_op(v) else {
            return false;
        };
        let Some(&Op::Bin(Bin::Add, x, one)) = self.lamp_op(count) else {
            return false;
        };
        let x = match (self.int_value(x), self.int_value(one)) {
            (_, Some(1)) => x,
            (Some(1), _) => one,
            _ => return false,
        };
        let Some(Op::Phi(edges)) = self.lamp_op(x) else {
            return false;
        };
        self.int_value(k).is_some_and(|k| k > 40)
            && matches!(x, V::Inst(i) if self.blocks[r.head].phis.contains(&i))
            && edges.len() == 2
            && edges.iter().all(|&(v, from)| {
                (from == r.before && self.int_value(v) == Some(0)) || (from == r.latch && v == count)
            })
    }

    /// What `v` is where the round's `next` is zero (`zero`) or is not, if
    /// that alone decides it: 0, or not 0. `depth` bounds the walk.
    fn lamp_decided(&self, v: V, r: &Round, zero: bool, depth: u8) -> Option<bool> {
        if let Some(k) = self.int_value(v) {
            return Some(k != 0);
        }
        if v == r.next {
            return Some(!zero);
        }
        if depth == 0 {
            return None;
        }
        if self.rounds_left(v, r) {
            return Some(true);
        }
        let of = |v| self.lamp_decided(v, r, zero, depth - 1);
        match *self.lamp_op(v)? {
            Op::Cmp(p, a, b) => {
                let (x, zero_first) = match (self.int_value(a), self.int_value(b)) {
                    (_, Some(0)) => (a, false),
                    (Some(0), _) => (b, true),
                    _ => return None,
                };
                match p {
                    pred::NE => of(x),
                    pred::IUGT if !zero_first => of(x),
                    pred::IULT if zero_first => of(x),
                    pred::EQ => of(x).map(|on| !on),
                    pred::IULE if !zero_first => of(x).map(|on| !on),
                    pred::IUGE if zero_first => of(x).map(|on| !on),
                    _ => None,
                }
            }
            // Both keep whether a value is zero.
            Op::Cast(Cast::ZExt | Cast::SExt, x) => of(x),
            Op::Select(c, t, f) => of(if of(c)? { t } else { f }),
            _ => None,
        }
    }

    fn lamp_op(&self, v: V) -> Option<&Op> {
        match v {
            V::Inst(i) => Some(&self.insts[i as usize].op),
            _ => None,
        }
    }

    /// Whether lanes with different lights may run `i` together.
    fn lane_own(&self, i: u32) -> bool {
        match &self.insts[i as usize].op {
            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => false,
            Op::Call(f, args) => {
                let name = self.funcs[*f as usize].name.to_ascii_lowercase();
                let arg = |k: usize| args.get(k).and_then(|&a| self.int_value(a));
                // Where the handle's index and its mark for differing
                // between lanes are.
                let handle = match name.as_str() {
                    "dx.op.createhandle" => Some((3, 4)),
                    "dx.op.createhandlefrombinding" => Some((2, 3)),
                    "dx.op.createhandlefromheap" => Some((1, 3)),
                    _ => None,
                };
                if let Some((index, mark)) = handle {
                    return arg(index).is_some() || arg(mark).is_some_and(|m| m != 0);
                }
                let barred = [
                    "wave", "quad", "store", "atomic", "barrier", "deriv", "calculatelod",
                    "discard", "eval", "coverage", "rendertarget", "updatecounter",
                ];
                let explicit = [
                    "dx.op.samplelevel.",
                    "dx.op.samplecmplevelzero.",
                    "dx.op.samplegrad.",
                ];
                !barred.iter().any(|b| name.contains(b))
                    && (!name.contains("sample") || explicit.iter().any(|s| name.starts_with(s)))
                    // `dx.op.unary` 83 to 86: derivatives.
                    && !(name.starts_with("dx.op.unary.") && matches!(arg(0), Some(83..=86)))
            }
            _ => true,
        }
    }

    /// Runs the pass; whether it rewrote a loop. Compute programs only.
    pub(crate) fn light_descalar(&mut self) -> bool {
        let n_blocks = self.blocks.len();
        if n_blocks < 4 {
            return false;
        }
        let tree = self.dominator_tree();
        let mut reached = vec![false; n_blocks];
        for &b in &tree.order {
            reached[b] = true;
        }
        let mut parent = vec![0usize; n_blocks];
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
        let mut block_of = vec![usize::MAX; self.insts.len()];
        for &b in &tree.order {
            for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                block_of[i as usize] = b;
            }
        }
        let at = |v: V| match v {
            V::Inst(i) => block_of[i as usize],
            _ => 0,
        };

        let mut loops = Vec::new();
        'head: for &head in &tree.order {
            let Some(Term::CondBr(cond, body, skip)) = self.blocks[head].term else {
                continue;
            };
            let Some(&Op::Cmp(pred::NE, a, b)) = self.lamp_op(cond) else {
                continue;
            };
            let and = if self.int_value(b) == Some(0) {
                a
            } else if self.int_value(a) == Some(0) {
                b
            } else {
                continue;
            };
            let Some(&Op::Bin(Bin::And, a, b)) = self.lamp_op(and) else {
                continue;
            };
            let shl = |v: V| match self.lamp_op(v) {
                Some(&Op::Bin(Bin::Shl, one, by)) if self.int_value(one) == Some(1) => Some(by),
                _ => None,
            };
            let Some((bit, mut by, mine)) =
                shl(a).map(|s| (a, s, b)).or_else(|| shl(b).map(|s| (b, s, a)))
            else {
                continue;
            };
            for _ in 0..3 {
                match self.lamp_op(by) {
                    Some(&Op::Bin(Bin::And, x, m)) if self.int_value(m) == Some(31) => by = x,
                    Some(&Op::Bin(Bin::And, m, x)) if self.int_value(m) == Some(31) => by = x,
                    _ => break,
                }
            }
            let pick = by;
            // `unaryBits` 32: the lowest bit that is set.
            let Some(&[_, all]) = self.call_of(pick, "dx.op.unaryBits.i32", 32) else {
                continue;
            };
            let Some(&[_, rem]) = self.call_of(all, "dx.op.waveReadLaneFirst.i32", 118) else {
                continue;
            };
            let Some(Op::Phi(edges)) = self.lamp_op(rem) else {
                continue;
            };
            if at(rem) != head || edges.len() != 2 {
                continue;
            }
            let (Some(&(_, before)), Some(&(next, latch))) = (
                edges.iter().find(|&&(_, p)| !dominates(head, p)),
                edges.iter().find(|&&(_, p)| dominates(head, p)),
            ) else {
                continue;
            };
            if !matches!(self.lamp_op(next), Some(&Op::Bin(Bin::Xor, x, y))
                if (x, y) == (bit, all) || (x, y) == (all, bit))
            {
                continue;
            }
            let meet = at(next);
            if meet == head
                || meet == usize::MAX
                || !self.blocks[skip].body.is_empty()
                || !matches!(self.blocks[skip].term, Some(Term::Br(to)) if to == meet)
                || at(mine) == head
                || !dominates(at(mine), head)
                || [cond, and, bit, pick, all].iter().any(|&v| at(v) != head)
            {
                continue;
            }
            let mut inside = HashSet::new();
            let mut stack = vec![body];
            while let Some(b) = stack.pop() {
                if b == meet || !inside.insert(b) {
                    continue;
                }
                if b == head || b == latch || !dominates(body, b) {
                    continue 'head;
                }
                stack.extend(successors(self.blocks[b].term).iter());
            }
            if inside.is_empty() {
                continue;
            }
            // The test is the branch's alone.
            for &b in &tree.order {
                for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                    let mut bad = false;
                    for_each_operand(&self.insts[i as usize].op, |v| {
                        bad |= (v == cond || v == and) && V::Inst(i) != cond;
                    });
                    if bad {
                        continue 'head;
                    }
                }
                if b != head
                    && matches!(self.blocks[b].term, Some(Term::CondBr(c, ..)) if c == cond)
                {
                    continue 'head;
                }
            }
            // The whole loop: what reaches the latch without the header.
            let mut all_of = HashSet::from([head]);
            let mut stack: Vec<usize> = tree.preds[head]
                .iter()
                .copied()
                .filter(|&p| dominates(head, p))
                .collect();
            while let Some(b) = stack.pop() {
                if all_of.insert(b) {
                    stack.extend(&tree.preds[b]);
                }
            }
            // One way out, taken when the mask is empty and only then.
            let mut ways = all_of.iter().filter_map(|&b| match self.blocks[b].term {
                Some(Term::CondBr(c, t, f)) if t != f => {
                    match (all_of.contains(&t), all_of.contains(&f)) {
                        (true, true) => None,
                        (stays, on) => Some((b, c, stays != on, stays)),
                    }
                }
                term => successors(term)
                    .iter()
                    .any(|s| !all_of.contains(s))
                    .then_some((b, cond, false, false)),
            });
            let (Some((out, c, true, stays)), None) = (ways.next(), ways.next()) else {
                continue;
            };
            let r = Round { head, before, latch, next };
            if !inside.is_subset(&all_of)
                || inside.contains(&out)
                || !dominates(out, latch)
                || self.lamp_decided(c, &r, true, 6) != Some(!stays)
                || self.lamp_decided(c, &r, false, 6) != Some(stays)
            {
                continue;
            }
            let mut round: Vec<usize> = all_of.iter().copied().collect();
            round.sort_unstable();
            // What differs from one round to the next: the mask, wave
            // results, and every register of the loop that a round without
            // the body changes (a counter); then all that is made of those.
            let effects = self.effects();
            let mut varies = HashSet::from([rem]);
            for &p in &self.blocks[head].phis {
                if let Op::Phi(edges) = &self.insts[p as usize].op
                    && edges.iter().any(|&(v, from)| {
                        from == latch && !self.register_kept(v, V::Inst(p), meet, skip, &block_of, 0)
                    })
                {
                    varies.insert(V::Inst(p));
                }
            }
            // What the body makes, and the registers that carry it on.
            let mut made: HashSet<V> = HashSet::new();
            for &b in &inside {
                for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                    made.insert(V::Inst(i));
                }
            }
            loop {
                let size = (varies.len(), made.len());
                for &b in round.iter().filter(|b| !inside.contains(b)) {
                    let blk = &self.blocks[b];
                    for &i in blk.phis.iter().chain(&blk.body) {
                        let op = &self.insts[i as usize].op;
                        let phi = matches!(op, Op::Phi(_));
                        let wave = matches!(op, Op::Call(f, _)
                            if effects[*f as usize] == Effect::Lanes);
                        let (mut v_in, mut m_in) = (wave, false);
                        for_each_operand(op, |v| {
                            v_in |= varies.contains(&v);
                            m_in |= made.contains(&v);
                        });
                        // A register's own join does not make it vary.
                        if v_in && !(phi && b != head) {
                            varies.insert(V::Inst(i));
                        }
                        if m_in && phi {
                            made.insert(V::Inst(i));
                        }
                    }
                }
                if size == (varies.len(), made.len()) {
                    break;
                }
            }
            // Outside the body, nothing with an effect, and nothing may look
            // at what the body made: a lane now makes it in an earlier round.
            for &b in round.iter().filter(|b| !inside.contains(b)) {
                let blk = &self.blocks[b];
                for &i in &blk.body {
                    // A write here could be of memory the body reads.
                    let mut bad = self.has_effect(&effects, i);
                    // The state of a ray query is what the body last did to it.
                    if let Op::Call(f, _) = &self.insts[i as usize].op {
                        bad |= self.funcs[*f as usize].name.to_ascii_lowercase().contains("rayquery");
                    }
                    for_each_operand(&self.insts[i as usize].op, |v| bad |= made.contains(&v));
                    if bad {
                        continue 'head;
                    }
                }
                if matches!(blk.term, Some(Term::CondBr(c, ..)) if made.contains(&c)) {
                    continue 'head;
                }
            }
            for &b in &inside {
                for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                    let mut own = self.lane_own(i);
                    for_each_operand(&self.insts[i as usize].op, |v| {
                        own &= v == pick || !varies.contains(&v);
                    });
                    // A join at the body's entry reads before `pick` is made.
                    if b == body && self.blocks[b].phis.contains(&i) {
                        for_each_operand(&self.insts[i as usize].op, |v| own &= v != pick);
                    }
                    if !own {
                        continue 'head;
                    }
                }
            }
            // What the body hands to the join must not vary either, and only
            // a total may take it on: a register that is as it was where the
            // body did not run, and that the next round starts from. Any
            // other would end with what the last round alone left in it.
            let read: HashSet<V> = {
                let mut read = HashSet::new();
                for &b in &tree.order {
                    for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                        for_each_operand(&self.insts[i as usize].op, |v| {
                            read.insert(v);
                        });
                    }
                    if let Some(Term::CondBr(c, ..)) = self.blocks[b].term {
                        read.insert(c);
                    }
                }
                read
            };
            let mut totals: HashSet<V> = HashSet::new();
            for &p in &self.blocks[meet].phis {
                let Op::Phi(edges) = &self.insts[p as usize].op else {
                    continue;
                };
                if !read.contains(&V::Inst(p)) {
                    continue;
                }
                let Some(&(old, _)) = edges.iter().find(|&&(_, from)| from == skip) else {
                    continue 'head;
                };
                if edges.iter().all(|&(v, _)| v == old) {
                    continue;
                }
                let total = matches!(old, V::Inst(h) if self.blocks[head].phis.contains(&h)
                    && matches!(&self.insts[h as usize].op, Op::Phi(e)
                        if e.iter().any(|&(v, from)| from == latch && v == V::Inst(p))));
                if !total
                    || edges
                        .iter()
                        .any(|&(v, from)| inside.contains(&from) && varies.contains(&v))
                {
                    continue 'head;
                }
                totals.insert(V::Inst(p));
            }
            // After the loop only those may be read: any other register that
            // carries what the body made holds what it was at some round.
            for &b in tree.order.iter().filter(|b| !all_of.contains(b)) {
                let blk = &self.blocks[b];
                for &i in blk.phis.iter().chain(&blk.body) {
                    let mut bad = false;
                    for_each_operand(&self.insts[i as usize].op, |v| {
                        bad |= made.contains(&v) && !totals.contains(&v);
                    });
                    if bad {
                        continue 'head;
                    }
                }
                if matches!(blk.term, Some(Term::CondBr(c, ..))
                    if made.contains(&c) && !totals.contains(&c))
                {
                    continue 'head;
                }
            }
            let V::Inst(and) = and else { continue };
            loops.push(Loop {
                head,
                before,
                body,
                latch,
                inside,
                mine,
                all,
                pick,
                and,
            });
        }

        let found = !loops.is_empty();
        for l in loops {
            let V::Inst(pick) = l.pick else { continue };
            let ty = self.insts[l.and as usize].ty;
            let ones = self.i32(u32::MAX);
            let avail = V::Inst(l.and);
            let less = self.push_inst(ty, Op::Bin(Bin::Add, avail, ones));
            let next = self.push_inst(ty, Op::Bin(Bin::And, avail, V::Inst(less)));
            self.blocks[l.latch].body.extend([less, next]);
            let cur = self.push_inst(
                ty,
                Op::Phi(vec![(l.mine, l.before), (V::Inst(next), l.latch)]),
            );
            self.blocks[l.head].phis.push(cur);
            self.insts[l.and as usize].op = Op::Bin(Bin::And, l.all, V::Inst(cur));
            let mut own = self.insts[pick as usize].clone();
            map_operands(&mut own.op, |v| if v == l.all { avail } else { v });
            let k = self.insts.len() as u32;
            self.insts.push(own);
            for &b in &l.inside {
                for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                    map_operands(&mut self.insts[i as usize].op, |v| {
                        if v == l.pick { V::Inst(k) } else { v }
                    });
                }
                if let Some(Term::CondBr(c, t, f)) = self.blocks[b].term
                    && c == l.pick
                {
                    self.blocks[b].term = Some(Term::CondBr(V::Inst(k), t, f));
                }
            }
            self.blocks[l.body].body.insert(0, k);
        }
        found
    }

    /// Whether `v` is the register `old` as it was wherever the body did
    /// not run (`skip` into `meet`).
    fn register_kept(&self, v: V, old: V, meet: usize, skip: usize, block_of: &[usize], depth: u8) -> bool {
        if v == old {
            return true;
        }
        let V::Inst(i) = v else { return false };
        let Op::Phi(edges) = &self.insts[i as usize].op else {
            return false;
        };
        let at_meet = block_of[i as usize] == meet;
        depth < 8
            && edges
                .iter()
                .filter(|&&(_, from)| !at_meet || from == skip)
                .all(|&(v, _)| self.register_kept(v, old, meet, skip, block_of, depth + 1))
    }

    fn push_inst(&mut self, ty: super::super::Ty, op: Op) -> u32 {
        let id = self.insts.len() as u32;
        self.insts.push(Inst { ty, op });
        id
    }
}

#[cfg(test)]
mod tests {
    use super::super::check;
    use super::super::group::{Did, Group};
    use super::*;
    use crate::emit::bitcode::Attr;

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Body {
        Pure,
        Stores,
        Wave,
        Heap { differs: bool },
        ReadsAll,
        /// A count of rounds that the body reads.
        ReadsCount,
        /// The meeting point acts on the total so far.
        Watched,
        /// A register that each round starts over, stored after the loop.
        LastOnly,
        /// The loop also ends after three rounds.
        CutOff,
        /// The loop also ends once the lane's total is large.
        Enough,
        /// The body can leave the loop.
        Leaves,
        /// Stores the total the last round started from.
        ReadsBefore,
        /// The same through a register of its own.
        KeepsBefore,
        /// The loop's test the other way round, through a word.
        Inverted,
    }

    /// The loop over two words of one program, its result stored after it.
    fn program(kind: Body) -> (Module, usize, usize) {
        let mut m = Module::default();
        let (void, i32t) = (m.void(), m.int(32));
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let ty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(ty);
        let source = m.function("dx.op.threadId.i32", ty, Some(Attr::ReadNone), false);
        let wave = m.function("dx.op.waveReadLaneFirst.i32", ty, Some(Attr::NoUnwind), false);
        let lowest = m.function("dx.op.unaryBits.i32", ty, Some(Attr::ReadNone), false);
        let ty = m.func_ty(i32t, vec![i32t, i32t, i32t, i32t]);
        m.ptr(ty);
        let heap = m.function("dx.op.createHandleFromHeap", ty, Some(Attr::ReadNone), false);
        let ty = m.func_ty(void, vec![i32t, i32t]);
        m.ptr(ty);
        let store = m.function("dx.op.bufferStore.i32", ty, None, false);
        let (b0, head, body, skip, meet, exit) = (
            m.new_block(),
            m.new_block(),
            m.new_block(),
            m.new_block(),
            m.new_block(),
            m.new_block(),
        );
        let (zero, one, mask) = (m.i32(0), m.i32(1), m.i32(31));
        let (code, first, low) = (m.i32(93), m.i32(118), m.i32(32));
        let mine = m.call(b0, source, vec![code, zero]);
        let union = m.call(b0, source, vec![code, one]);
        m.terminate(b0, Term::Br(head));
        let rem = m.phi(head, i32t);
        let total = m.phi(head, i32t);
        let count = m.phi(head, i32t);
        let all = m.call(head, wave, vec![first, rem]);
        let pick = m.call(head, lowest, vec![low, all]);
        let at = m.bin(head, Bin::And, pick, mask);
        let bit = m.bin(head, Bin::Shl, one, at);
        let and = m.bin(head, Bin::And, bit, mine);
        let some = m.cmp(head, pred::NE, and, zero);
        let mut from = meet;
        m.terminate(head, Term::CondBr(some, body, skip));
        // Order matters to the sum: times three, plus the light.
        let three = m.i32(3);
        let tripled = m.bin(body, Bin::Mul, total, three);
        let mut light = pick;
        match kind {
            Body::Pure => {}
            Body::Stores => drop(m.call(body, store, vec![zero, pick])),
            Body::Wave => light = m.call(body, wave, vec![first, pick]),
            Body::Heap { differs } => {
                let code = m.i32(218);
                let mark = m.i32(u32::from(differs));
                light = m.call(body, heap, vec![code, pick, zero, mark]);
            }
            Body::ReadsAll => light = m.bin(body, Bin::Add, pick, all),
            Body::ReadsCount => light = m.bin(body, Bin::Add, pick, count),
            _ => {}
        }
        let added = m.bin(body, Bin::Add, tripled, light);
        if kind == Body::Leaves {
            let much = m.i32(1000);
            let full = m.cmp(body, pred::IUGT, added, much);
            let gone = m.new_block();
            m.call(gone, store, vec![one, added]);
            m.terminate(gone, Term::Ret);
            m.terminate(body, Term::CondBr(full, gone, meet));
        } else {
            m.terminate(body, Term::Br(meet));
        }
        m.terminate(skip, Term::Br(meet));
        let sum = m.phi(meet, i32t);
        if kind == Body::Watched {
            m.call(meet, store, vec![zero, sum]);
        }
        if kind == Body::LastOnly {
            let last = m.phi(meet, i32t);
            m.set_phi(last, vec![(added, body), (zero, skip)]);
            m.call(exit, store, vec![zero, last]);
        }
        let counted = m.bin(meet, Bin::Add, count, one);
        let next = m.bin(meet, Bin::Xor, bit, all);
        let more = m.cmp(meet, pred::NE, next, zero);
        match kind {
            Body::CutOff | Body::Enough => {
                let also = m.new_block();
                m.terminate(meet, Term::CondBr(more, also, exit));
                let (value, limit) = if kind == Body::CutOff { (counted, three) } else { (sum, m.i32(1000)) };
                let go_on = m.cmp(also, pred::IULT, value, limit);
                m.terminate(also, Term::CondBr(go_on, head, exit));
                from = also;
            }
            Body::Inverted => {
                let word = m.cast(meet, Cast::ZExt, more, i32t);
                let done = m.cmp(meet, pred::EQ, word, zero);
                m.terminate(meet, Term::CondBr(done, exit, head));
            }
            _ => m.terminate(meet, Term::CondBr(more, head, exit)),
        }
        m.set_phi(sum, vec![(added, body), (total, skip)]);
        m.set_phi(rem, vec![(union, b0), (next, from)]);
        m.set_phi(total, vec![(zero, b0), (sum, from)]);
        m.set_phi(count, vec![(zero, b0), (counted, from)]);
        let end = match kind {
            Body::ReadsBefore => total,
            Body::KeepsBefore => {
                let earlier = m.phi(head, i32t);
                m.set_phi(earlier, vec![(zero, b0), (total, from)]);
                earlier
            }
            _ => sum,
        };
        m.call(exit, store, vec![one, end]);
        m.terminate(exit, Term::Ret);
        (m, head, body)
    }

    /// One lane of [`program`] run for real: `union` is what the wave
    /// walks (the other lanes' lights only show in it), and a lane reads
    /// the first lane's value as its own. The sum it stores.
    fn lane(m: &Module, mine: u32, union: u32) -> (u32, usize) {
        let mut vals = vec![0u32; m.insts.len()];
        let (mut b, mut from, mut stored, mut rounds) = (0usize, 0usize, 0, 0);
        let get = |vals: &[u32], v: V| match v {
            V::Inst(i) => vals[i as usize],
            v => m.int_value(v).unwrap() as u32,
        };
        loop {
            let joins: Vec<(u32, u32)> = m.blocks[b]
                .phis
                .iter()
                .map(|&p| {
                    let Op::Phi(edges) = &m.insts[p as usize].op else {
                        unreachable!()
                    };
                    let &(v, _) = edges.iter().find(|&&(_, f)| f == from).unwrap();
                    (p, get(&vals, v))
                })
                .collect();
            for (p, v) in joins {
                vals[p as usize] = v;
            }
            for &i in &m.blocks[b].body {
                vals[i as usize] = match &m.insts[i as usize].op {
                    Op::Bin(op, a, c) => {
                        let (a, c) = (get(&vals, *a), get(&vals, *c));
                        match op {
                            Bin::And => a & c,
                            Bin::Xor => a ^ c,
                            Bin::Shl => a.wrapping_shl(c),
                            Bin::Add => a.wrapping_add(c),
                            Bin::Mul => a.wrapping_mul(c),
                            _ => unreachable!(),
                        }
                    }
                    Op::Cmp(p, a, c) => {
                        let (a, c) = (get(&vals, *a), get(&vals, *c));
                        u32::from(match *p {
                            pred::NE => a != c,
                            pred::EQ => a == c,
                            pred::IUGT => a > c,
                            pred::IULT => a < c,
                            _ => unreachable!(),
                        })
                    }
                    Op::Cast(_, a) => get(&vals, *a),
                    Op::Call(f, args) => match m.funcs[*f as usize].name.as_str() {
                        "dx.op.threadId.i32" if get(&vals, args[1]) == 0 => mine,
                        "dx.op.threadId.i32" => union,
                        "dx.op.waveReadLaneFirst.i32" => get(&vals, args[1]),
                        "dx.op.unaryBits.i32" => get(&vals, args[1]).trailing_zeros(),
                        _ => {
                            stored = get(&vals, args[1]);
                            0
                        }
                    },
                    _ => unreachable!(),
                };
            }
            from = b;
            b = match m.blocks[b].term {
                Some(Term::Br(to)) => to,
                Some(Term::CondBr(c, t, f)) => {
                    if get(&vals, c) != 0 {
                        t
                    } else {
                        f
                    }
                }
                _ => return (stored, rounds),
            };
            rounds += 1;
        }
    }

    /// A lane's lights and the wave's: ones that hold all the lane's, only
    /// some, and none.
    fn masks() -> Vec<(u32, u32)> {
        (0..4000u32)
            .map(|k| {
                let a = k.wrapping_mul(0x9E37_79B9);
                let b = k.wrapping_mul(0x85EB_CA6B).rotate_left(k % 31);
                match k % 3 {
                    0 => (a, a | b),
                    1 => (a & b, b),
                    _ => (a, b),
                }
            })
            .filter(|&(_, union)| union != 0)
            .chain([(0, 0)])
            .collect()
    }

    #[test]
    fn each_lane_takes_its_own_lights_in_the_same_order() {
        let (mut m, head, body) = program(Body::Pure);
        let masks = masks();
        let sums = |m: &Module| -> Vec<(u32, usize)> {
            masks.iter().map(|&(mine, union)| lane(m, mine, union)).collect()
        };
        let before = sums(&m);
        assert!(m.light_descalar());
        check::ssa(&m).unwrap();
        assert_eq!(m.blocks[head].phis.len(), 4);
        // The body picks from the lane's own bits.
        assert!(matches!(m.insts[m.blocks[body].body[0] as usize].op, Op::Call(..)));
        // The same sums in the same number of rounds.
        assert_eq!(sums(&m), before);
        m.write();
        // The rewritten loop no longer has the form.
        assert!(!m.light_descalar());
    }

    #[test]
    fn a_body_that_lanes_share_stays() {
        for kind in [
            Body::Stores,
            Body::Wave,
            Body::Heap { differs: false },
            Body::ReadsAll,
            Body::ReadsCount,
            Body::Watched,
            Body::LastOnly,
            Body::CutOff,
            Body::Enough,
            Body::Leaves,
            Body::ReadsBefore,
            Body::KeepsBefore,
        ] {
            let (mut m, ..) = program(kind);
            let before = m.write();
            assert!(!m.light_descalar(), "{kind:?}");
            assert!(m.write() == before);
        }
        let (mut m, ..) = program(Body::Heap { differs: true });
        assert!(m.light_descalar());
    }

    /// A loop whose test is written another way is the same loop.
    #[test]
    fn a_loop_whose_test_is_the_other_way_round() {
        let (mut m, ..) = program(Body::Inverted);
        let sums = |m: &Module| -> Vec<(u32, usize)> {
            masks().iter().map(|&(mine, union)| lane(m, mine, union)).collect()
        };
        let before = sums(&m);
        assert!(m.light_descalar());
        check::ssa(&m).unwrap();
        assert_eq!(sums(&m), before);
    }

    /// A whole wave of 32 lanes with different lamps, run together: every
    /// lane stores what it did.
    #[test]
    fn a_wave_of_lanes_stores_what_it_did() {
        for kind in [Body::Pure, Body::Inverted] {
            let (mut m, head, _) = program(kind);
            let i32t = m.int(32);
            let i8t = m.int(8);
            let ty = m.func_ty(i32t, vec![i32t, i32t, i8t]);
            m.ptr(ty);
            let or = m.function("dx.op.waveActiveBit.i32", ty, Some(Attr::NoUnwind), false);
            // The lane's lamps, spread over the word, and all the wave's.
            let rem = m.blocks[head].phis[0];
            let mine = V::Inst(m.blocks[0].body[0]);
            let spread = m.i32(0x0808_1041);
            let own = m.bin(0, Bin::Mul, mine, spread);
            let (code, op) = (m.i32(120), m.i8(1));
            let union = m.call(0, or, vec![code, own, op]);
            for &i in &m.blocks[head].body.clone() {
                map_operands(&mut m.insts[i as usize].op, |v| if v == mine { own } else { v });
            }
            let Op::Phi(edges) = &mut m.insts[rem as usize].op else { unreachable!() };
            edges[0].0 = union;
            check::ssa(&m).unwrap();
            let run = |m: &Module| -> Vec<Did> {
                // (What it did, not how much work that was.)
                (0..24).map(|seed| Did { ran: 0, reads: 0, ..Group::run(m, seed, [32, 1, 1], false) }).collect()
            };
            let before = run(&m);
            assert!(before.iter().all(|d| d.fault.is_none() && !d.cut));
            assert!(before.iter().any(|d| d.threads[1] != d.threads[2]));
            // As a translation with every switch runs them.
            m.first_lane(Some([32, 1, 1]));
            m.typed_fuse();
            assert!(m.light_descalar());
            assert!(run(&m) == before, "{kind:?}");
            m.lazy_mat_sink(1);
            m.remat_ro(false);
            m.remat_cheap_from(1);
            assert!(run(&m) == before, "{kind:?}");
        }
    }

    /// A lamp loop as console code writes it, translated: `v1` the lane's
    /// lamps, `v6` the wave's left, `v2` the total.
    #[test]
    fn a_console_lamp_loop_is_found_in_its_translation() {
        // The wave branches back on SCC, or each lane on its own mask.
        for by_lane in [false, true] {
            console_lamp_loop(by_lane);
        }
    }

    fn console_lamp_loop(by_lane: bool) {
        use crate::emit::halves_local_tests::{PROLOGUE, V16_IS_32_TIMES_V0, native, sop1, store, vop1, vop2};
        use crate::emit::lower;
        use crate::emit::shader::{CleanScope, LightDescalarScope};
        use crate::{gfx10, io, ir, resource, structure};

        const VCC_LO: u8 = 106;
        const EXEC_LO: u8 = 126;
        let sop2 = |op: u32, dst: u8, a: u8, b: u8| {
            0x8000_0000 | op << 23 | u32::from(dst) << 16 | u32::from(b) << 8 | u32::from(a)
        };
        let mut w = PROLOGUE.to_vec();
        w.extend([
            V16_IS_32_TIMES_V0,
            vop2(1, 0x1D, 256, 16),    // v_xor_b32 v1, v0, v16
            vop2(6, 0x1C, 191, 0),     // v_or_b32 v6, 63, v0
            vop1(2, 0x01, 128),        // v_mov_b32 v2, 0
            sop1(12, 0x03, EXEC_LO),   // s_mov_b32 s12, exec_lo
        ]);
        let top = w.len();
        w.extend([
            vop1(7, 0x02, 256 + 6),    // v_readfirstlane_b32 s7, v6
            sop1(8, 0x13, 7),          // s_ff1_i32_b32 s8, s7
            sop2(30, 9, 129, 8),       // s_lshl_b32 s9, 1, s8
            vop2(3, 0x1B, 9, 1),       // v_and_b32 v3, s9, v1
            0x7D8A_0680,               // v_cmp_ne_u32 vcc_lo, 0, v3
            sop1(10, 0x3C, VCC_LO),    // s_and_saveexec_b32 s10, vcc_lo
            0xBF88_0002,               // s_cbranch_execz: past the body
            vop2(2, 0x25, 256 + 2, 2), // v_add_nc_u32 v2, v2, v2
            vop2(2, 0x25, 8, 2),       // v_add_nc_u32 v2, s8, v2
            sop1(EXEC_LO, 0x03, 10),   // s_mov_b32 exec_lo, s10
            sop2(18, 9, 9, 7),         // s_xor_b32 s9, s9, s7
            vop1(6, 0x01, 9),          // v_mov_b32 v6, s9
        ]);
        if by_lane {
            w.push(0x7DAA_0C80); // v_cmpx_ne_u32 exec, 0, v6
        }
        let back = u32::from((top as i16 - (w.len() as i16 + 1)) as u16);
        // s_cbranch_execnz, s_cbranch_scc1
        w.push(if by_lane { 0xBF89_0000 } else { 0xBF85_0000 } | back);
        if by_lane {
            w.push(sop1(EXEC_LO, 0x03, 12)); // s_mov_b32 exec_lo, s12
        }
        w.extend(store(2, 0));
        w.push(0xBF81_0000); // s_endpgm

        let code: Vec<u8> = w.iter().flat_map(|w| w.to_le_bytes()).collect();
        let text = gfx10::decode(&code).unwrap().iter().map(|i| i.text(false)).collect::<Vec<_>>().join("\n");
        let want = "v_readfirstlane_b32 s7, v6\ns_ff1_i32_b32 s8, s7\ns_lshl_b32 s9, 1, s8\n\
                    v_and_b32 v3, s9, v1\nv_cmp_ne_u32 vcc_lo, 0, v3\ns_and_saveexec_b32 s10, vcc_lo\ns_cbranch_execz";
        assert!(text.contains(want), "{text}");

        let mut native = native(&w, 32, 0);
        native.wave64 = false;
        let p = ir::build(&native.code, false, native.vgprs).unwrap();
        let st = structure::structure(&p).unwrap();
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
        let io = io::raise(&p, &native).unwrap();
        let emit = |on: bool| {
            let _clean = CleanScope::new(super::super::ALL);
            let _pass = LightDescalarScope::new(on);
            lower::lower(&lower::Parts {
                native: &native,
                p: &p,
                st: &st,
                io: &io,
                res: &res,
                inputs: Vec::new(),
                outputs: Vec::new(),
                prims: Vec::new(),
                mesh_stride: 0,
                view_marks: false,
                atomic_locks: false,
                atomic_lock_rounds: false,
                atomic_umax: false,
                bias_as_gradients: false,
                narrow_waves: false,
                halves_local: Default::default(),
                mac: Default::default(),
                host_wave32: true,
            })
            .unwrap()
            .dxil
        };
        // They differ only where the pass rewrote the loop.
        let (off, on) = (emit(false), emit(true));
        assert!(off != on, "{by_lane}");
    }
}
