//! Fewer meetings of the host waves around LDS ([`Mac::lds_waits`], `emit::Options::lds_waits`,
//! `WINMAC_LDS_WAITS=1`), adapted from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! A group that is one console wave gets a group barrier between two LDS accesses whose order the console's lockstep
//! gives and the program may see ([`split_wave_barriers`]). That rule is coarse: every atomic is a read and a write, so
//! a run of `ds_add_u32` that nobody reads back meets before each one, and in every round of a loop. All 64 threads
//! wait at each of them.
//!
//! Atomics of one commutative integer operation that hand nothing back leave the same dwords in any order
//! ([`access`]). [`fewer`] starts with a barrier at every place that can hold one (before an access, and at the end of
//! a block, where all threads of the group run together) and takes them out again, those in the innermost loops first,
//! as long as the rest keep every order the coarse rule keeps but that one ([`Order::kept`]). A program for which that
//! finds no cheaper set keeps the one it had. So does one whose UAV accesses the old barriers ordered by the way
//! ([`uav_order`]).
//!
//! What the coarse rule leaves open stays open: a write over a write, and a write in divergent code after a read there.

use super::*;

type At = (usize, usize);

/// What the accesses since the last barrier did to LDS, or one access does, for its reads and for its writes: `None`,
/// nothing; `Some(MIXED)`; or `Some(k)`, only atomics of the operation `k` that hand nothing back.
type Did = Option<u8>;
const MIXED: u8 = 0;

/// Past this many block visits a program keeps the barriers it had: the search goes over it once for each place.
const MOST_VISITS: usize = 1 << 18;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Lds {
    read: Did,
    written: Did,
}

fn both(a: Did, b: Did) -> Did {
    match (a, b) {
        (None, x) | (x, None) => x,
        (Some(x), Some(y)) => Some(if x == y { x } else { MIXED }),
    }
}

/// Whether the order of what was done and what follows may show, one of them being writes.
fn shows(done: Did, next: Did) -> bool {
    done.is_some() && next.is_some() && (done != next || next == Some(MIXED))
}

impl Lds {
    fn and(self, o: Lds) -> Lds {
        Lds { read: both(self.read, o.read), written: both(self.written, o.written) }
    }
    /// `next` reads what another lane may have written.
    fn stale(self, next: Lds) -> bool {
        shows(self.written, next.read)
    }
    /// `next` writes over what another lane may have yet to read.
    fn early(self, next: Lds) -> bool {
        shows(self.read, next.written)
    }
}

/// An instruction's access, as [`split_wave_barriers`] sees one but for the commutative atomics.
fn access(inst: &Inst) -> Option<Lds> {
    let name = inst.name();
    let Fields::Ds { gds, .. } = inst.fields else { return None };
    if name.starts_with("ds_swizzle") || name.contains("permute") {
        return None;
    }
    let of = |k| Some(Lds { read: Some(k), written: Some(k) });
    match name {
        _ if gds => of(MIXED),
        "ds_add_u32" | "ds_sub_u32" => of(1),
        "ds_min_i32" => of(2),
        "ds_max_i32" => of(3),
        "ds_min_u32" => of(4),
        "ds_max_u32" => of(5),
        "ds_and_b32" => of(6),
        "ds_or_b32" => of(7),
        "ds_xor_b32" => of(8),
        _ if name.starts_with("ds_write") => Some(Lds { read: None, written: Some(MIXED) }),
        _ if name.starts_with("ds_read") => Some(Lds { read: Some(MIXED), written: None }),
        _ => of(MIXED),
    }
}

struct Order<'a> {
    p: &'a Program,
    /// The blocks a barrier may go in.
    step: &'a [bool],
    order: Vec<usize>,
    /// Per block its accesses and (`None`) the program's own barriers, by instruction.
    uses: Vec<Vec<(usize, Option<Lds>)>>,
    /// All that divergent code does.
    divergent: Lds,
}

impl Order<'_> {
    /// Whether barriers at `at` keep the order.
    fn kept(&self, at: &Set<At>) -> bool {
        let mut out = vec![Lds::default(); self.p.blocks.len()];
        loop {
            let mut changed = false;
            for &b in &self.order {
                let block = &self.p.blocks[b];
                let mut since = block.preds.iter().fold(Lds::default(), |a, &q| a.and(out[q]));
                for &(i, used) in &self.uses[b] {
                    if used.is_none() || at.contains(&(b, i)) {
                        since = Lds::default();
                    }
                    let Some(used) = used else { continue };
                    if since.stale(used) || self.step[b] && since.early(used) {
                        return false;
                    }
                    since = since.and(used);
                }
                if at.contains(&(b, block.insts.len())) {
                    since = Lds::default();
                }
                // No barrier can stand between this and what divergent code does next.
                if self.step[b]
                    && (since.stale(self.divergent) || since.early(self.divergent))
                    && block.exit.successors().iter().any(|&s| !self.step[s])
                {
                    return false;
                }
                // What reaches a block only grows, so this ends.
                let since = out[b].and(since);
                changed |= std::mem::replace(&mut out[b], since) != since;
            }
            if !changed {
                return true;
            }
        }
    }
}

/// The barriers for a program that has `had` of [`split_wave_barriers`]: fewer or in fewer rounds of its loops, or `had`.
pub(super) fn fewer(x: &Parts, lockstep: Option<&super::super::lockstep::Plan>, had: Set<At>) -> Set<At> {
    if !x.mac.lds_waits || had.is_empty() {
        return had;
    }
    let step = in_step_with(x.p, x.st, lockstep);
    let Some(at) = search(x.p, &step, &had) else { return had };
    // Barriers put UAV accesses in order too: none may lose that.
    let uavs = |at: &Set<At>| uav_order::analyze_with(x.p, x.st, x.native, x.res, at, lockstep);
    if uav_order::applies(x) && uavs(&at) != uavs(&had) {
        return had;
    }
    at
}

/// Barriers in the blocks of `step` that keep the order and cost less than `had`, if any are found.
pub(crate) fn search(p: &Program, step: &[bool], had: &Set<At>) -> Option<Set<At>> {
    let n = p.blocks.len();
    let mut uses = Vec::with_capacity(n);
    let mut divergent = Lds::default();
    for (b, block) in p.blocks.iter().enumerate() {
        let of = |inst: &Inst| match access(inst) {
            Some(used) => Some(Some(used)),
            None => (inst.name() == "s_barrier").then_some(None),
        };
        let used: Vec<_> = block.insts.iter().enumerate().filter_map(|(i, inst)| Some((i, of(inst)?))).collect();
        // A whole-wave section is lowered as one: no barrier can go inside.
        let sections = super::super::wave::sections(p, b);
        if used.iter().any(|(i, _)| sections.iter().any(|(&start, s)| (start + 1..s.end).contains(i))) {
            return None;
        }
        if !step[b] {
            divergent = used.iter().filter_map(|u| u.1).fold(divergent, Lds::and);
        }
        uses.push(used);
    }
    let order = crate::ir::reverse_postorder(&p.blocks);
    let depth = depths(p, &order);
    let mut places: Vec<At> = Vec::new();
    for &b in order.iter().filter(|&&b| step[b]) {
        places.extend(uses[b].iter().filter(|u| u.1.is_some()).map(|u| (b, u.0)));
        if !p.blocks[b].exit.successors().is_empty() {
            places.push((b, p.blocks[b].insts.len()));
        }
    }
    if places.len().saturating_mul(order.len()) > MOST_VISITS {
        return None;
    }
    let rules = Order { p, step, order, uses, divergent };
    let mut at: Set<At> = places.iter().copied().collect();
    if !rules.kept(&at) {
        return None;
    }
    // (stable: at one depth in the program's order)
    places.sort_by_key(|&(b, _)| std::cmp::Reverse(depth[b]));
    for level in places.chunk_by(|a, b| depth[a.0] == depth[b.0]) {
        let without: Set<At> = at.iter().copied().filter(|place| !level.contains(place)).collect();
        if rules.kept(&without) {
            at = without;
            continue;
        }
        for place in level {
            at.remove(place);
            if !rules.kept(&at) {
                at.insert(*place);
            }
        }
    }
    // A loop counts as eight rounds.
    let cost = |at: &Set<At>| at.iter().map(|&(b, _)| 8u64.pow(depth[b].min(8))).sum::<u64>();
    (cost(&at) < cost(had)).then_some(at)
}

/// How many loops each block lies in (by the head of each edge back).
fn depths(p: &Program, order: &[usize]) -> Vec<u32> {
    let n = p.blocks.len();
    let mut index = vec![usize::MAX; n];
    for (i, &b) in order.iter().enumerate() {
        index[b] = i;
    }
    let idom = crate::ir::idoms(&p.blocks, order, &index);
    let dominates = |head: usize, mut b: usize| {
        while index[b] > index[head] {
            b = idom[b];
        }
        b == head
    };
    let mut depth = vec![0; n];
    for &head in order {
        let mut work: Vec<usize> =
            p.blocks[head].preds.iter().copied().filter(|&q| index[q] != usize::MAX && dominates(head, q)).collect();
        if work.is_empty() {
            continue;
        }
        let mut inside = vec![false; n];
        inside[head] = true;
        while let Some(b) = work.pop() {
            if !std::mem::replace(&mut inside[b], true) {
                work.extend(p.blocks[b].preds.iter().copied().filter(|&q| index[q] != usize::MAX));
            }
        }
        for (depth, _) in depth.iter_mut().zip(&inside).filter(|(_, inside)| **inside) {
            *depth += 1;
        }
    }
    depth
}
