//! Mac (`WINMAC_JOIN_READS`, `emit::Options::join_reads`): reads of neighbouring dwords of a read-only buffer become
//! one read of up to four.
//!
//! The console's compiler reads what it needs when it needs it, and the lowering makes a call a dword of the scalar
//! loads:
//!
//! ```text
//! a = read(h, x + 32); ...; b = read(h, x + 36); ...; c = read(h, x + 44); d = read(h, x + 40)
//! abcd = read4(h, x + 32)
//! ```
//!
//! - Level 1: reads of one block, at most [`SPAN`] instructions apart.
//! - Level 2: also reads of a later block that a lane always comes to, once, after the first ([`Module::follows`]).
//!
//! Exact:
//!
//! - The joined read takes the very dwords the reads took, no other, in a lane that ran them all.
//! - Nothing that writes, and no barrier, stands between the first read and the others; the views are not UAVs. The
//!   same memory may be bound a second time for writing, which is why the first half is asked for as well.
//! - A read of one dword computes its place in 32 bits: past the last byte it goes on at 0. One read of four does not.
//!   So reads are joined only where the first of the four is known to lie so that the others don't pass that end
//!   ([`Place::fits`]): from the low bits of the place that are always 0 (an index times 16 and 12 are never past it), or
//!   from the largest value it can have. Where neither says so, the reads stay as they are.
//! - Past the end of a view a read of four may give 0 for dwords it still holds where the converter checks bounds, so
//!   the caller asks for this only where it does not (`WINMAC_METAL_BOUNDS=0`).
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use std::collections::{BTreeMap, HashMap};

use super::super::{Bin, Cast, Const, Inst, Module, Op, V, for_each_operand};
use super::{DEAD, Effect, Tree, successors};

/// How many instructions may stand between the first read and the last one joined to it: the dwords wait in registers.
const SPAN: usize = 64;
/// The blocks between two that are looked at (level 2).
const REGION: usize = 32;
/// The instructions a place is taken apart into, and those looked at for how large a number can be.
const STEPS: u32 = 48;

/// The sum of numbers times constants, and a constant, in 32 bits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Place {
    terms: BTreeMap<u32, u32>,
    at: u32,
}

/// What is known of a number: no larger than `most`, its `low` lowest bits 0.
#[derive(Clone, Copy, Debug)]
pub(super) struct Known {
    pub(super) most: u64,
    low: u32,
}

const ANY: Known = Known { most: u32::MAX as u64, low: 0 };

/// One read: `count` dwords from `at` on.
struct Read {
    load: u32,
    block: usize,
    pos: usize,
    at: u32,
    count: u32,
    extracts: Vec<u32>,
}

/// One call for `reads`, before the first of them.
struct Joined {
    block: usize,
    first: u32,
    /// From the first read's place to the joined one's.
    back: u32,
    count: u32,
    /// An extract, and its dword now.
    extracts: Vec<(u32, u32)>,
}

impl Module {
    /// Runs the pass; how many reads went.
    pub(crate) fn join_reads(&mut self, level: u8) -> usize {
        self.join_reads_within(level, SPAN)
    }

    pub(super) fn join_reads_within(&mut self, level: u8, span: usize) -> usize {
        if level == 0 || self.blocks.is_empty() {
            return 0;
        }
        let tree = self.dominator_tree();
        let groups = self.reads_by_view(&tree);
        if groups.is_empty() {
            return 0;
        }
        let effects = self.effects();
        let mut number = vec![usize::MAX; self.blocks.len()];
        for (k, &b) in tree.order.iter().enumerate() {
            number[b] = k;
        }
        let (mut plans, mut gone) = (Vec::new(), 0);
        for (terms, mut reads) in groups {
            reads.sort_by_key(|r| (number[r.block], r.pos));
            let mut taken = vec![false; reads.len()];
            for lead in 0..reads.len() {
                if taken[lead] {
                    continue;
                }
                let first = &reads[lead];
                // Those that could join it, itself among them.
                let near: Vec<usize> = (lead..reads.len())
                    .filter(|&k| !taken[k])
                    .filter(|&k| {
                        let r = &reads[k];
                        // (Cheap first: nothing further than three dwords away fits.)
                        let far = r.at.wrapping_sub(first.at);
                        far.wrapping_add(12) <= 24
                            && far % 4 == 0
                            && if r.block == first.block {
                                r.pos - first.pos <= span
                                    && self.still(&effects, r.block, first.pos, r.pos)
                            } else {
                                level > 1 && self.follows(&tree, &effects, first, r, span)
                            }
                    })
                    .collect();
                if near.len() < 2 {
                    continue;
                }
                let mut best: Option<(usize, u32, u32, Vec<usize>)> = None;
                for count in (first.count..=4).rev() {
                    for before in 0..=count - first.count {
                        let start = first.at.wrapping_sub(4 * before);
                        let all: Vec<usize> = (near.iter().copied())
                            .filter(|&k| {
                                let from = reads[k].at.wrapping_sub(start) / 4;
                                reads[k].at.wrapping_sub(start) < 16 && from + reads[k].count <= count
                            })
                            .collect();
                        let covered = all.iter().fold(0u32, |set, &k| {
                            set | ((1 << reads[k].count) - 1) << (reads[k].at.wrapping_sub(start) / 4)
                        });
                        if all.len() < 2
                            || covered != (1 << count) - 1
                            || best.as_ref().is_some_and(|b| b.0 >= all.len())
                            || !(Place { terms: terms.clone(), at: start }).fits(self, 4 * count)
                        {
                            continue;
                        }
                        best = Some((all.len(), start, count, all));
                    }
                }
                let Some((n, start, count, all)) = best else { continue };
                let mut extracts = Vec::new();
                for &k in &all {
                    taken[k] = true;
                    let shift = reads[k].at.wrapping_sub(start) / 4;
                    for &e in &reads[k].extracts {
                        if let Op::Extract(_, lane) = self.insts[e as usize].op {
                            extracts.push((e, lane + shift));
                        }
                    }
                }
                gone += n - 1;
                let first = &reads[lead];
                let back = start.wrapping_sub(first.at);
                plans.push(Joined { block: first.block, first: first.load, back, count, extracts });
            }
        }
        for plan in plans {
            self.join_as(plan);
        }
        if gone != 0 {
            self.optimise(DEAD);
        }
        gone
    }

    fn join_as(&mut self, plan: Joined) {
        let old = self.insts[plan.first as usize].clone();
        let Op::Call(f, mut args) = old.op else { return };
        let mut made = Vec::new();
        // Which operand the place is, as [`Module::reads_by_view`] took it.
        let which = if self.is_undefined(args[3]) { 2 } else { 3 };
        if plan.back != 0 {
            let place = args[which];
            args[which] = match self.int_value(place) {
                Some(k) => self.i32((k as u32).wrapping_add(plan.back)),
                None => {
                    let back = self.i32(plan.back);
                    made.push(self.insts.len() as u32);
                    let ty = self.type_of(place);
                    self.insts.push(Inst { ty, op: Op::Bin(Bin::Add, place, back) });
                    V::Inst(self.insts.len() as u32 - 1)
                }
            };
        }
        args[4] = self.i8((1 << plan.count) - 1);
        let load = self.insts.len() as u32;
        self.insts.push(Inst { ty: old.ty, op: Op::Call(f, args) });
        made.push(load);
        let body = &mut self.blocks[plan.block].body;
        if let Some(at) = body.iter().position(|&i| i == plan.first) {
            body.splice(at..at, made);
        }
        for (e, dword) in plan.extracts {
            self.insts[e as usize].op = Op::Extract(V::Inst(load), dword);
        }
    }

    fn is_undefined(&self, v: V) -> bool {
        matches!(v, V::Const(c) if matches!(self.consts[c as usize].1, Const::Undef))
    }

    /// Whether `v` is the `annotateHandle` of a raw or structured buffer view that is not a UAV.
    fn view_only_read(&self, v: V) -> bool {
        let V::Inst(i) = v else { return false };
        let Op::Call(f, args) = &self.insts[i as usize].op else { return false };
        if self.funcs[*f as usize].name != "dx.op.annotateHandle" || args.len() != 3 {
            return false;
        }
        let V::Const(c) = args[2] else { return false };
        let Const::Aggregate(fields) = &self.consts[c as usize].1 else { return false };
        // Resource kind 11 is a raw buffer, 12 a structured one; bit 12 says it is a UAV.
        fields.first().is_some_and(|&p| {
            matches!(self.consts[p as usize].1, Const::Int(p) if matches!(p & 0x10ff, 11 | 12))
        })
    }

    /// The reads that may be joined, by function, view, index and what their places have in common; only where there
    /// are two or more.
    fn reads_by_view(&self, tree: &Tree) -> Vec<(BTreeMap<u32, u32>, Vec<Read>)> {
        let mut users: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut reads: Vec<(u32, usize, usize)> = Vec::new();
        for &b in &tree.order {
            for (pos, &i) in self.blocks[b].body.iter().enumerate() {
                if let Op::Call(f, args) = &self.insts[i as usize].op
                    && args.len() == 6
                    && matches!(
                        self.funcs[*f as usize].name.as_str(),
                        "dx.op.rawBufferLoad.f32" | "dx.op.rawBufferLoad.i32"
                    )
                    && self.int_value(args[5]) == Some(4)
                    && self.view_only_read(args[1])
                {
                    users.insert(i, Vec::new());
                    reads.push((i, b, pos));
                }
            }
        }
        if reads.len() < 2 {
            return Vec::new();
        }
        let mut other = Vec::new();
        for &b in &tree.order {
            for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                let op = &self.insts[i as usize].op;
                for_each_operand(op, |v| {
                    if let V::Inst(u) = v
                        && let Some(list) = users.get_mut(&u)
                    {
                        match op {
                            Op::Extract(_, 0..=3) => list.push(i),
                            _ => other.push(u),
                        }
                    }
                });
            }
        }
        for u in other {
            users.remove(&u);
        }
        type Key = (u32, V, Option<V>, Vec<(u32, u32)>);
        let mut groups: BTreeMap<usize, (BTreeMap<u32, u32>, Vec<Read>)> = BTreeMap::new();
        let mut names: HashMap<Key, usize> = HashMap::new();
        for (load, block, pos) in reads {
            let Some(extracts) = users.remove(&load) else { continue };
            let Op::Call(f, args) = &self.insts[load as usize].op else { continue };
            let count = match self.int_value(args[4]) {
                Some(1) => 1,
                Some(3) => 2,
                Some(7) => 3,
                _ => continue,
            };
            let within = |&e: &u32| matches!(self.insts[e as usize].op, Op::Extract(_, n) if n < count);
            if !extracts.iter().all(within) {
                continue;
            }
            let (index, place) =
                if self.is_undefined(args[3]) { (None, args[2]) } else { (Some(args[2]), args[3]) };
            if self.int_bits(self.type_of(place)) != Some(32) || self.is_undefined(place) {
                continue;
            }
            let mut p = Place::default();
            self.take_place_apart(place, 1, &mut STEPS.clone(), &mut p);
            p.terms.retain(|_, k| *k != 0);
            let key = (*f, args[1], index, p.terms.iter().map(|(&i, &k)| (i, k)).collect());
            let next = names.len();
            let name = *names.entry(key).or_insert(next);
            let group = groups.entry(name).or_insert_with(|| (p.terms.clone(), Vec::new()));
            group.1.push(Read { load, block, pos, at: p.at, count, extracts });
        }
        groups.into_values().filter(|g| g.1.len() > 1).collect()
    }

    /// Adds `v` times `times` to `p`, in 32 bits.
    fn take_place_apart(&self, v: V, times: u32, steps: &mut u32, p: &mut Place) {
        if let Some(k) = self.int_value(v) {
            p.at = p.at.wrapping_add(times.wrapping_mul(k as u32));
            return;
        }
        let V::Inst(i) = v else {
            // (No other 32-bit value is there; a wrong guess would only be a place of its own.)
            return;
        };
        if let Some(left) = steps.checked_sub(1)
            && let Op::Bin(op, x, y) = self.insts[i as usize].op
        {
            *steps = left;
            let (kx, ky) = (self.int_value(x).map(|k| k as u32), self.int_value(y).map(|k| k as u32));
            match (op, kx, ky) {
                (Bin::Add, ..) => {
                    self.take_place_apart(x, times, steps, p);
                    return self.take_place_apart(y, times, steps, p);
                }
                (Bin::Sub, ..) => {
                    self.take_place_apart(x, times, steps, p);
                    return self.take_place_apart(y, times.wrapping_neg(), steps, p);
                }
                (Bin::Shl, _, Some(k)) if k < 32 => return self.take_place_apart(x, times << k, steps, p),
                (Bin::Mul, _, Some(k)) => return self.take_place_apart(x, times.wrapping_mul(k), steps, p),
                (Bin::Mul, Some(k), _) => return self.take_place_apart(y, times.wrapping_mul(k), steps, p),
                // `or` with bits the number never has is a sum.
                (Bin::Or, _, Some(k)) if self.is_clear(x, k) => {
                    self.take_place_apart(x, times, steps, p);
                    p.at = p.at.wrapping_add(times.wrapping_mul(k));
                    return;
                }
                (Bin::Or, Some(k), _) if self.is_clear(y, k) => {
                    self.take_place_apart(y, times, steps, p);
                    p.at = p.at.wrapping_add(times.wrapping_mul(k));
                    return;
                }
                _ => {}
            }
        }
        let k = p.terms.entry(i).or_insert(0);
        *k = k.wrapping_add(times);
    }

    /// Whether the bits `k` of `v` are always 0, by its low ones.
    fn is_clear(&self, v: V, k: u32) -> bool {
        u64::from(k) < 1 << self.known_bits(v, &mut STEPS.clone()).low
    }

    /// What is known of the integer `v` of up to 32 bits.
    pub(super) fn known_bits(&self, v: V, steps: &mut u32) -> Known {
        let Some(bits) = self.int_bits(self.type_of(v)).filter(|&b| b <= 32) else { return ANY };
        let top = (1u64 << bits) - 1;
        if let Some(k) = self.int_value(v) {
            let k = k as u64 & top;
            return Known { most: k, low: k.trailing_zeros().min(32) };
        }
        let any = Known { most: top, low: 0 };
        let (V::Inst(i), Some(left)) = (v, steps.checked_sub(1)) else { return any };
        *steps = left;
        let join = |x: Known, y: Known| Known { most: x.most.max(y.most), low: x.low.min(y.low) };
        // Every bit up to the highest set.
        let filled = |x: u64| if x == 0 { 0 } else { u64::MAX >> x.leading_zeros() };
        let k = match &self.insts[i as usize].op {
            &Op::Bin(op, x, y) => {
                let (a, b) = (self.known_bits(x, steps), self.known_bits(y, steps));
                let by = self.int_value(y).map(|k| k as u64 & top);
                let low = a.low.min(b.low);
                match (op, by) {
                    (Bin::Add, _) => Known { most: a.most + b.most, low },
                    (Bin::Sub, _) => Known { most: top, low },
                    (Bin::Or | Bin::Xor, _) => Known { most: filled(a.most | b.most), low },
                    (Bin::And, _) => Known { most: a.most.min(b.most), low: a.low.max(b.low) },
                    (Bin::Mul, _) => Known { most: a.most * b.most, low: (a.low + b.low).min(32) },
                    (Bin::Shl, Some(n)) if n < u64::from(bits) => {
                        Known { most: a.most << n, low: (a.low + n as u32).min(32) }
                    }
                    (Bin::LShr, Some(n)) if n < u64::from(bits) => {
                        Known { most: a.most >> n, low: a.low.saturating_sub(n as u32) }
                    }
                    (Bin::URem, Some(n)) if n > 0 => Known { most: a.most.min(n - 1), low },
                    (Bin::UDiv, Some(n)) if n > 0 => Known { most: a.most / n, low: 0 },
                    _ => any,
                }
            }
            &Op::Select(_, x, y) => join(self.known_bits(x, steps), self.known_bits(y, steps)),
            &Op::Cast(Cast::ZExt, x) => self.known_bits(x, steps),
            // Another lane's value of the same.
            Op::Call(f, args) if self.funcs[*f as usize].name == "dx.op.waveReadLaneFirst.i32" => {
                self.known_bits(args[1], steps)
            }
            Op::Phi(from) if from.len() <= 4 => (from.iter())
                .map(|&(x, _)| self.known_bits(x, steps))
                .reduce(join)
                .unwrap_or(any),
            _ => any,
        };
        // Too large to say: it may have gone round.
        let most = if k.most > top { top } else { k.most };
        Known { most, low: k.low }
    }

    /// Whether nothing in `body[from..to]` of block `b` writes or meets.
    fn still(&self, effects: &[Effect], b: usize, from: usize, to: usize) -> bool {
        self.blocks[b].body[from..to].iter().all(|&i| !self.has_effect(effects, i))
    }

    /// Whether every lane that runs `a` comes to `b`, in a later block, before it runs `a` again, comes to it only so,
    /// once each time, and past nothing that writes or meets, within `span` instructions.
    fn follows(&self, tree: &Tree, effects: &[Effect], a: &Read, b: &Read, span: usize) -> bool {
        let tail = self.blocks[a.block].body.len();
        let mut length = tail - a.pos + b.pos;
        if length > span
            || !self.still(effects, a.block, a.pos + 1, tail)
            || !self.still(effects, b.block, 0, b.pos)
        {
            return false;
        }
        // Forward from `a`: every way leads to `b`, none out and none back to `a`.
        let mut region = vec![a.block];
        let mut k = 0;
        while k < region.len() {
            let next = successors(self.blocks[region[k]].term);
            if next.iter().len() == 0 || region.len() > REGION {
                return false;
            }
            for &s in next.iter() {
                if s == a.block {
                    return false;
                }
                if s != b.block && !region.contains(&s) {
                    let body = &self.blocks[s].body;
                    length += body.len();
                    if length > span || !self.still(effects, s, 0, body.len()) {
                        return false;
                    }
                    region.push(s);
                }
            }
            k += 1;
        }
        // Every way into the region, and into `b`, is from the region: `a` has run, and just once since.
        (region[1..].iter().chain([&b.block]))
            .all(|&r| r != 0 && tree.preds[r].iter().all(|p| region.contains(p)))
    }
}

impl Place {
    /// Whether `bytes` bytes from here on lie below 2^32, whatever the terms are.
    fn fits(&self, m: &Module, bytes: u32) -> bool {
        let end = 1u64 << 32;
        let (mut low, mut most) = (32, u64::from(self.at) + u64::from(bytes));
        for (&i, &times) in &self.terms {
            let k = m.known_bits(V::Inst(i), &mut STEPS.clone());
            low = low.min(k.low + times.trailing_zeros());
            most = most.saturating_add(k.most.saturating_mul(times.into()));
        }
        // The terms' sum is a multiple of `1 << low`, and stays one in 32 bits: what starts and ends between two such
        // multiples does not pass the last.
        let step = 1u64 << low;
        most <= end || u64::from(self.at) % step + u64::from(bytes) <= step
    }
}

#[cfg(test)]
mod tests {
    use super::super::check;
    use super::*;
    use crate::emit::bitcode::{Attr, Term, Ty, pred};

    /// A program of raw reads: `x` is a number nothing is known of.
    struct Kit {
        m: Module,
        t: Ty,
        b: usize,
        load: V,
        put: V,
        annotate: (V, V, Ty),
        x: V,
    }

    fn kit() -> Kit {
        let mut m = Module::default();
        let (i8t, t, f32t, void) = (m.int(8), m.int(32), m.float(), m.void());
        let two = m.func_ty(t, vec![t, t]);
        m.ptr(two);
        let input = m.function("dx.op.loadInput.i32", two, Some(Attr::ReadNone), false);
        let i8p = m.ptr(i8t);
        let handle = m.named_struct("dx.types.Handle", vec![i8p]);
        let props = m.named_struct("dx.types.ResourceProperties", vec![t, t]);
        let ret = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, t]);
        let ty = m.func_ty(handle, vec![t, handle, props]);
        m.ptr(ty);
        let annotate = m.function("dx.op.annotateHandle", ty, Some(Attr::ReadNone), false);
        let ty = m.func_ty(ret, vec![t, handle, t, t, i8t, t]);
        m.ptr(ty);
        let load = m.function("dx.op.rawBufferLoad.f32", ty, Some(Attr::ReadOnly), false);
        let ty = m.func_ty(void, vec![f32t]);
        m.ptr(ty);
        let put = m.function("dx.op.rawBufferStore.f32", ty, Some(Attr::NoUnwind), false);
        let b = m.new_block();
        let (zero, raw) = (m.i32(0), m.undef(handle));
        let x = m.call(b, input, vec![zero, zero]);
        Kit { m, t, b, load, put, annotate: (annotate, raw, props), x }
    }

    impl Kit {
        fn view(&mut self, kind: u32) -> V {
            let (annotate, raw, props) = self.annotate;
            let (kind, zero, code) = (self.m.i32(kind), self.m.i32(0), self.m.i32(216));
            let word = self.m.aggregate(props, &[kind, zero]);
            self.m.call(self.b, annotate, vec![code, raw, word])
        }

        fn op(&mut self, op: Bin, x: V, k: u32) -> V {
            let k = self.m.i32(k);
            self.m.bin(self.b, op, x, k)
        }

        /// `count` dwords at `at`, or in record `index` at `at`.
        fn read(&mut self, view: V, index: Option<V>, at: V, count: u32) -> Vec<V> {
            let none = self.m.undef(self.t);
            let (first, second) = index.map_or((at, none), |i| (i, at));
            let (code, mask, four) = (self.m.i32(139), self.m.i8((1 << count) - 1), self.m.i32(4));
            let r = self.m.call(self.b, self.load, vec![code, view, first, second, mask, four]);
            (0..count).map(|k| self.m.extract(self.b, r, k)).collect()
        }

        /// The dwords `at` of row `x * times`, a read each.
        fn row(&mut self, view: V, times: u32, at: &[u32]) -> Vec<V> {
            let x = self.x;
            let row = self.op(Bin::Mul, x, times);
            at.iter()
                .flat_map(|&k| {
                    let place = self.op(Bin::Add, row, k);
                    self.read(view, None, place, 1)
                })
                .collect()
        }

        fn put(&mut self, all: &[V]) {
            for &x in all {
                self.m.call(self.b, self.put, vec![x]);
            }
        }

        fn go(&mut self, to: usize) {
            self.m.terminate(self.b, Term::Br(to));
            self.b = to;
        }

        fn end(mut self) -> Module {
            self.m.terminate(self.b, Term::Ret);
            check::ssa(&self.m).unwrap();
            self.m
        }
    }

    fn reads(m: &Module) -> usize {
        let reached = m.reached();
        let is = |&i: &u32| matches!(&m.insts[i as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name.contains("rawBufferLoad"));
        m.blocks.iter().zip(reached).filter(|b| b.1).map(|(b, _)| b.body.iter().filter(|i| is(i)).count()).sum()
    }

    /// Joins at `level`: how many reads are left. The program does what it did.
    fn joined(mut m: Module, level: u8) -> usize {
        let run = |m: &Module| (0..16).map(|s| check::run(m, s)).collect::<Vec<_>>();
        let before = run(&m);
        let had = reads(&m);
        let gone = m.join_reads(level);
        check::ssa(&m).unwrap();
        assert!(run(&m) == before);
        assert_eq!(reads(&m), had - gone);
        m.write();
        had - gone
    }

    #[test]
    fn dwords_of_one_row_are_one_read_in_any_order() {
        for at in [[0, 4, 8, 12], [12, 0, 8, 4], [44, 36, 32, 40]] {
            let mut k = kit();
            let view = k.view(11);
            let all = k.row(view, 48, &at);
            k.put(&all);
            assert_eq!(joined(k.end(), 1), 1, "{at:?}");
        }
    }

    /// Rows of 12 bytes: the last row's dwords could lie on both sides of the end of 32 bits. Rows of 8: pairs can't.
    #[test]
    fn what_could_pass_the_end_of_32_bits_stays_apart() {
        for (times, at, left) in [
            (12, vec![0, 4, 8], 3),
            (4, vec![0, 4], 2),
            (8, vec![0, 4, 8, 12], 2),
            (8, vec![4, 8], 2),
            (16, vec![8, 12, 16, 20], 2),
            (16, vec![0, 8, 12], 2),
        ] {
            let mut k = kit();
            let view = k.view(11);
            let all = k.row(view, times, &at);
            k.put(&all);
            assert_eq!(joined(k.end(), 2), left, "{times} {at:?}");
        }
        // The same rows of 12, of an index known to be small.
        let mut k = kit();
        let view = k.view(11);
        let x = k.x;
        k.x = k.op(Bin::And, x, 0xFFFF);
        let all = k.row(view, 12, &[0, 4, 8]);
        k.put(&all);
        assert_eq!(joined(k.end(), 1), 1);
    }

    /// The interpreter sees a joined read that passes that end: the checks above are worth something.
    #[test]
    fn a_wrong_join_is_seen() {
        let program = |joined: bool| {
            let mut k = kit();
            let view = k.view(11);
            let (end, start) = (k.m.i32(u32::MAX - 3), k.m.i32(0));
            let mut all = k.read(view, None, end, 1 + u32::from(joined));
            if !joined {
                all.extend(k.read(view, None, start, 1));
            }
            k.put(&all);
            k.end()
        };
        assert!(check::run(&program(true), 3) != check::run(&program(false), 3));
        assert_eq!(self::joined(program(false), 2), 2);
    }

    #[test]
    fn stores_writable_views_and_other_readers_keep_reads_apart() {
        // A store between.
        let mut k = kit();
        let view = k.view(11);
        let a = k.row(view, 16, &[0]);
        k.put(&a);
        let b = k.row(view, 16, &[4]);
        k.put(&b);
        assert_eq!(joined(k.end(), 2), 2);
        // A view the program may write through.
        let mut k = kit();
        let view = k.view(11 | 1 << 12);
        let all = k.row(view, 16, &[0, 4]);
        k.put(&all);
        assert_eq!(joined(k.end(), 2), 2);
        // Two views.
        let mut k = kit();
        let (one, two) = (k.view(11), k.view(12));
        let (a, b) = (k.row(one, 16, &[0]), k.row(two, 16, &[4]));
        k.put(&[a[0], b[0]]);
        assert_eq!(joined(k.end(), 2), 2);
    }

    #[test]
    fn records_and_reads_of_several_dwords_join() {
        let mut k = kit();
        let view = k.view(12);
        let (x, at, next) = (k.x, k.m.i32(20), k.m.i32(32));
        let mut all = k.read(view, Some(x), at, 3);
        all.extend(k.read(view, Some(x), next, 1));
        // Another record.
        let other = k.op(Bin::Add, x, 1);
        let at = k.m.i32(36);
        all.extend(k.read(view, Some(other), at, 1));
        k.put(&all);
        assert_eq!(joined(k.end(), 1), 2);
        // `or` in place of a sum, and the index times 32 as a shift.
        let mut k = kit();
        let (view, x) = (k.view(11), k.x);
        let row = k.op(Bin::Shl, x, 5);
        let (a, b) = (k.op(Bin::Or, row, 20), k.op(Bin::Or, row, 16));
        let mut all = k.read(view, None, a, 1);
        all.extend(k.read(view, None, b, 1));
        k.put(&all);
        assert_eq!(joined(k.end(), 1), 1);
    }

    #[test]
    fn a_read_behind_a_branch_that_comes_together_joins_at_level_two() {
        // `store`: one arm writes.
        for (store, left) in [(false, 1), (true, 2)] {
            for level in 1..=2 {
                let mut k = kit();
                let view = k.view(11);
                let a = k.row(view, 16, &[8]);
                let [yes, no, join] = [0; 3].map(|_| k.m.new_block());
                let (x, zero) = (k.x, k.m.i32(0));
                let c = k.m.cmp(k.b, pred::EQ, x, zero);
                k.m.terminate(k.b, Term::CondBr(c, yes, no));
                k.b = yes;
                if store {
                    k.put(&a);
                }
                k.go(join);
                k.m.terminate(no, Term::Br(join));
                let b = k.row(view, 16, &[0, 4]);
                k.put(&[a[0], b[0], b[1]]);
                let left = if level == 1 { 2 } else { left };
                assert_eq!(joined(k.end(), level), left, "{store} {level}");
            }
        }
    }

    /// A read only some lanes come to, one a loop makes again, and one before a loop stay where they are.
    #[test]
    fn reads_not_made_together_stay_apart() {
        // Behind one side of a branch.
        let mut k = kit();
        let view = k.view(11);
        let a = k.row(view, 16, &[0]);
        let (yes, join) = (k.m.new_block(), k.m.new_block());
        let (x, zero) = (k.x, k.m.i32(0));
        let c = k.m.cmp(k.b, pred::EQ, x, zero);
        k.m.terminate(k.b, Term::CondBr(c, yes, join));
        k.b = yes;
        let b = k.row(view, 16, &[4]);
        k.put(&b);
        k.go(join);
        k.put(&a);
        assert_eq!(joined(k.end(), 2), 2);
        // Before a loop, in it (after a store of the round before), and behind it.
        let mut k = kit();
        let view = k.view(11);
        let a = k.row(view, 16, &[0]);
        let (head, exit) = (k.m.new_block(), k.m.new_block());
        let entry = k.b;
        k.go(head);
        let n = k.m.phi(head, k.t);
        let b = k.row(view, 16, &[4]);
        k.put(&b);
        let next = k.op(Bin::Add, n, 1);
        let (zero, three) = (k.m.i32(0), k.m.i32(3));
        k.m.set_phi(n, vec![(zero, entry), (next, head)]);
        let more = k.m.cmp(head, pred::IULT, next, three);
        k.m.terminate(head, Term::CondBr(more, head, exit));
        k.b = exit;
        let c = k.row(view, 16, &[8]);
        k.put(&[a[0], c[0]]);
        assert_eq!(joined(k.end(), 2), 3);
    }
}
