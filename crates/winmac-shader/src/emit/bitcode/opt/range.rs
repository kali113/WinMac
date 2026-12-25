//! Mac: comparisons the range of a program's own numbers settles
//! ([`RANGE`](super::RANGE)).
//!
//! The lowering checks every dword of group-shared memory a program reads or
//! writes against the program's allocation (the console reads 0 there and
//! drops the write): a comparison, a select of the index, and for a write a
//! branch, per dword. Most programs make the address from the thread's id in
//! its group, from masked numbers and from loop counters, and then the check
//! always holds. The driver's compiler is not told how large a group is.
//!
//! This finds, for each integer of up to 32 bits, the smallest and largest
//! unsigned value it can take and how many of its lowest bits are always 0
//! ([`Range`]; an address of four dwords plus 12 is still inside): thread ids from the group's size
//! ([`Module::group`]), arithmetic from its operands (all values where it may
//! wrap), a join from the values that reach it, each narrowed by the branch
//! it comes by. Where a comparison comes out one way for every value its
//! operands can take, in the block it is in, it is that constant. Nothing
//! else is touched: what became of the check then goes by `FOLD`.
//!
//! Loops: the ranges start empty and only grow, until a round over the whole
//! program changes none; from [`WIDEN`] on, a join that still grows jumps to
//! the next number the program compares with, and from [`GIVE_UP`] on to all
//! values. What stands at the end holds for every number of rounds.
//!
//! What it takes for granted: the ids the host gives lie within the group's
//! size, and a lane's index is below 128. Memory, other lanes' values by
//! index, and everything not listed in [`Module::range_of_op`] may be
//! anything. Only programs with group-shared memory are looked at.

use super::super::{Bin, Cast, Module, Op, Term, V, pred};
use super::{mask, opposite};

/// The rounds after which a join that still grows takes larger steps, and
/// those after which it is given up.
const WIDEN: u32 = 3;
const GIVE_UP: u32 = 16;
/// Rounds in all: one that still changes something then settles nothing.
const ROUNDS: u32 = 64;
/// How far back from a comparison the values it is made of are looked at
/// again with what its block's branches say.
const DEPTH: u32 = 8;
/// The branches above a block that are looked at.
const ABOVE: usize = 16;
/// Group-shared memory's address space.
const GROUP: u32 = 3;

/// The values an integer can take: from `lo` to `hi`, unsigned, with the
/// `low` lowest bits 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Range {
    lo: u64,
    hi: u64,
    low: u32,
}

impl Range {
    /// The numbers from `lo` to `hi` with `low` low bits 0; its ends are
    /// such numbers too, where there are any.
    fn new(lo: u64, hi: u64, low: u32) -> Range {
        let below = mask(low.min(32));
        let (up, down) = ((lo + below) & !below, hi & !below);
        if up <= down {
            Range {
                lo: up,
                hi: down,
                low,
            }
        } else {
            Range { lo, hi, low: 0 }
        }
    }

    fn to(hi: u64) -> Range {
        Range { lo: 0, hi, low: 0 }
    }

    fn one(k: u64) -> Range {
        Range {
            lo: k,
            hi: k,
            low: k.trailing_zeros().min(32),
        }
    }

    fn all(bits: u32) -> Range {
        Range::to(mask(bits))
    }

    fn join(self, o: Range) -> Range {
        Range {
            lo: self.lo.min(o.lo),
            hi: self.hi.max(o.hi),
            low: self.low.min(o.low),
        }
    }

    /// What both allow; `self` where that is nothing (code no lane runs).
    fn meet(self, o: Range) -> Range {
        let (lo, hi) = (self.lo.max(o.lo), self.hi.min(o.hi));
        if lo > hi {
            self
        } else {
            Range::new(lo, hi, self.low.max(o.low))
        }
    }

    fn within(self, lo: u64, hi: u64) -> Range {
        self.meet(Range { lo, hi, low: 0 })
    }

    /// `x` where `x p y` holds for some `y` of `o`.
    fn narrowed(self, p: u8, o: Range, bits: u32) -> Range {
        let top = mask(bits) >> 1;
        let p = match p {
            pred::SGT | pred::SGE | pred::SLT | pred::SLE => {
                // Below a number that is not negative lie the negative ones
                // too, which are large here: only numbers known not to be
                // negative compare as unsigned.
                if self.hi > top || o.hi > top {
                    return match p {
                        // Above a number that is not negative: not negative.
                        pred::SGT | pred::SGE if o.hi <= top => {
                            let lo = o.lo + u64::from(p == pred::SGT);
                            if lo > top { self } else { self.within(lo, top) }
                        }
                        _ => self,
                    };
                }
                match p {
                    pred::SGT => pred::IUGT,
                    pred::SGE => pred::IUGE,
                    pred::SLT => pred::IULT,
                    _ => pred::IULE,
                }
            }
            p => p,
        };
        match p {
            pred::EQ => self.meet(o),
            pred::NE if o.lo == o.hi && self.lo < self.hi => self.within(
                self.lo + u64::from(self.lo == o.lo),
                self.hi - u64::from(self.hi == o.lo),
            ),
            pred::IULT if o.hi > 0 => self.within(0, o.hi - 1),
            pred::IULE => self.within(0, o.hi),
            pred::IUGT if o.lo < mask(bits) => self.within(o.lo + 1, mask(bits)),
            pred::IUGE => self.within(o.lo, mask(bits)),
            _ => self,
        }
    }

    /// Whether `x p y` holds for every value of both (`None`: for some).
    fn compare(self, p: u8, o: Range, bits: u32) -> Option<bool> {
        let top = mask(bits) >> 1;
        let small = self.hi <= top && o.hi <= top;
        match p {
            pred::EQ if self.hi < o.lo || o.hi < self.lo => Some(false),
            pred::EQ if self.lo == self.hi && (o.lo, o.hi) == (self.lo, self.hi) => Some(true),
            pred::NE => self.compare(pred::EQ, o, bits).map(|b| !b),
            pred::IULT if self.hi < o.lo => Some(true),
            pred::IULT if self.lo >= o.hi => Some(false),
            pred::IULE if self.hi <= o.lo => Some(true),
            pred::IULE if self.lo > o.hi => Some(false),
            pred::IUGT => o.compare(pred::IULT, self, bits),
            pred::IUGE => o.compare(pred::IULE, self, bits),
            pred::SLT if small => self.compare(pred::IULT, o, bits),
            pred::SLE if small => self.compare(pred::IULE, o, bits),
            pred::SGT if small => o.compare(pred::IULT, self, bits),
            pred::SGE if small => o.compare(pred::IULE, self, bits),
            _ => None,
        }
    }

    /// `x op y`: from its smallest to its largest where all fit, any number
    /// otherwise, with the low bits that stay 0 either way.
    fn arithmetic(self, op: Bin, o: Range, bits: u32) -> Range {
        let top = mask(bits);
        let k = (o.lo == o.hi).then_some(o.lo);
        // Adding a number below 0 (a loop that counts down).
        if op == Bin::Add
            && let Some(k) = k.filter(|&k| k > top >> 1)
        {
            return self.arithmetic(Bin::Sub, Range::one(top - k + 1), bits);
        }
        // Two numbers (a shift's count, masked to the bits that count).
        if let Some(k) = k
            && self.lo == self.hi
        {
            match op {
                Bin::And => return Range::one(self.lo & k),
                Bin::Or => return Range::one(self.lo | k),
                Bin::Xor => return Range::one(self.lo ^ k),
                _ => {}
            }
        }
        let low = match op {
            Bin::Add | Bin::Sub | Bin::Or | Bin::Xor => self.low.min(o.low),
            Bin::Mul => self.low + o.low,
            Bin::And => self.low.max(o.low),
            Bin::Shl => self.low + o.lo.min(32) as u32,
            Bin::LShr | Bin::AShr => self.low.saturating_sub(o.hi.min(32) as u32),
            // (Less a multiple of the divisor.)
            Bin::URem => self.low.min(o.low),
            _ => 0,
        };
        // The number with every bit up to `x`'s highest set.
        let filled = |x: u64| {
            if x == 0 {
                0
            } else {
                u64::MAX >> x.leading_zeros()
            }
        };
        let shifts = o.hi < u64::from(bits);
        let (lo, hi) = match op {
            Bin::Add => (self.lo + o.lo, self.hi + o.hi),
            Bin::Sub if self.lo >= o.hi => (self.lo - o.hi, self.hi - o.lo),
            // (Up to 32 bits by up to 32 bits: no overflow here.)
            Bin::Mul => (self.lo * o.lo, self.hi * o.hi),
            Bin::UDiv if o.lo > 0 => (self.lo / o.hi, self.hi / o.lo),
            Bin::URem if o.lo > self.hi => return self,
            Bin::URem if o.lo > 0 => (0, self.hi.min(o.hi - 1)),
            Bin::Shl if shifts => (self.lo << o.lo, self.hi << o.hi),
            Bin::LShr if shifts => (self.lo >> o.hi, self.hi >> o.lo),
            // The sign bit is known to be clear.
            Bin::AShr if shifts && self.hi <= top >> 1 => (self.lo >> o.hi, self.hi >> o.lo),
            Bin::And => {
                // (Which low bits are 0 is in `low`: a mask that clears them
                // rounds the largest down by that.)
                let clears = |m: Range| m.lo == m.hi && (top & !m.lo) & ((top & !m.lo) + 1) == 0;
                let lo = match (clears(self), clears(o)) {
                    (_, true) => self.lo & o.lo,
                    (true, _) => self.lo & o.lo,
                    _ => 0,
                };
                (lo, self.hi.min(o.hi))
            }
            Bin::Or => (self.lo.max(o.lo), filled(self.hi | o.hi)),
            Bin::Xor => (0, filled(self.hi | o.hi)),
            _ => (0, top),
        };
        let (lo, hi) = if hi > top { (0, top) } else { (lo, hi) };
        Range::new(lo, hi, low)
    }
}

/// The ranges found: per instruction, `None` until something reaches it.
type Ranges = Vec<Option<Range>>;

impl Module {
    /// [`RANGE`](super::RANGE): returns whether a comparison was settled.
    pub(super) fn settle(&mut self) -> bool {
        let Some(size) = self.group else {
            return false;
        };
        if self.blocks.is_empty() || !self.globals.iter().any(|g| g.space == GROUP) {
            return false;
        }
        let tree = self.dominator_tree();
        let Some(ranges) = self.ranges(&tree.order, size) else {
            return false;
        };
        let mut settled: Vec<Option<bool>> = vec![None; self.insts.len()];
        let mut any = false;
        for &b in &tree.order {
            let above = self.above(b, &tree.preds);
            for &i in &self.blocks[b].body {
                let Op::Cmp(p, x, y) = self.insts[i as usize].op else {
                    continue;
                };
                let Some(bits) = self.short(x) else {
                    continue;
                };
                let known = |v| self.range_here(&ranges, v, &above, size, DEPTH);
                if let (Some(x), Some(y)) = (known(x), known(y))
                    && let Some(holds) = x.compare(p, y, bits)
                {
                    settled[i as usize] = Some(holds);
                    any = true;
                }
            }
        }
        if !any {
            return false;
        }
        let (yes, no) = (self.bool(true), self.bool(false));
        let known = |v: V| match v {
            V::Inst(i) => match settled[i as usize] {
                Some(true) => yes,
                Some(false) => no,
                None => v,
            },
            v => v,
        };
        for blk in &mut self.blocks {
            blk.body.retain(|&i| settled[i as usize].is_none());
            if let Some(Term::CondBr(c, t, f)) = blk.term {
                blk.term = Some(Term::CondBr(known(c), t, f));
            }
        }
        for inst in &mut self.insts {
            super::map_operands(&mut inst.op, known);
        }
        true
    }

    /// The width of an integer of up to 32 bits.
    fn short(&self, v: V) -> Option<u32> {
        self.int_bits(self.type_of(v)).filter(|&b| b <= 32)
    }

    fn range(&self, ranges: &Ranges, v: V) -> Option<Range> {
        let bits = self.short(v)?;
        match v {
            V::Inst(i) => ranges[i as usize],
            _ => Some(
                self.int_k(v)
                    .map_or(Range::all(bits), |(_, k)| Range::one(k)),
            ),
        }
    }

    /// The ranges of all integers, over the blocks `order`; `None` if they
    /// do not come to rest.
    fn ranges(&self, order: &[usize], size: [u32; 3]) -> Option<Ranges> {
        // Where a join that grows may stop: beside each number compared with.
        let mut stops: Vec<u64> = Vec::new();
        for &b in order {
            for &i in &self.blocks[b].body {
                if let Op::Cmp(_, x, y) = self.insts[i as usize].op {
                    for (_, k) in [x, y].iter().filter_map(|&v| self.int_k(v)) {
                        stops.extend([k.saturating_sub(1), k, k + 1]);
                    }
                }
            }
        }
        stops.sort_unstable();
        stops.dedup();
        let mut ranges: Ranges = vec![None; self.insts.len()];
        for round in 0..ROUNDS {
            let mut changed = false;
            for &b in order {
                for &i in &self.blocks[b].phis {
                    let inst = &self.insts[i as usize];
                    let (Op::Phi(incoming), Some(bits)) =
                        (&inst.op, self.int_bits(inst.ty).filter(|&b| b <= 32))
                    else {
                        continue;
                    };
                    let mut r = ranges[i as usize];
                    for &(v, from) in incoming {
                        if let Some(x) = self.range_along(&ranges, v, from, b, size) {
                            r = Some(r.map_or(x, |r| r.join(x)));
                        }
                    }
                    if let (Some(old), Some(new)) = (ranges[i as usize], r)
                        && old != new
                        && round >= WIDEN
                    {
                        let all = Range::all(bits);
                        let mut wide = new;
                        if round >= GIVE_UP {
                            wide = all;
                        } else {
                            if new.hi > old.hi {
                                let at = stops.partition_point(|&s| s < new.hi);
                                wide.hi = stops.get(at).copied().unwrap_or(all.hi).min(all.hi);
                            }
                            if new.lo < old.lo {
                                let at = stops.partition_point(|&s| s <= new.lo);
                                wide.lo = at.checked_sub(1).map_or(0, |at| stops[at]);
                            }
                            wide = Range::new(wide.lo, wide.hi, wide.low);
                        }
                        r = Some(wide);
                    }
                    changed |= r != ranges[i as usize];
                    ranges[i as usize] = r;
                }
                for &i in &self.blocks[b].body {
                    let old = ranges[i as usize];
                    let Some(new) = self.range_of_op(i, size, |v| self.range(&ranges, v)) else {
                        continue;
                    };
                    let new = old.map_or(new, |o| o.join(new));
                    if old != Some(new) {
                        ranges[i as usize] = Some(new);
                        changed = true;
                    }
                }
            }
            if !changed {
                return Some(ranges);
            }
        }
        None
    }

    /// The range of instruction `i` from its operands' (`None`: nothing has
    /// reached them, or it is no short integer).
    fn range_of_op(
        &self,
        i: u32,
        size: [u32; 3],
        of: impl Fn(V) -> Option<Range>,
    ) -> Option<Range> {
        let inst = &self.insts[i as usize];
        let bits = self.int_bits(inst.ty).filter(|&b| b <= 32)?;
        let all = Range::all(bits);
        Some(match inst.op {
            Op::Bin(op, a, b) => of(a)?.arithmetic(op, of(b)?, bits),
            Op::Select(_, a, b) => match (of(a), of(b)) {
                (Some(a), Some(b)) => a.join(b),
                (a, b) => a.or(b)?,
            },
            Op::Cast(Cast::ZExt, x) => of(x)?,
            Op::Cast(Cast::SExt, x) if self.short(x).is_some() => {
                let x_bits = self.short(x)?;
                let x = of(x)?;
                if x.hi <= mask(x_bits) >> 1 {
                    x
                } else {
                    Range::new(0, all.hi, x.low)
                }
            }
            Op::Cast(Cast::Trunc, x) if self.short(x).is_some() => {
                let x = of(x)?;
                if x.hi <= all.hi {
                    x
                } else {
                    Range::new(0, all.hi, x.low)
                }
            }
            Op::Call(f, ref args) => {
                let flat = u64::from(size.iter().product::<u32>());
                match self.funcs[f as usize].name.as_str() {
                    "dx.op.threadIdInGroup.i32" => {
                        match args.get(1).and_then(|&c| self.int_value(c)) {
                            Some(c @ 0..=2) => Range::to(u64::from(size[c as usize].max(1)) - 1),
                            _ => all,
                        }
                    }
                    "dx.op.flattenedThreadIdInGroup.i32" => Range::to(flat.max(1) - 1),
                    "dx.op.waveGetLaneIndex" => Range::to(127),
                    // Some lane's value of the same instruction.
                    "dx.op.waveReadLaneFirst.i32" => of(*args.get(1)?)?,
                    _ => all,
                }
            }
            _ => all,
        })
    }

    /// The range `v` has where block `from` branches to `to`.
    fn range_along(
        &self,
        ranges: &Ranges,
        v: V,
        from: usize,
        to: usize,
        size: [u32; 3],
    ) -> Option<Range> {
        match self.blocks[from].term {
            Some(Term::CondBr(c, t, f)) if t != f => {
                self.range_here(ranges, v, &[(c, to == t)], size, 2)
            }
            _ => self.range(ranges, v),
        }
    }

    /// The conditions of the branches block `b` can only be reached by, and
    /// how each went. (A value its condition was made of still is what it
    /// was in `b`: to be made again, control would have to pass the branch
    /// again.)
    fn above(&self, mut b: usize, preds: &[Vec<usize>]) -> Vec<(V, bool)> {
        let mut above = Vec::new();
        while b != 0
            && above.len() < ABOVE
            && let [p] = preds[b][..]
        {
            if let Some(Term::CondBr(c, t, f)) = self.blocks[p].term
                && t != f
            {
                above.push((c, b == t));
            }
            b = p;
        }
        above
    }

    /// The range of `v` where the conditions `above` are as they say.
    fn range_here(
        &self,
        ranges: &Ranges,
        v: V,
        above: &[(V, bool)],
        size: [u32; 3],
        depth: u32,
    ) -> Option<Range> {
        let mut r = self.range(ranges, v)?;
        if above.is_empty() {
            return Some(r);
        }
        let V::Inst(i) = v else {
            return Some(r);
        };
        for &(c, holds) in above {
            r = self.told(ranges, v, r, c, holds, DEPTH);
        }
        if depth > 0
            && matches!(
                self.insts[i as usize].op,
                Op::Bin(..) | Op::Select(..) | Op::Cast(..)
            )
            && let Some(x) = self.range_of_op(i, size, |v| {
                self.range_here(ranges, v, above, size, depth - 1)
            })
        {
            r = r.meet(x);
        }
        Some(r)
    }

    /// `r`, the range of `v`, given that the condition `c` is `holds`.
    fn told(&self, ranges: &Ranges, v: V, r: Range, c: V, holds: bool, depth: u32) -> Range {
        let (V::Inst(i), true) = (c, depth > 0) else {
            return r;
        };
        let both = |a, b, holds| {
            let r = self.told(ranges, v, r, a, holds, depth - 1);
            self.told(ranges, v, r, b, holds, depth - 1)
        };
        match self.insts[i as usize].op {
            Op::Cmp(p, x, y) if x == v || y == v => {
                let Some(bits) = self.short(v) else {
                    return r;
                };
                let p = if holds { p } else { opposite(p) };
                let (p, other) = if x == v { (p, y) } else { (turned(p), x) };
                self.range(ranges, other)
                    .map_or(r, |o| r.narrowed(p, o, bits))
            }
            Op::Bin(Bin::And, a, b) if holds => both(a, b, true),
            Op::Bin(Bin::Or, a, b) if !holds => both(a, b, false),
            Op::Bin(Bin::Xor, a, b) => match (self.int_k(a), self.int_k(b)) {
                (None, Some((1, k))) => self.told(ranges, v, r, a, holds != (k != 0), depth - 1),
                (Some((1, k)), None) => self.told(ranges, v, r, b, holds != (k != 0), depth - 1),
                _ => r,
            },
            // `a && b` and `a || b` as the lowering also writes them.
            Op::Select(a, b, k) if holds && self.int_k(k) == Some((1, 0)) => both(a, b, true),
            Op::Select(a, k, b) if !holds && self.int_k(k) == Some((1, 1)) => both(a, b, false),
            _ => r,
        }
    }
}

/// `p` with its operands the other way round.
fn turned(p: u8) -> u8 {
    match p {
        pred::IUGT => pred::IULT,
        pred::IUGE => pred::IULE,
        pred::IULT => pred::IUGT,
        pred::IULE => pred::IUGE,
        pred::SGT => pred::SLT,
        pred::SGE => pred::SLE,
        pred::SLT => pred::SGT,
        pred::SLE => pred::SGE,
        p => p,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BITS: u32 = 3;
    const OPS: [Bin; 12] = [
        Bin::Add,
        Bin::Sub,
        Bin::Mul,
        Bin::UDiv,
        Bin::SDiv,
        Bin::URem,
        Bin::Shl,
        Bin::LShr,
        Bin::AShr,
        Bin::And,
        Bin::Or,
        Bin::Xor,
    ];

    fn ranges() -> Vec<Range> {
        let pairs = (0..=mask(BITS)).flat_map(|lo| (lo..=mask(BITS)).map(move |hi| (lo, hi)));
        pairs
            .flat_map(|(lo, hi)| (0..=BITS).map(move |low| Range::new(lo, hi, low)))
            .collect()
    }

    /// `x op y` in three bits; `None` where it has no result.
    fn result(op: Bin, x: u64, y: u64) -> Option<u64> {
        let (sx, sy) = (super::super::signed(BITS, x), super::super::signed(BITS, y));
        let r = match op {
            Bin::Add => x + y,
            Bin::Sub => x.wrapping_sub(y),
            Bin::Mul => x * y,
            Bin::UDiv => x.checked_div(y)?,
            Bin::SDiv => sx.checked_div(sy)? as u64,
            Bin::URem => x.checked_rem(y)?,
            Bin::Shl if y < u64::from(BITS) => x << y,
            Bin::LShr if y < u64::from(BITS) => x >> y,
            Bin::AShr if y < u64::from(BITS) => (sx >> y) as u64,
            Bin::And => x & y,
            Bin::Or => x | y,
            Bin::Xor => x ^ y,
            _ => return None,
        };
        Some(r & mask(BITS))
    }

    fn holds(p: u8, x: u64, y: u64) -> bool {
        let (sx, sy) = (super::super::signed(BITS, x), super::super::signed(BITS, y));
        match p {
            pred::EQ => x == y,
            pred::NE => x != y,
            pred::IUGT => x > y,
            pred::IUGE => x >= y,
            pred::IULT => x < y,
            pred::IULE => x <= y,
            pred::SGT => sx > sy,
            pred::SGE => sx >= sy,
            pred::SLT => sx < sy,
            _ => sx <= sy,
        }
    }

    /// Every operation, comparison, join and narrowing over every pair of ranges
    /// of three-bit numbers, against every pair of numbers in them.
    #[test]
    fn ranges_hold_every_result() {
        let within = |r: Range, x: u64| r.lo <= x && x <= r.hi && x & mask(r.low) == 0;
        for a in ranges() {
            for b in ranges() {
                let pairs = || {
                    (a.lo..=a.hi)
                        .flat_map(|x| (b.lo..=b.hi).map(move |y| (x, y)))
                        .filter(|&(x, y)| within(a, x) && within(b, y))
                };
                for op in OPS {
                    let r = a.arithmetic(op, b, BITS);
                    for (x, y) in pairs() {
                        if let Some(z) = result(op, x, y) {
                            assert!(
                                within(r, z),
                                "{x} {op:?} {y} = {z}, not in {r:?} of {a:?} and {b:?}"
                            );
                        }
                    }
                }
                let both = a.join(b);
                assert!(
                    pairs().all(|(x, y)| within(both, x) && within(both, y)),
                    "{a:?} and {b:?}: {both:?}"
                );
                for p in pred::EQ..=pred::SLE {
                    let (says, left) = (a.compare(p, b, BITS), a.narrowed(p, b, BITS));
                    for (x, y) in pairs() {
                        let h = holds(p, x, y);
                        assert!(
                            says.is_none_or(|s| s == h),
                            "{x} {p} {y} of {a:?} and {b:?}: {says:?}"
                        );
                        assert!(
                            !h || within(left, x),
                            "{x} {p} {y}: not in {left:?} of {a:?} and {b:?}"
                        );
                        assert_eq!(h, holds(turned(p), y, x));
                    }
                }
            }
        }
    }
}
