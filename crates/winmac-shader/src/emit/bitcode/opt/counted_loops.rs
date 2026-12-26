//! Mac (`WINMAC_COUNTED_LOOPS=1`, `emit::Options::counted_loops`): loops that end by themselves are not counted.
//!
//! The lowering counts the passes of every loop and stops one at [`LOOP_LIMIT`](crate::emit::lower): a number carried
//! round, an addition, a comparison, and for many loops a second way out, that leaves the whole program from within
//! the loop (and in a pixel program discards). The limit is there for a loop that never ends. Most loops count to a
//! small number of their own, or take the bits of a mask one after another, and never come near it.
//!
//! For a loop with one of these, carried round by a phi of its header, the comparison with the limit is a constant:
//!
//! * a number that goes up by a constant, with every way back taken only while it is below something that is never
//!   large (a constant, a masked field, or its own start plus such a number), or while it is not a constant that it
//!   comes to;
//! * a number that goes down by a constant from a start that is never large, with every way back taken only while it is
//!   not negative, or not 0;
//! * a mask that loses at least a bit each time, with every way back taken only while it is not 0.
//!
//! The clean-up passes then drop the count and what the second way out led to.
//!
//! The same results for every input: the comparison came out this way each time. Every other loop keeps its limit. The
//! bound never rests on a limit of the lowering, so each loop is proven by itself.

use super::super::{Bin, Module, Op, Term, V, pred};
use super::{Tree, map_operands};

/// How far back a number is looked at.
const STEPS: u32 = 24;
/// The largest step of a number that counts: far from going round.
const STEP: i64 = 1 << 20;
/// The branches above a way back that are looked at.
const ABOVE: usize = 32;

/// How the number a loop carries round changes in one pass.
#[derive(Clone, Copy, PartialEq)]
enum Change {
    /// It grows by this, or gets smaller where it is negative.
    By(i64),
    /// It loses a bit, where it has one.
    LosesABit,
}

/// A loop's own number.
struct Own {
    /// The header's phi.
    phi: V,
    /// What it starts from, once for each way in.
    starts: Vec<V>,
    /// Per way back: the block, the number after the pass, and how it came about.
    back: Vec<(usize, V, Change)>,
}

impl Module {
    /// Runs the pass; how many comparisons with the limit are constants now.
    pub(crate) fn counted_loops(&mut self, limit: u32) -> usize {
        if self.blocks.is_empty() {
            return 0;
        }
        let tree = self.dominator_tree();
        let mut settled = Vec::new();
        for &header in &tree.order {
            for &phi in &self.blocks[header].phis {
                let Some((latches, checks)) = self.limit_of(&tree, header, phi, limit) else { continue };
                if self.ends_below(&tree, header, &latches, &checks, limit.into()) {
                    settled.extend(checks);
                }
            }
        }
        for &(cmp, below) in &settled {
            let x = self.bool(below);
            self.put_in_place_of(cmp, x);
        }
        settled.len()
    }

    /// Where `phi` of `header` counts the passes for the limit: the loop's ways back, and the comparisons with whether
    /// each says "below".
    fn limit_of(&self, tree: &Tree, header: usize, phi: u32, limit: u32) -> Option<(Vec<usize>, Vec<(u32, bool)>)> {
        let Op::Phi(from) = &self.insts[phi as usize].op else { return None };
        let (mut latches, mut checks) = (Vec::new(), Vec::new());
        for &(v, b) in from {
            if self.int_value(v) == Some(0) {
                continue;
            }
            let V::Inst(next) = v else { return None };
            let Op::Bin(Bin::Add, a, one) = self.insts[next as usize].op else { return None };
            if a != V::Inst(phi) || self.int_value(one) != Some(1) || !tree.preds[header].contains(&b) {
                return None;
            }
            latches.push(b);
            // (Nothing but the comparison and the phi may use the count.)
            for (i, inst) in self.insts.iter().enumerate() {
                if let Op::Cmp(p, x, k) = inst.op
                    && x == v
                    && self.int_value(k) == Some(limit.into())
                    && matches!(p, pred::IULT | pred::IUGE)
                    && !checks.contains(&(i as u32, p == pred::IULT))
                {
                    checks.push((i as u32, p == pred::IULT));
                }
            }
        }
        (!latches.is_empty() && !checks.is_empty()).then_some((latches, checks))
    }

    /// Whether fewer than `limit` passes of the loop end with a way back taken, by a number of the loop's own.
    fn ends_below(&self, tree: &Tree, header: usize, latches: &[usize], checks: &[(u32, bool)], limit: u64) -> bool {
        // The loop: what comes to a way back without passing the header.
        let mut inside = vec![false; self.blocks.len()];
        inside[header] = true;
        let mut stack = latches.to_vec();
        while let Some(b) = stack.pop() {
            if b == 0 {
                return false;
            }
            if !std::mem::replace(&mut inside[b], true) {
                stack.extend(&tree.preds[b]);
            }
        }
        // Every way from within the loop to its header is one of `latches`.
        if tree.preds[header].iter().any(|p| inside[*p] && !latches.contains(p)) {
            return false;
        }
        // (What the limit itself says does not count.)
        let is_check = |v: V| checks.iter().any(|&(i, _)| v == V::Inst(i));
        let holds: Vec<Vec<(V, bool)>> = (latches.iter())
            .map(|&b| self.holds_on_the_way(tree, header, b).into_iter().filter(|f| !is_check(f.0)).collect())
            .collect();
        self.blocks[header].phis.iter().any(|&i| {
            let Some(own) = self.own_number(V::Inst(i), latches) else { return false };
            // The largest bound of any way back holds for all of them together: the number goes one way on each.
            (own.back.iter().zip(&holds))
                .map(|(back, holds)| holds.iter().filter_map(|&(v, is)| self.passes(&own, back, v, is)).min())
                .try_fold(0u64, |most, n| n.map(|n| most.max(n)))
                .is_some_and(|n| n < limit)
        })
    }

    /// What is true or false where the way back from `latch` to `header` is taken, in that pass.
    fn holds_on_the_way(&self, tree: &Tree, header: usize, latch: usize) -> Vec<(V, bool)> {
        let mut out = Vec::new();
        let mut learn = |from: usize, to: usize| {
            if let Some(Term::CondBr(c, t, f)) = self.blocks[from].term
                && t != f
            {
                out.push((c, t == to));
            }
        };
        learn(latch, header);
        let mut b = latch;
        for _ in 0..ABOVE {
            // Up while there is one way to come.
            let [p] = tree.preds[b][..] else {
                // Past what joins again, to the block all of it comes through.
                let Some(up) = (0..tree.children.len()).find(|&d| tree.children[d].contains(&b)) else { break };
                if b == header {
                    break;
                }
                b = up;
                continue;
            };
            if b == header {
                break;
            }
            learn(p, b);
            b = p;
        }
        // Both sides of an `and` that holds, and of an `or` that does not (as selects too: the clean-up writes them so).
        let mut k = 0;
        while k < out.len() && out.len() < 4 * ABOVE {
            let (v, is) = out[k];
            if let V::Inst(i) = v {
                match self.insts[i as usize].op {
                    Op::Bin(Bin::And, x, y) if is => out.extend([(x, true), (y, true)]),
                    Op::Bin(Bin::Or, x, y) if !is => out.extend([(x, false), (y, false)]),
                    Op::Select(x, y, z) if is && self.int_value(z) == Some(0) => out.extend([(x, true), (y, true)]),
                    Op::Select(x, y, z) if !is && self.int_value(y).is_some_and(|k| k & 1 == 1) => {
                        out.extend([(x, false), (z, false)]);
                    }
                    Op::Bin(Bin::Xor, x, y) if self.int_value(y).is_some_and(|k| k & 1 == 1) => out.push((x, !is)),
                    _ => {}
                }
            }
            k += 1;
        }
        out
    }

    /// `phi` of the loop's header as a number that changes one way in every pass.
    fn own_number(&self, phi: V, latches: &[usize]) -> Option<Own> {
        let V::Inst(i) = phi else { return None };
        let Op::Phi(from) = &self.insts[i as usize].op else { return None };
        if self.int_bits(self.type_of(phi)) != Some(32) {
            return None;
        }
        let mut own = Own { phi, starts: Vec::new(), back: Vec::new() };
        for &latch in latches {
            let &(next, _) = from.iter().find(|&&(_, b)| b == latch)?;
            own.back.push((latch, next, self.change(phi, next)?));
        }
        own.starts = from.iter().filter(|(_, b)| !latches.contains(b)).map(|&(v, _)| v).collect();
        let kind = own.back[0].2;
        own.back.iter().all(|b| b.2 == kind).then_some(own)
    }

    /// How `next` comes from `x`.
    fn change(&self, x: V, next: V) -> Option<Change> {
        let V::Inst(i) = next else { return None };
        let op_of = |v: V| match v {
            V::Inst(i) => Some(&self.insts[i as usize].op),
            _ => None,
        };
        // `1 << (the place of the lowest set bit of x)`.
        let lowest = |v: V| {
            let Some(&Op::Bin(Bin::Shl, one, place)) = op_of(v) else { return false };
            let place = match op_of(place) {
                Some(&Op::Bin(Bin::And, p, k)) if self.int_value(k) == Some(31) => p,
                _ => place,
            };
            self.int_value(one) == Some(1)
                && matches!(op_of(place), Some(Op::Call(f, args))
                    if self.funcs[*f as usize].name == "dx.op.unaryBits.i32"
                        && matches!(args[..], [op, y] if self.int_value(op) == Some(32) && y == x))
        };
        let ones = |v: V| self.int_value(v).is_some_and(|k| k as u32 == u32::MAX);
        let by = |k: i64| {
            let k = i64::from(k as u32 as i32);
            (k != 0 && k.abs() <= STEP).then_some(Change::By(k))
        };
        match self.insts[i as usize].op {
            Op::Bin(Bin::Add, a, k) if a == x => by(self.int_value(k)?),
            Op::Bin(Bin::Add, k, a) if a == x => by(self.int_value(k)?),
            Op::Bin(Bin::Sub, a, k) if a == x => by(-i64::from(self.int_value(k)? as u32 as i32)),
            Op::Bin(Bin::Xor, a, b) if a == x && lowest(b) || b == x && lowest(a) => Some(Change::LosesABit),
            Op::Bin(Bin::And, a, b) if a == x || b == x => {
                let other = if a == x { b } else { a };
                let loses = match op_of(other) {
                    Some(&Op::Bin(Bin::Add, y, k)) => y == x && ones(k),
                    Some(&Op::Bin(Bin::Xor, y, k)) => ones(k) && lowest(y) || ones(y) && lowest(k),
                    _ => false,
                };
                loses.then_some(Change::LosesABit)
            }
            _ => None,
        }
    }

    /// At most how many passes can take the way back `back` of `own` where `v` is `is` whenever they do, and any other
    /// way back is bounded too.
    fn passes(&self, own: &Own, &(_, next, change): &(usize, V, Change), v: V, is: bool) -> Option<u64> {
        let V::Inst(i) = v else { return None };
        let Op::Cmp(p, mut x, mut n) = self.insts[i as usize].op else { return None };
        // (Of integers: a float's predicates are below.)
        if p < pred::EQ {
            return None;
        }
        let mut p = if is { p } else { super::opposite(p) };
        if x != own.phi && x != next {
            (x, n) = (n, x);
            p = match p {
                pred::EQ | pred::NE => p,
                pred::IUGT => pred::IULT,
                pred::IUGE => pred::IULE,
                pred::IULT => pred::IUGT,
                pred::IULE => pred::IUGE,
                pred::SGT => pred::SLT,
                pred::SGE => pred::SLE,
                pred::SLT => pred::SGT,
                pred::SLE => pred::SGE,
                _ => return None,
            };
        }
        if x != own.phi && x != next {
            return None;
        }
        let after = x == next;
        let most = |v: V| self.known_bits(v, &mut STEPS.clone()).most;
        let start = own.starts.iter().map(|&s| most(s)).max()?;
        let word = |v: V| self.int_value(v).map(|k| u64::from(k as u32));
        // One start that is a constant.
        let from = match own.starts[..] {
            [s] => word(s),
            _ => None,
        };
        // Is it not 0? (`x > 0`, `x >= 1`, `x != 0`.)
        let not_zero = match p {
            pred::NE | pred::IUGT => word(n) == Some(0),
            pred::IUGE => word(n) == Some(1),
            _ => false,
        };
        match change {
            // The bits it had, one gone each time: after 32 it is 0. (Only the first pass can start from 0 and still
            // leave a bit, by the `xor` with a bit that was not there.)
            Change::LosesABit => not_zero.then_some(34),
            Change::By(step) if step > 0 => {
                let step = step as u64;
                match p {
                    pred::IULT | pred::IULE | pred::SLT | pred::SLE => {
                        let top = if matches!(p, pred::IULT | pred::IULE) { 1u64 << 32 } else { 1u64 << 31 };
                        // Up to a number that is never large.
                        let end = most(n);
                        // (With a sign: from 0 or above, and never past the largest number.)
                        let sound = if top == 1 << 31 { start + step < top && end + step < top } else { end + step < top };
                        // (The first pass may go round, to a small number.)
                        let to_end = sound.then_some(end / step + 2);
                        // Or up to its start plus such a number.
                        let from_start = || {
                            let ([s], V::Inst(j)) = (&own.starts[..], n) else { return None };
                            let Op::Bin(Bin::Add, a, b) = self.insts[j as usize].op else { return None };
                            let width = most(if a == *s { b } else if b == *s { a } else { return None });
                            (start + width + step < top).then_some(width / step + 2)
                        };
                        [to_end, from_start()].into_iter().flatten().min()
                    }
                    // Up to a constant it comes to, and no other way back takes it past.
                    pred::NE if own.back.len() == 1 => {
                        let (from, to) = (from?, word(n)?);
                        let first = if after { from + step } else { from };
                        (to >= first && (to - from) % step == 0).then(|| (to - from) / step)
                    }
                    _ => None,
                }
            }
            Change::By(step) => {
                let step = step.unsigned_abs();
                // Down from a number that is never large, while it is not negative.
                let sign = |v: V| self.int_value(v).map(|k| i64::from(k as u32 as i32));
                let not_negative = match p {
                    pred::SGT => sign(n)? >= -1,
                    pred::SGE => sign(n)? >= 0,
                    _ => false,
                };
                if not_negative && start < 1 << 31 {
                    return Some(start / step + 2);
                }
                // Or down by one to 0; the number after the pass is not 0 at once for a start of 1 or more.
                let above = if after { from.is_some_and(|k| k > 0) } else { true };
                (not_zero && step == 1 && above && own.back.len() == 1).then_some(start)
            }
        }
    }

    /// `x` wherever `old` was used.
    fn put_in_place_of(&mut self, old: u32, x: V) {
        let swap = |v: V| if v == V::Inst(old) { x } else { v };
        for inst in &mut self.insts {
            map_operands(&mut inst.op, swap);
        }
        for b in &mut self.blocks {
            if let Some(Term::CondBr(c, ..)) = &mut b.term {
                *c = swap(*c);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::check;
    use super::*;
    use crate::emit::bitcode::{Attr, Ty};

    /// What a loop does with its own number.
    #[derive(Debug, Clone, Copy)]
    struct Way {
        /// 0: `i + step`; 1: `i & (i - 1)`; 2: `i & ~(1 << lowest)`; 3: `i ^ (1 << lowest)`; 4: `i & step`.
        kind: u8,
        step: u32,
        /// The way back is taken where `x p n` is `is`; `x` is the number after the pass, or before; `n` on its left.
        after: bool,
        swap: bool,
        p: u8,
        is: bool,
        /// 0: a constant; 1: an input below 32 with it added; 2: the start plus such an input; 3: any input.
        n: (u8, u32),
    }

    #[derive(Debug, Clone)]
    struct Loop {
        /// A constant, or with `true` an input below 32 with it added.
        start: (bool, u32),
        ways: Vec<Way>,
        /// The test stands at the top, and a way out of the program at the bottom.
        top: bool,
    }

    const LIMIT: u32 = 90;

    struct Kit {
        m: Module,
        t: Ty,
        input: V,
        bits: V,
        put: V,
    }

    impl Kit {
        fn small(&mut self, b: usize, k: u32, id: u32) -> V {
            let (four, id, mask, k) = (self.m.i32(4), self.m.i32(id), self.m.i32(31), self.m.i32(k));
            let x = self.m.call(b, self.input, vec![four, id]);
            let x = self.m.bin(b, Bin::And, x, mask);
            self.m.bin(b, Bin::Add, x, k)
        }

        /// The number after the pass, and whether the way back is taken.
        fn way(&mut self, b: usize, i: V, start: V, w: Way) -> (V, V) {
            let (ones, one, k31, k32) = (self.m.i32(u32::MAX), self.m.i32(1), self.m.i32(31), self.m.i32(32));
            let step = self.m.i32(w.step);
            let next = match w.kind {
                0 => self.m.bin(b, Bin::Add, i, step),
                1 => {
                    let less = self.m.bin(b, Bin::Add, i, ones);
                    self.m.bin(b, Bin::And, i, less)
                }
                2 | 3 => {
                    let at = self.m.call(b, self.bits, vec![k32, i]);
                    let at = self.m.bin(b, Bin::And, at, k31);
                    let bit = self.m.bin(b, Bin::Shl, one, at);
                    if w.kind == 3 {
                        self.m.bin(b, Bin::Xor, i, bit)
                    } else {
                        let rest = self.m.bin(b, Bin::Xor, bit, ones);
                        self.m.bin(b, Bin::And, i, rest)
                    }
                }
                _ => self.m.bin(b, Bin::And, i, step),
            };
            let n = match w.n {
                (0, k) => self.m.i32(k),
                (1, k) => self.small(b, k, 7),
                (2, k) => {
                    let width = self.small(b, k, 7);
                    self.m.bin(b, Bin::Add, start, width)
                }
                _ => {
                    let (four, id) = (self.m.i32(4), self.m.i32(9));
                    self.m.call(b, self.input, vec![four, id])
                }
            };
            let x = if w.after { next } else { i };
            let cond = if w.swap { self.m.cmp(b, w.p, n, x) } else { self.m.cmp(b, w.p, x, n) };
            let yes = self.m.bool(true);
            (next, if w.is { cond } else { self.m.bin(b, Bin::Xor, cond, yes) })
        }
    }

    fn build(l: &Loop) -> Module {
        let mut m = Module::default();
        let (t, void) = (m.int(32), m.void());
        let two = m.func_ty(t, vec![t, t]);
        m.ptr(two);
        let input = m.function("dx.op.loadInput.i32", two, Some(Attr::ReadNone), false);
        let bits = m.function("dx.op.unaryBits.i32", two, Some(Attr::ReadNone), false);
        let ty = m.func_ty(void, vec![t, t]);
        m.ptr(ty);
        let put = m.function("dx.op.rawBufferStore.i32", ty, Some(Attr::NoUnwind), false);
        let mut k = Kit { m, t, input, bits, put };
        let (b0, header, out, abort) = (k.m.new_block(), k.m.new_block(), k.m.new_block(), k.m.new_block());
        let start = if l.start.0 { k.small(b0, l.start.1, 1) } else { k.m.i32(l.start.1) };
        k.m.terminate(b0, Term::Br(header));
        let (count, i) = (k.m.phi(header, k.t), k.m.phi(header, k.t));
        let (zero, one, limit) = (k.m.i32(0), k.m.i32(1), k.m.i32(LIMIT));
        k.m.call(header, k.put, vec![zero, i]);
        let (mut counts, mut numbers) = (vec![(zero, b0)], vec![(start, b0)]);
        let blocks: Vec<usize> = if let [_] = l.ways[..] {
            vec![header]
        } else {
            let to = [k.m.new_block(), k.m.new_block()];
            let odd = k.m.bin(header, Bin::And, count, one);
            let odd = k.m.cmp(header, pred::NE, odd, zero);
            k.m.terminate(header, Term::CondBr(odd, to[0], to[1]));
            to.to_vec()
        };
        for (&b, &w) in blocks.iter().zip(&l.ways) {
            let (next, taken) = k.way(b, i, start, w);
            let last = if l.top {
                let latch = k.m.new_block();
                k.m.terminate(b, Term::CondBr(taken, latch, out));
                latch
            } else {
                b
            };
            let c = k.m.bin(last, Bin::Add, count, one);
            if l.top {
                let ok = k.m.cmp(last, pred::IULT, c, limit);
                k.m.terminate(last, Term::CondBr(ok, header, abort));
            } else if w.swap {
                let yes = k.m.bool(true);
                let (leave, stop) = (k.m.bin(b, Bin::Xor, taken, yes), k.m.cmp(b, pred::IUGE, c, limit));
                let leave = k.m.bin(b, Bin::Or, leave, stop);
                k.m.terminate(b, Term::CondBr(leave, out, header));
            } else {
                let ok = k.m.cmp(b, pred::IULT, c, limit);
                let back = k.m.bin(b, Bin::And, taken, ok);
                k.m.terminate(b, Term::CondBr(back, header, out));
            }
            counts.push((c, last));
            numbers.push((next, last));
        }
        k.m.set_phi(count, counts);
        k.m.set_phi(i, numbers);
        k.m.call(out, k.put, vec![one, one]);
        k.m.terminate(out, Term::Ret);
        k.m.terminate(abort, Term::Ret);
        check::ssa(&k.m).unwrap();
        k.m
    }

    /// How many comparisons went, with what the program does unchanged for `seeds` inputs.
    fn settled(l: &Loop, seeds: u64) -> usize {
        let (mut m, off) = (build(l), build(l));
        // As the clean-up leaves it, too.
        if seeds % 2 == 0 {
            m.optimise(super::super::ALL);
        }
        let n = m.counted_loops(LIMIT);
        if n > 0 {
            m.optimise(super::super::ALL);
            check::ssa(&m).unwrap();
            for seed in 0..seeds {
                assert!(check::run(&m, seed) == check::run(&off, seed), "{l:?}, seed {seed}");
            }
        }
        n
    }

    const UP: Way = Way { kind: 0, step: 1, after: true, swap: false, p: pred::IULT, is: true, n: (0, 8) };

    #[test]
    fn loops_that_end_by_themselves_lose_the_limit() {
        let one = |start, w: Way, top| {
            let l = Loop { start, ways: vec![w], top };
            let n = settled(&l, 16);
            assert_eq!(n, settled(&l, 15), "{l:?}");
            n
        };
        let zero = (false, 0);
        for top in [false, true] {
            for (label, start, w) in [
                ("to a constant", zero, UP),
                ("below a field", zero, Way { n: (1, 0), ..UP }),
                ("a field from its start", (true, 40), Way { n: (2, 1), after: false, ..UP }),
                ("until equal", zero, Way { p: pred::EQ, is: false, n: (0, 60), step: 4, ..UP }),
                ("down to 0", (true, 0), Way { step: u32::MAX, p: pred::SGE, n: (0, 0), ..UP }),
                ("down until 0", (false, 9), Way { step: u32::MAX, p: pred::NE, n: (0, 0), ..UP }),
                ("a mask", (true, 0xFFFF_0000), Way { kind: 1, p: pred::NE, n: (0, 0), ..UP }),
                ("a mask by its lowest bit", (true, 0xF0F0), Way { kind: 2, p: pred::NE, n: (0, 0), after: false, ..UP }),
                ("a mask by xor", (true, 0), Way { kind: 3, p: pred::EQ, is: false, n: (0, 0), swap: true, ..UP }),
            ] {
                assert_eq!(one(start, w, top), 1, "{label}, {top}");
            }
            for (label, start, w) in [
                ("up to any number", zero, Way { n: (3, 0), ..UP }),
                ("as long as the limit", zero, Way { n: (0, LIMIT), ..UP }),
                ("past the constant", zero, Way { p: pred::NE, n: (0, 61), step: 4, ..UP }),
                ("no step", zero, Way { step: 0, ..UP }),
                ("a mask that may stay", (true, 0), Way { kind: 4, step: 6, p: pred::NE, n: (0, 0), ..UP }),
                ("round below 0", zero, Way { step: u32::MAX, p: pred::NE, n: (0, 0), ..UP }),
                ("above a number", zero, Way { p: pred::IUGT, ..UP }),
            ] {
                assert_eq!(one(start, w, top), 0, "{label}, {top}");
            }
            // One way back may take the number past what the other waits for.
            let before = Way { after: false, ..UP };
            let down = Way { step: u32::MAX, n: (0, 0), ..before };
            for (label, start, ways, want) in [
                ("both below", 0, [UP, Way { n: (0, 60), ..before }], 2),
                ("past a constant", 0, [Way { n: (0, 60), ..before }, Way { p: pred::NE, n: (0, 3), ..before }], 0),
                ("past 0", 9, [Way { p: pred::SGE, ..down }, Way { p: pred::NE, ..down }], 0),
            ] {
                let l = Loop { start: (false, start), ways: ways.to_vec(), top };
                assert_eq!(settled(&l, 4), want, "{label}, {top}");
            }
        }
    }

    #[test]
    fn random_loops_do_what_they_did_without_the_limit() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut random = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 20) as usize % n
        };
        const EDGES: [u32; 14] =
            [0, 0, 1, 2, 7, 40, 63, 88, 0x7FFF_FFF0, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFE0, 0xFFFF_FFFE, u32::MAX];
        const STEPS: [u32; 8] = [1, 1, 1, 2, 3, u32::MAX, u32::MAX, u32::MAX - 1];
        const PREDS: [u8; 10] = [
            pred::EQ, pred::NE, pred::IUGT, pred::IUGE, pred::IULT, pred::IULE, pred::SGT, pred::SGE, pred::SLT, pred::SLE,
        ];
        let (mut gone, mut two) = (0, 0);
        for _ in 0..40_000 {
            let shared = (random(5), STEPS[random(8)]);
            let mut way = || Way {
                kind: if shared.0 < 4 { 0 } else { 1 + random(4) as u8 },
                step: shared.1,
                after: random(2) == 0,
                swap: random(2) == 0,
                p: PREDS[random(10)],
                is: random(2) == 0,
                n: (random(4) as u8, EDGES[random(14)]),
            };
            let first = way();
            let second = way();
            let ways = if random(3) == 0 { vec![first, second] } else { vec![first] };
            let l = Loop { start: (random(2) == 0, EDGES[random(14)]), ways, top: random(2) == 0 };
            let n = settled(&l, 5 + random(2) as u64);
            gone += n;
            two += usize::from(n > 1);
        }
        assert!(gone > 1_500 && two > 60, "{gone} {two}");
    }
}
