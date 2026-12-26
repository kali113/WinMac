//! [`LANES`](super::LANES): each lane goes round the work it does not need.
//!
//! Lanes already branch on their own bit of the console's masks. Two kinds of code are still run by lanes that throw the
//! result away:
//!
//! - what a guarded instruction computes. The lowering computes it in every lane and chooses afterwards, and [`need`]
//!   (super::need) may have taken that choice away again, because only lanes under the guard read it. In a program whose
//!   skips were opened for its hand-overs (`emit::walk`) whole stretches between two hand-overs are such code: a pixel
//!   that left early still reads the textures of the ones that did not.
//! - a region behind a branch on something the whole wave shares (a flag of a constant buffer), whose results only some
//!   lanes read.
//!
//! [`need`](super::need) already says, for every value, which conditions hold wherever it is read. Here
//!
//! - instructions of a block whose values matter only under one condition go behind a branch on it, together:
//!
//! ```text
//! x = <reads, arithmetic>             br e, arm, on
//! y = x * 2                     =>    arm: x = ..; y = ..; br on
//! m = and e, (y < 1)                  on:  y' = phi [y, arm], [0, b]
//!                                          m = and e, (y' < 1)
//! ```
//!
//! - a branch around a region whose results matter only under a condition asks for that condition too.
//!
//! Exact: what moves has no effect, does not depend on which lanes run it (no wave or quad operation, no implicit
//! derivative) and moves past no store, atomic or barrier. A lane outside gets 0 for it, which by `need` nothing it does
//! for good reads. An address or a divisor made of such a value is only ever used behind the same branch.
//!
//! No vote over the wave: a SIMD group goes round a block that none of its lanes takes by itself, and in a block only
//! some take the others read no memory.
//!
//! The idea is adapted from earlier GPL-3.0-or-later projects (see NOTICE), which turn a wave's votes back into the lanes'
//! own branches; here no branch votes, so it starts from the values.

use std::collections::HashMap;

use super::super::{Bin, Const, Inst, Module, Op, Term, TypeDef, V, for_each_operand, successors};
use super::logic::{Lit, NO_BIT};
use super::need::{Need, Needs};
use super::{Effect, Tree};

/// The least a stretch must cost to get a branch of its own ([`Module::cost`]'s units).
const LEAST: u32 = 24;
/// Without a texture read or this many others, the least instructions.
const LEAST_READS: u32 = 3;
const LEAST_INSTS: usize = 18;
/// [`Module::cost`] of a texture read.
const TEXTURE: u32 = 10;
/// Conditions tried for one block, by what they could save.
const TRIED: usize = 6;
/// Rounds: a stretch moved for one condition may hold another for a narrower one.
const ROUNDS: usize = 4;
/// Blocks past which a program is left alone.
const MAX_BLOCKS: usize = 4096;

/// Instructions that go behind one branch: places in their block's body, and the place the branch stands before.
struct Stretch {
    moved: Vec<usize>,
    at: usize,
}

/// The branches one block gets, all on one condition.
struct Arms {
    block: usize,
    cond: V,
    /// Whether the arm is run where `cond` holds.
    holds: bool,
    stretches: Vec<Stretch>,
    cost: u32,
}

/// A branch to narrow: its block, the side its region is on, the condition, and whether that holds there.
type Narrowed = (usize, usize, V, bool);

/// What a stretch costs.
#[derive(Default)]
struct Cost {
    all: u32,
    textures: u32,
    reads: u32,
    insts: usize,
}

impl Cost {
    fn worth(&self, least: u32) -> bool {
        self.all >= least
            && (least < LEAST || self.textures > 0 || self.reads >= LEAST_READS || self.insts >= LEAST_INSTS)
    }
}

/// The values that are a condition, by its node: `(instruction, whether it is the opposite)`, in dominator preorder.
type Made = HashMap<Lit, Vec<(u32, bool)>>;

/// What the module's branches and stretches are found with.
struct Finder<'a> {
    m: &'a Module,
    need: Need<'a>,
    needs: Needs,
    effects: Vec<Effect>,
    /// Per instruction: its place in its block's body (joins: none).
    place: Vec<usize>,
    /// Per instruction: who reads it (`None`: a join or a branch does).
    users: Vec<Vec<Option<u32>>>,
    made: Made,
    least: u32,
}

const JOIN: usize = usize::MAX;

impl Module {
    /// Runs the pass; returns how many branches it added or narrowed.
    pub(super) fn skip_unneeded(&mut self) -> usize {
        self.skip_unneeded_from(LEAST)
    }

    /// [`Module::skip_unneeded`] for work that costs `least` or more (tests: 1, all there is).
    pub(super) fn skip_unneeded_from(&mut self, least: u32) -> usize {
        let mut count = 0;
        for _ in 0..ROUNDS {
            if self.blocks.is_empty() || self.blocks.len() > MAX_BLOCKS {
                break;
            }
            let tree = self.dominator_tree();
            let Some((arms, narrowed)) = Finder::new(self, &tree, least).map(|f| f.find(&tree)) else {
                break;
            };
            if arms.is_empty() && narrowed.is_empty() {
                break;
            }
            count += arms.iter().map(|a| a.stretches.len()).sum::<usize>() + narrowed.len();
            for (b, entry, cond, holds) in narrowed {
                self.narrow(b, entry, cond, holds);
            }
            for a in arms {
                self.split(a);
            }
        }
        count
    }

    /// What running `i` costs, about; `None`: it may not move (it has an effect, reads other lanes, takes a derivative, or
    /// is not known).
    fn cost(&self, i: u32) -> Option<u32> {
        let (f, args) = match &self.insts[i as usize].op {
            Op::Bin(Bin::SDiv | Bin::UDiv | Bin::URem, ..) => return Some(2),
            Op::Bin(..) | Op::Cast(..) | Op::Cmp(..) | Op::Select(..) | Op::Extract(..) | Op::Gep(..) => {
                return Some(1);
            }
            Op::Load(_) => return Some(2),
            Op::Call(f, args) => (*f as usize, args),
            _ => return None,
        };
        let name = self.funcs[f].name.strip_prefix("dx.op.")?;
        Some(match name.split('.').next()? {
            // The level or the gradients are given: no implicit derivative.
            "textureLoad" | "sampleLevel" | "sampleGrad" | "sampleCmpLevelZero" | "textureGather" | "textureGatherCmp" => {
                TEXTURE
            }
            "rawBufferLoad" | "bufferLoad" => 4,
            "cbufferLoadLegacy" | "dot2" | "dot3" | "dot4" => 2,
            // The opcode says which: 83 to 86 are the derivatives.
            "unary" => match self.int_k(*args.first()?)?.1 {
                83..=86 => return None,
                12..=25 => 2,
                _ => 1,
            },
            "createHandleFromBinding" | "createHandleFromHeap" | "annotateHandle" | "getDimensions" | "binary"
            | "tertiary" | "unaryBits" | "isSpecialFloat" | "legacyF16ToF32" | "legacyF32ToF16" => 1,
            _ => return None,
        })
    }

    /// Whether a join may hold values of `i`'s type.
    fn joins(&self, i: u32) -> bool {
        matches!(
            self.types[self.insts[i as usize].ty.0 as usize],
            TypeDef::Int(_) | TypeDef::Float | TypeDef::Half
        )
    }

    /// Makes the branch of block `b` to `entry` ask for `cond` (or its opposite) too.
    fn narrow(&mut self, b: usize, entry: usize, cond: V, holds: bool) {
        let Some(Term::CondBr(c, t, f)) = self.blocks[b].term else { return };
        // Enter where `c` (or not) and the condition: on the other side of the branch, by the opposites.
        let set = self.bool(true);
        let side = if holds == (entry == t) { cond } else { self.bin(b, Bin::Xor, cond, set) };
        let both = self.bin(b, if entry == t { Bin::And } else { Bin::Or }, c, side);
        self.blocks[b].term = Some(Term::CondBr(both, t, f));
    }

    /// Splits a block at its stretches, the last first.
    fn split(&mut self, a: Arms) {
        let body = std::mem::take(&mut self.blocks[a.block].body);
        let mut moved = vec![false; body.len()];
        a.stretches.iter().flat_map(|s| &s.moved).for_each(|&n| moved[n] = true);
        // What a lane outside has in place of each value: a join per value a later instruction reads.
        let mut joined: HashMap<V, V> = HashMap::new();
        let mut parts: Vec<(usize, usize, Vec<u32>)> = Vec::new();
        for s in &a.stretches {
            let (arm, on) = (self.new_block(), self.new_block());
            let insts: Vec<u32> = s.moved.iter().map(|&n| body[n]).collect();
            parts.push((arm, on, insts));
        }
        // Read outside its own arm?
        let mut home: HashMap<u32, usize> = HashMap::new();
        for (k, (_, _, insts)) in parts.iter().enumerate() {
            insts.iter().for_each(|&i| {
                home.insert(i, k);
            });
        }
        let mut outside: Vec<u32> = Vec::new();
        {
            let mut read = |v: V, by: Option<usize>| {
                if let V::Inst(i) = v
                    && let Some(&k) = home.get(&i)
                    && by != Some(k)
                    && !outside.contains(&i)
                {
                    outside.push(i);
                }
            };
            for (b, blk) in self.blocks.iter().enumerate() {
                let insts = if b == a.block { &body } else { &blk.body };
                for &i in blk.phis.iter().chain(insts) {
                    let by = home.get(&i).copied();
                    for_each_operand(&self.insts[i as usize].op, |v| read(v, by));
                }
                if let Some(Term::CondBr(c, ..)) = blk.term {
                    read(c, None);
                }
            }
        }
        // The block's own end goes to the last part.
        let term = self.blocks[a.block].term.take();
        let mut from = a.block;
        let mut start = 0;
        for (s, (arm, on, insts)) in a.stretches.iter().zip(&parts) {
            self.blocks[from].body = (start..s.at).filter(|&n| !moved[n]).map(|n| body[n]).collect();
            self.blocks[from].term =
                Some(if a.holds { Term::CondBr(a.cond, *arm, *on) } else { Term::CondBr(a.cond, *on, *arm) });
            self.blocks[*arm].body = insts.clone();
            self.blocks[*arm].term = Some(Term::Br(*on));
            for &i in insts.iter().filter(|i| outside.contains(i)) {
                let ty = self.insts[i as usize].ty;
                let none = match self.types[ty.0 as usize] {
                    TypeDef::Int(_) => self.int_const(ty, 0),
                    _ => self.constant(ty, Const::Float(0)),
                };
                let phi = self.phi(*on, ty);
                self.set_phi(phi, vec![(V::Inst(i), *arm), (none, from)]);
                joined.insert(V::Inst(i), phi);
            }
            (from, start) = (*on, s.at);
        }
        self.blocks[from].body = (start..body.len()).filter(|&n| !moved[n]).map(|n| body[n]).collect();
        self.blocks[from].term = term;
        let mut after = successors(term).to_vec();
        after.dedup();
        for s in after {
            for n in 0..self.blocks[s].phis.len() {
                let p = self.blocks[s].phis[n] as usize;
                if let Op::Phi(incoming) = &mut self.insts[p].op {
                    incoming.iter_mut().filter(|x| x.1 == a.block).for_each(|x| x.1 = from);
                }
            }
        }
        // Every reader outside a value's arm reads the join.
        let own: Vec<V> = joined.values().copied().collect();
        for b in 0..self.blocks.len() {
            for n in 0..self.blocks[b].phis.len() + self.blocks[b].body.len() {
                let blk = &self.blocks[b];
                let i = blk.phis.get(n).copied().unwrap_or_else(|| blk.body[n - blk.phis.len()]);
                if own.contains(&V::Inst(i)) {
                    continue;
                }
                let by = home.get(&i).copied();
                super::map_operands(&mut self.insts[i as usize].op, |v| match (joined.get(&v), v) {
                    (Some(&j), V::Inst(d)) if home.get(&d).copied() != by => j,
                    _ => v,
                });
            }
            if let Some(Term::CondBr(c, t, f)) = self.blocks[b].term
                && let Some(&j) = joined.get(&c)
            {
                self.blocks[b].term = Some(Term::CondBr(j, t, f));
            }
        }
    }
}

impl<'a> Finder<'a> {
    fn new(m: &'a Module, tree: &Tree, least: u32) -> Option<Self> {
        let effects = m.effects();
        let mut need = Need::new(m, tree);
        let needs = need.needs(&effects, tree)?;
        let mut f = Finder {
            place: vec![JOIN; m.insts.len()],
            users: vec![Vec::new(); m.insts.len()],
            made: Made::new(),
            m,
            need,
            needs,
            effects,
            least,
        };
        for &b in &tree.order {
            let blk = &m.blocks[b];
            for (n, &i) in blk.body.iter().enumerate() {
                f.place[i as usize] = n;
            }
            for (join, &i) in blk.phis.iter().map(|i| (true, i)).chain(blk.body.iter().map(|i| (false, i))) {
                let l = f.need.logic.of[i as usize];
                if l != NO_BIT && l > 1 {
                    f.made.entry(l & !1).or_default().push((i, l & 1 != 0));
                }
                for_each_operand(&m.insts[i as usize].op, |v| {
                    if let V::Inst(u) = v {
                        f.users[u as usize].push((!join).then_some(i));
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(u), ..)) = blk.term {
                f.users[u as usize].push(None);
            }
        }
        Some(f)
    }

    /// The stretches of every block, and the branches to narrow.
    fn find(&self, tree: &Tree) -> (Vec<Arms>, Vec<Narrowed>) {
        let mut arms: Vec<Arms> = Vec::new();
        for &b in &tree.order {
            let mut worth: HashMap<Lit, u32> = HashMap::new();
            for &i in &self.m.blocks[b].body {
                if let (Some(c), Some(need)) = (self.m.cost(i), &self.needs[i as usize]) {
                    need.iter().for_each(|&l| *worth.entry(l).or_default() += c);
                }
            }
            // The dearest first, and of two that cost the same the one of more terms (it holds in fewer lanes).
            let mut worth: Vec<(Lit, u32)> = worth.into_iter().filter(|w| w.0 > 1).collect();
            worth.sort_by_key(|&(l, c)| (std::cmp::Reverse(c), std::cmp::Reverse(self.need.logic.terms(l).len()), l));
            let mut best: Option<Arms> = None;
            for &(l, _) in worth.iter().take(TRIED) {
                if let Some(a) = self.arms(b, l)
                    && best.as_ref().is_none_or(|x| a.cost > x.cost)
                {
                    best = Some(a);
                }
            }
            arms.extend(best);
        }
        let mut narrowed: Vec<_> = tree.order.iter().filter_map(|&b| self.narrower(tree, b)).collect();
        // A condition a branch would ask for is moved itself, or a block gets both: the next round, which sees what this one
        // made, does the rest.
        let moves = |a: &Arms, c: V| {
            let body = &self.m.blocks[a.block].body;
            a.stretches.iter().any(|s| s.moved.iter().any(|&n| V::Inst(body[n]) == c))
        };
        narrowed.retain(|n: &Narrowed| !arms.iter().any(|a| a.block == n.0 || moves(a, n.2)));
        let later: Vec<bool> = arms.iter().map(|a| arms.iter().any(|x| moves(x, a.cond))).collect();
        let mut later = later.into_iter();
        arms.retain(|_| !later.next().unwrap_or(false));
        (arms, narrowed)
    }

    /// A value that is `l` (or its opposite) at the end of `b`, whether it is `l` itself, and its place where it is made in
    /// `b` (0: before anything there).
    fn at_end(&self, l: Lit, b: usize) -> Option<(V, bool, usize)> {
        let made = self.made.get(&(l & !1))?;
        let one = |&(i, not): &(u32, bool)| {
            let d = self.need.at[i as usize];
            let place = if d == b && self.place[i as usize] != JOIN { self.place[i as usize] + 1 } else { 0 };
            self.need.dominates(d, b).then_some((V::Inst(i), not == (l & 1 != 0), place))
        };
        made.iter().filter_map(one).min_by_key(|x| x.2)
    }

    /// Whether `i` is only needed where `l` holds.
    fn only_under(&self, i: u32, l: Lit) -> bool {
        let b = self.need.at[i as usize];
        self.needs[i as usize].as_ref().is_some_and(|need| need.contains(&l) || self.need.known(l, b, need) == Some(true))
    }

    /// The stretches of block `b` that only lanes need in which `l` holds.
    fn arms(&self, b: usize, l: Lit) -> Option<Arms> {
        let body = &self.m.blocks[b].body;
        let (cond, holds, from) = self.at_end(l, b)?;
        if self.need.known(l, b, &[]).is_some() {
            return None;
        }
        let mut may = vec![true; body.len()];
        // The condition is made before its branch.
        if let V::Inst(c) = cond
            && self.need.at[c as usize] == b
            && let Some(made) = may.get_mut(self.place[c as usize])
        {
            *made = false;
        }
        // Each round leaves out what turned out not to be behind a branch after all; what only that read stays too.
        loop {
            let picked = self.pick(body, l, &may);
            let mut changed = false;
            let mut stretches = Vec::new();
            let mut cost = 0;
            for s in self.stretches(body, &picked) {
                let c = self.price(body, &s);
                if s.at < from || !c.worth(self.least) {
                    s.moved.iter().for_each(|&n| may[n] = false);
                    changed = true;
                    continue;
                }
                // A value no join can hold stays with its readers.
                let stays: Vec<usize> = (s.moved.iter().copied())
                    .filter(|&n| {
                        !self.m.joins(body[n])
                            && !self.users[body[n] as usize].iter().all(|u| {
                                u.is_some_and(|u| self.need.at[u as usize] == b && s.moved.contains(&self.place[u as usize]))
                            })
                    })
                    .collect();
                if !stays.is_empty() {
                    stays.iter().for_each(|&n| may[n] = false);
                    changed = true;
                    continue;
                }
                cost += c.all;
                stretches.push(s);
            }
            if !changed {
                return (!stretches.is_empty()).then_some(Arms { block: b, cond, holds, stretches, cost });
            }
        }
    }

    /// Which instructions of `body` only lanes with `l` need: because of where their value is read, or because each reader
    /// is picked itself or needs the value under `l`.
    fn pick(&self, body: &[u32], l: Lit, may: &[bool]) -> Vec<bool> {
        let mut picked = vec![false; body.len()];
        for (n, &i) in body.iter().enumerate().rev() {
            let users = &self.users[i as usize];
            let by_readers = || {
                !users.is_empty()
                    && users.iter().all(|u| {
                        u.is_some_and(|u| {
                            let p = self.place[u as usize];
                            p != JOIN && p > n && body.get(p) == Some(&u) && picked[p] || self.reads_under(u, i, l)
                        })
                    })
            };
            picked[n] = may[n]
                && self.m.cost(i).is_some()
                // (A sample or a wave operation that counts other lanes has no cost, and what it reads is needed always.)
                && (self.only_under(i, l) || by_readers());
        }
        picked
    }

    /// Whether instruction `u` needs what it reads of `i` only where `l` holds.
    fn reads_under(&self, u: u32, i: u32, l: Lit) -> bool {
        let b = self.need.at[u as usize];
        let known = |extra: &[Lit]| self.need.known(l, b, extra) == Some(true);
        if self.need.crowd(&self.effects, u) || self.need.is_logic(u) {
            return false;
        }
        let nothing: &[Lit] = &[];
        let mine = match &self.needs[u as usize] {
            _ if self.m.has_effect(&self.effects, u) => nothing,
            Some(need) => need,
            // Nothing reads it.
            None => return true,
        };
        if let Op::Select(c, x, y) = self.m.insts[u as usize].op {
            let c_is = self.need.logic.lit(self.m, c);
            return [(c, None), (x, Some(0)), (y, Some(1))].into_iter().filter(|o| o.0 == V::Inst(i)).all(|(_, turn)| {
                let mut extra = mine.to_vec();
                extra.extend(turn.into_iter().flat_map(|t| self.need.logic.terms(c_is ^ t)));
                known(&extra)
            });
        }
        let (mut k, mut all) = (0, true);
        for_each_operand(&self.m.insts[u as usize].op, |v| {
            all &= v != V::Inst(i) || known(&self.need.inside(u, k, mine));
            k += 1;
        });
        all
    }

    /// The picked instructions as stretches: each ends before the first instruction left where it is that reads one of its
    /// values, and before a store, atomic or barrier if it holds a read.
    fn stretches(&self, body: &[u32], picked: &[bool]) -> Vec<Stretch> {
        let mut out: Vec<Stretch> = Vec::new();
        let mut now: Vec<usize> = Vec::new();
        let mut reads = false;
        for (n, &i) in body.iter().enumerate() {
            if picked[n] {
                now.push(n);
                reads |= matches!(self.m.insts[i as usize].op, Op::Load(_))
                    || matches!(self.m.insts[i as usize].op, Op::Call(f, _) if self.effects[f as usize] == Effect::Reads);
                continue;
            }
            let mut ends = reads && self.m.has_effect(&self.effects, i);
            for_each_operand(&self.m.insts[i as usize].op, |v| {
                ends |= matches!(v, V::Inst(u) if now.iter().any(|&p| body[p] == u));
            });
            if ends && !now.is_empty() {
                out.push(Stretch { moved: std::mem::take(&mut now), at: n });
                reads = false;
            }
        }
        if !now.is_empty() {
            out.push(Stretch { moved: now, at: body.len() });
        }
        out
    }

    fn price(&self, body: &[u32], s: &Stretch) -> Cost {
        let mut c = Cost::default();
        for &n in &s.moved {
            let i = body[n];
            let one = self.m.cost(i).unwrap_or(0);
            c.all += one;
            c.textures += u32::from(one == TEXTURE);
            c.reads += u32::from(matches!(self.m.insts[i as usize].op, Op::Call(f, _) if self.effects[f as usize] == Effect::Reads));
            c.insts += 1;
        }
        c
    }

    /// The branch that ends `b`, if one side of it leads into a region whose results are needed only under a condition it
    /// does not ask for.
    fn narrower(&self, tree: &Tree, b: usize) -> Option<Narrowed> {
        let Some(Term::CondBr(_, t, f)) = self.m.blocks[b].term else { return None };
        if t == f {
            return None;
        }
        [(t, f), (f, t)].into_iter().find_map(|(entry, other)| self.narrower_into(tree, b, entry, other))
    }

    fn narrower_into(&self, tree: &Tree, b: usize, entry: usize, other: usize) -> Option<Narrowed> {
        let m = self.m;
        if tree.preds[entry] != [b] {
            return None;
        }
        // Where the other side comes to at once: that block, or the one behind an empty one.
        let plain = m.blocks[other].phis.is_empty() && m.blocks[other].body.is_empty();
        let join = match m.blocks[other].term {
            Some(Term::Br(next)) if plain && tree.preds[other] == [b] => next,
            _ => other,
        };
        let inside: Vec<usize> = tree.order.iter().copied().filter(|&d| self.need.dominates(entry, d)).collect();
        if inside.contains(&join) || inside.contains(&other) {
            return None;
        }
        let closed = inside.iter().all(|&d| {
            let next = successors(m.blocks[d].term);
            !next.is_empty() && next.iter().all(|s| *s == join || inside.contains(s))
        });
        if !closed {
            return None;
        }
        let cost: u32 = inside.iter().flat_map(|&d| &m.blocks[d].body).map(|&i| m.cost(i).unwrap_or(1)).sum();
        if cost < self.least {
            return None;
        }
        // What leaves the region leaves through the join's values.
        let out: Vec<&[Lit]> =
            m.blocks[join].phis.iter().filter_map(|&p| self.needs[p as usize].as_deref()).collect();
        // What it does for good, and what looks at other lanes.
        let acts: Vec<usize> = (inside.iter().copied())
            .filter(|&d| m.blocks[d].body.iter().any(|&i| self.acts(i)))
            .collect();
        let tried: Vec<Lit> = match (out.first(), acts.first()) {
            (Some(need), _) => need.to_vec(),
            // Only stores: under the conditions of the first.
            (None, Some(&d)) => self.need.known_in(d).filter(|&l| self.need.known(l, entry, &[]).is_none()).collect(),
            _ => return None,
        };
        tried.into_iter().find_map(|l| {
            let (cond, holds, _) = self.at_end(l, b)?;
            let news = self.need.known(l, entry, &[]).is_none();
            let unread = out.iter().all(|need| need.contains(&l));
            let idle = acts.iter().all(|&d| self.need.known(l, d, &[]) == Some(true));
            let barrier = inside.iter().flat_map(|&d| &m.blocks[d].body).any(|&i| self.barrier(i));
            (news && unread && idle && !barrier).then_some((b, entry, cond, holds))
        })
    }

    /// Whether `i` has an effect or depends on which lanes run it.
    fn acts(&self, i: u32) -> bool {
        self.m.has_effect(&self.effects, i) || self.need.crowd(&self.effects, i)
    }

    fn barrier(&self, i: u32) -> bool {
        matches!(&self.m.insts[i as usize], Inst { op: Op::Call(f, _), .. } if self.m.funcs[*f as usize].name == "dx.op.barrier")
    }
}
