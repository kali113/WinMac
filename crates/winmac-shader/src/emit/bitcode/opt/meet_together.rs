//! Mac (`WINMAC_MEET_TOGETHER=1`, `emit::Options::meet_together`): hand-overs of a thread group that follow each other
//! share one wait.
//!
//! A hand-over between the two halves of a console wave ([`super::meet`]) stores, waits for the whole group, and loads.
//! Where a second one in the same block hands over something the first does not give, both store first and wait once:
//!
//! ```text
//! a -> slots a; barrier; a' <- slots a;  b -> slots b; barrier; b' <- slots b
//! a -> slots a; b -> slots b; barrier;   a' <- slots a; b' <- slots b
//! ```
//!
//! Exact:
//!
//! - Only arithmetic and wave operations move up past the first wait, and only those the second's stores are made of.
//!   The lanes that run a block are the same all through it, so a wave operation gives there what it gave.
//! - Between the two waits nothing else writes, waits, or reads group-shared memory.
//! - The two hand-overs use arrays of their own ([`Module::overtakes`] looks at every way through the program): no
//!   store to one's slots can come while a thread still loads from them, where a wait kept them apart before.
//!
//! It runs at the end of [`MEET`](super::MEET), on the hand-overs still needed.
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use std::collections::{HashMap, HashSet};

use super::super::{Meeting, Module, Op, V, for_each_operand};
use super::{Effect, successors};

impl Module {
    /// Runs the pass; how many waits went.
    pub(super) fn meet_together(&mut self) -> usize {
        if self.meetings.len() < 2 || self.blocks.is_empty() {
            return 0;
        }
        let reached = self.reached();
        let effects = self.effects();
        let mut gone = 0;
        for b in (0..self.blocks.len()).filter(|&b| reached[b]) {
            // One after another; one that went into the one before it is looked at with what follows.
            let mut from = 0;
            loop {
                let at: HashMap<u32, usize> = self.blocks[b].body.iter().enumerate().map(|(k, &i)| (i, k)).collect();
                let mut here: Vec<(usize, usize)> = (self.meetings.iter().enumerate())
                    .filter(|(_, x)| matches!(x.barriers.len(), 1 | 2) && !x.stores.is_empty() && !x.loads.is_empty())
                    .filter(|(_, x)| x.stores.iter().chain(&x.barriers).chain(&x.loads).all(|i| at.contains_key(i)))
                    .map(|(n, x)| (at[&x.barriers[0]], n))
                    .collect();
                here.sort_unstable();
                let Some(pair) = here.get(from..from + 2) else { break };
                if self.one_wait(b, &at, pair[0].1, pair[1].1, &effects) {
                    gone += 1;
                } else {
                    from += 1;
                }
            }
        }
        gone
    }

    /// Lets the hand-over `y` wait with `x`, the one before it in block `b`, if it can.
    fn one_wait(&mut self, b: usize, at: &HashMap<u32, usize>, x: usize, y: usize, effects: &[Effect]) -> bool {
        let (one, two) = (self.meetings[x].clone(), self.meetings[y].clone());
        let body = self.blocks[b].body.clone();
        let (wait, second) = (at[&one.barriers[0]], at[&two.barriers[0]]);
        // As they are written: stores, a wait, loads, and perhaps a wait.
        let in_order = |m: &Meeting| {
            let wait = at[&m.barriers[0]];
            let last = m.barriers.get(1).map_or(usize::MAX, |i| at[i]);
            m.stores.iter().all(|i| at[i] < wait) && m.loads.iter().all(|i| wait < at[i] && at[i] < last)
        };
        let (Some(ours), Some(theirs)) = (self.slots_of(&one), self.slots_of(&two)) else { return false };
        if wait >= second
            || !in_order(&one)
            || !in_order(&two)
            || two.stores.iter().any(|i| at[i] < wait)
            || one.loads.iter().chain(one.barriers.get(1)).any(|i| at[i] > second)
            || !ours.is_disjoint(&theirs)
            || !one.barriers.iter().chain(&two.barriers).all(|&i| self.waits(i))
        {
            return false;
        }
        let part: HashSet<u32> =
            one.stores.iter().chain(&one.barriers).chain(&one.loads).chain(&two.stores).copied().collect();
        for &i in &body[wait + 1..second] {
            if !part.contains(&i) && (self.has_effect(effects, i) || matches!(self.insts[i as usize].op, Op::Load(_))) {
                return false;
            }
        }
        // What the second's stores are made of behind the first wait.
        let mut moves: HashSet<u32> = two.stores.iter().copied().collect();
        let mut work = two.stores.clone();
        while let Some(i) = work.pop() {
            let mut fine = true;
            for_each_operand(&self.insts[i as usize].op, |v| {
                let V::Inst(j) = v else { return };
                if at.get(&j).is_some_and(|&k| k > wait) && moves.insert(j) {
                    fine &= !part.contains(&j)
                        && matches!(self.class(effects, j), Effect::Pure | Effect::Lanes)
                        && !matches!(self.insts[j as usize].op, Op::Load(_));
                    work.push(j);
                }
            });
            if !fine {
                return false;
            }
        }
        // One wait at the end, if there was any, behind all loads.
        let last = two.barriers.get(1).or(one.barriers.get(1)).copied();
        let after = two.loads.iter().map(|i| at[i]).max().expect("a load");
        let after = two.barriers.get(1).map_or(after, |i| at[i]);
        let out: HashSet<u32> = [Some(two.barriers[0]), one.barriers.get(1).copied(), last].into_iter().flatten().collect();
        let mut new: Vec<u32> = Vec::with_capacity(body.len());
        new.extend(&body[..wait]);
        new.extend(body[wait..].iter().filter(|i| moves.contains(i)));
        for (k, &i) in body.iter().enumerate().skip(wait) {
            if !moves.contains(&i) && !out.contains(&i) {
                new.push(i);
            }
            if k == after {
                new.extend(last);
            }
        }
        self.blocks[b].body = new;
        if self.overtakes(b, &one, &ours) || self.overtakes(b, &two, &theirs) {
            self.blocks[b].body = body;
            return false;
        }
        let mut both = one;
        both.stores.extend(two.stores);
        both.loads.extend(two.loads);
        both.barriers.truncate(1);
        both.barriers.extend(last);
        (both.skip, both.first) = (None, None);
        self.meetings[x] = both;
        self.meetings.remove(y);
        true
    }

    /// The arrays a hand-over's slots are in; `None` where one is not plain.
    fn slots_of(&self, m: &Meeting) -> Option<HashSet<V>> {
        m.stores.iter().chain(&m.loads).map(|&i| self.array_of(i)).collect()
    }

    fn array_of(&self, i: u32) -> Option<V> {
        let (Op::Store(p, _) | Op::Load(p)) = self.insts[i as usize].op else { return None };
        match p {
            V::Inst(p) => match self.insts[p as usize].op {
                Op::Gep(_, base @ V::Global(_), _) => Some(base),
                _ => None,
            },
            V::Global(_) => Some(p),
            _ => None,
        }
    }

    /// Whether a store to `arrays`, one that hand-over `m` of block `b` uses, can come behind a load from them with no
    /// wait between: any load of the program and `m`'s stores, or `m`'s loads and any store.
    fn overtakes(&self, b: usize, m: &Meeting, arrays: &HashSet<V>) -> bool {
        let reached = self.reached();
        let uses = |i: u32| self.array_of(i).is_none_or(|a| arrays.contains(&a));
        let is_store = |i: u32| matches!(self.insts[i as usize].op, Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..));
        // From behind instruction `k` of block `from`: a store that counts before any wait?
        let ahead = |from: usize, k: usize, counts: &dyn Fn(u32) -> bool| -> bool {
            // (`Some`: this stretch settles it.)
            let run = |body: &[u32]| body.iter().find_map(|&i| if self.waits(i) { Some(false) } else { counts(i).then_some(true) });
            match run(&self.blocks[from].body[k + 1..]) {
                Some(found) => return found,
                None => {}
            }
            let mut seen = HashSet::new();
            let mut work: Vec<usize> = successors(self.blocks[from].term).to_vec();
            while let Some(x) = work.pop() {
                if seen.insert(x) {
                    match run(&self.blocks[x].body) {
                        Some(true) => return true,
                        Some(false) => {}
                        None => work.extend_from_slice(&successors(self.blocks[x].term)),
                    }
                }
            }
            false
        };
        for (c, blk) in self.blocks.iter().enumerate().filter(|(c, _)| reached[*c]) {
            for (k, &i) in blk.body.iter().enumerate() {
                let load = matches!(self.insts[i as usize].op, Op::Load(_)) && uses(i);
                if load
                    && (ahead(c, k, &|s| m.stores.contains(&s))
                        || c == b && m.loads.contains(&i) && ahead(c, k, &|s| is_store(s) && uses(s)))
                {
                    return true;
                }
            }
        }
        false
    }
}
