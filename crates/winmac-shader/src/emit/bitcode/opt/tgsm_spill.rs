//! `WINMAC_TGSM_SPILL` (`emit::Options::tgsm_spill`, mac): long-lived values of
//! a large compute program wait in thread-group shared memory, not in
//! registers. A value is written once where it is made and read back before
//! its late uses; each thread of the group has its own dwords
//! (`slot * threads + its index in the group`), so no barrier is needed and no
//! thread sees another's. The same results. Adapted from earlier
//! GPL-3.0-or-later projects (see NOTICE).
//!
//! Only programs of 32 threads (level 2: or 64) that have no barrier and no
//! shared memory of their own. At most 48 dwords a thread (64 threads: 24),
//! 6 KiB a group.
//!
//! - Level 1: one place for each value; only values made and read outside
//!   loops; only the largest programs.
//! - Level 2: values whose blocks do not overlap share a place; a value made
//!   before a loop may be read inside it; smaller programs and groups of 64
//!   threads too; and a loop-carried value that the loop itself never reads is
//!   kept there instead of in a register.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::super::{Attr, Bin, Cast, Module, Op, Term, TypeDef, V, for_each_operand, successors};

/// The shared memory's name.
pub(crate) const SPILL: &str = "tgsm_spill";
/// Dwords a thread of a group of 32; a group of 64 gets half.
const SLOTS: usize = 48;
/// The fewest instructions, the fewest live values and the shortest wait in
/// instructions that make a program worth it (the level and size choose).
const MIN_INSTS: usize = 14_000;
const MIN_INSTS_SHARED: usize = 2_500;
const MIN_INSTS_MIDDLE: usize = 6_000;
const PEAK: usize = 175;
const PEAK_SMALL: usize = 120;
const MIN_GAP: usize = 2_000;
const MIN_GAP_MIDDLE: usize = 800;
const MIN_GAP_SMALL: usize = 250;
/// A value with more late uses, or with late uses in more blocks, stays.
const MAX_USES: usize = 14;
const MAX_READ_BLOCKS: usize = 2;
/// Level 2: the most values that share places.
const MAX_VALUES: usize = 160;
/// Level 2: the most loop-carried values kept in shared memory.
const MAX_CARRIED: usize = 12;

/// A value a loop carries and only the code after the loop reads.
struct Carried {
    loop_id: usize,
    header_phi: u32,
    join_phi: u32,
    h_bb: usize,
    j_bb: usize,
    pre_bb: usize,
    update_bb: usize,
    seed: V,
    update_val: V,
    /// `(exit_pred_bb_in_loop, Vec<exit_phi_inst_ids>)` consuming `(join_phi, exit_pred_bb)`.
    exits: Vec<(usize, Vec<u32>)>,
}

struct SpillCandidate {
    score: u64,
    gap: usize,
    def_id: u32,
    def_bb: usize,
    is_phi: bool,
    /// `(block_idx, ordered_user_inst_ids)` for late uses (`pos >= r`).
    targets: Vec<(usize, Vec<u32>)>,
    /// Optional `Cast::Bitcast(f32 <-> i32)` alias of `def_id` whose late uses live in
    /// the same reload blocks (one read serves both).
    bitcast_peels: Vec<(u32, Vec<(usize, Vec<u32>)>)>,
}

fn swap_operand(op: &mut Op, needle: V, repl: V) -> usize {
    let mut count = 0usize;
    let mut one = |slot: &mut V| {
        if *slot == needle {
            *slot = repl;
            count += 1;
        }
    };
    match op {
        Op::Bin(_, a, b) | Op::Cmp(_, a, b) | Op::Store(a, b) | Op::AtomicRmw(_, a, b) => {
            one(a);
            one(b);
        }
        Op::Cast(_, a) | Op::Extract(a, _) | Op::Load(a) => one(a),
        Op::Select(c, a, b) | Op::CmpXchg(c, a, b) => {
            one(c);
            one(a);
            one(b);
        }
        Op::Call(_, args) => {
            for v in args {
                one(v);
            }
        }
        Op::Gep(_, p, idx) => {
            one(p);
            for v in idx {
                one(v);
            }
        }
        Op::Phi(_) => {}
    }
    count
}

impl Module {
    fn tgsm_is_rematerializable(&self, id: u32) -> bool {
        match &self.insts[id as usize].op {
            Op::Call(fid, _) => {
                let name = self.funcs[*fid as usize].name.as_str();
                name.starts_with("dx.op.threadId")
                    || name.starts_with("dx.op.groupId")
                    || name.starts_with("dx.op.flattenedThreadId")
                    || name.starts_with("dx.op.createHandle")
                    || name.starts_with("dx.op.annotateHandle")
            }
            _ => false,
        }
    }

    fn tgsm_is_word_scalar(&self, id: u32) -> bool {
        let ty = &self.types[self.insts[id as usize].ty.0 as usize];
        if !matches!(ty, TypeDef::Int(32) | TypeDef::Float) {
            return false;
        }
        matches!(
            self.insts[id as usize].op,
            Op::Bin(..)
                | Op::Cast(..)
                | Op::Select(..)
                | Op::Phi(..)
                | Op::Call(..)
                | Op::Extract(..)
        )
    }

    /// Computes natural loops (`in_loop` bitset + per-block union of all enclosing loop blocks)
    /// using per-backedge `seen` DFS so nested loops never truncate outer-loop marking.
    fn tgsm_natural_loops(
        &self,
        tree: &super::Tree,
        dominates: &dyn Fn(usize, usize) -> bool,
    ) -> (Vec<bool>, Vec<Vec<usize>>) {
        let n = self.blocks.len();
        let mut in_loop = vec![false; n];
        let mut loops: Vec<Vec<usize>> = Vec::new();
        for &u in &tree.order {
            for &h in successors(self.blocks[u].term).iter() {
                if dominates(h, u) {
                    let mut seen = vec![false; n];
                    seen[h] = true;
                    in_loop[h] = true;
                    let mut members = vec![h];
                    let mut stk = vec![u];
                    while let Some(x) = stk.pop() {
                        if !seen[x] {
                            seen[x] = true;
                            in_loop[x] = true;
                            members.push(x);
                            for &p in &tree.preds[x] {
                                stk.push(p);
                            }
                        }
                    }
                    loops.push(members);
                }
            }
        }
        (in_loop, loops)
    }

    /// The blocks a value's place is taken in: every path from its definition
    /// to a read of it, with the whole of each loop that reads it.
    fn tgsm_occupied_blocks(
        def_bb: usize,
        targets: &[(usize, Vec<u32>)],
        preds: &[Vec<usize>],
        loops_of: &[Vec<usize>],
        loops: &[Vec<usize>],
    ) -> HashSet<usize> {
        let mut occ: HashSet<usize> = HashSet::new();
        let mut stk: Vec<usize> = Vec::new();
        let push_blk = |b: usize, occ: &mut HashSet<usize>, stk: &mut Vec<usize>| {
            if occ.insert(b) && b != def_bb {
                stk.push(b);
            }
        };
        for &(tb, _) in targets {
            push_blk(tb, &mut occ, &mut stk);
            for &lid in &loops_of[tb] {
                if !loops_of[def_bb].contains(&lid) {
                    for &lb in &loops[lid] {
                        push_blk(lb, &mut occ, &mut stk);
                    }
                }
            }
        }
        while let Some(x) = stk.pop() {
            for &p in &preds[x] {
                if occ.insert(p) && p != def_bb {
                    stk.push(p);
                }
            }
        }
        occ.insert(def_bb);
        occ
    }

    /// `WINMAC_TGSM_SPILL` at `level` 1 or 2 for a group of `threads`. Returns
    /// whether it changed the program.
    pub(crate) fn tgsm_spill(&mut self, level: u8, threads: u32) -> bool {
        self.tgsm_spill_from(level, threads, false)
    }

    /// [`Module::tgsm_spill`]; `force` (tests) takes any program, however small.
    pub(super) fn tgsm_spill_from(&mut self, level: u8, threads: u32, force: bool) -> bool {
        let shared = level >= 2;
        if level == 0 || !(threads == 32 || shared && threads == 64) {
            return false;
        }
        let cap = SLOTS * 32 / threads as usize;
        if self.blocks.is_empty() || self.globals.iter().any(|g| g.space == 3) {
            return false;
        }
        let tree = self.dominator_tree();
        let n_blocks = self.blocks.len();
        // Dominance by the tree's preorder and postorder numbers.
        let (mut pre, mut post) = (vec![usize::MAX; n_blocks], vec![usize::MAX; n_blocks]);
        let mut clock = 0;
        let mut walk = vec![(0usize, false)];
        while let Some((b, done)) = walk.pop() {
            if done {
                post[b] = clock;
                clock += 1;
                continue;
            }
            pre[b] = clock;
            clock += 1;
            walk.push((b, true));
            walk.extend(tree.children[b].iter().map(|&c| (c, false)));
        }
        let dominates = |a: usize, b: usize| {
            pre[b] != usize::MAX && pre[a] <= pre[b] && post[b] <= post[a]
        };
        let mut reached = vec![false; n_blocks];
        for &b in &tree.order {
            reached[b] = true;
        }

        // Not a program with a barrier, or one too small.
        let mut live_insts = 0usize;
        let mut flat_tid: Option<u32> = None;
        let mut owner = vec![usize::MAX; self.insts.len()];
        let mut order_pos = vec![usize::MAX; self.insts.len()];
        let mut is_phi_inst = vec![false; self.insts.len()];
        let mut ignore = vec![false; self.insts.len()];

        for &b in &tree.order {
            for &id in &self.blocks[b].phis {
                owner[id as usize] = b;
                order_pos[id as usize] = live_insts;
                is_phi_inst[id as usize] = true;
                live_insts += 1;
                if matches!(self.types[self.insts[id as usize].ty.0 as usize], TypeDef::Struct(Some(ref s), _) if s == "dx.types.Handle") {
                    ignore[id as usize] = true;
                }
            }
            for &id in &self.blocks[b].body {
                owner[id as usize] = b;
                order_pos[id as usize] = live_insts;
                live_insts += 1;
                if matches!(self.types[self.insts[id as usize].ty.0 as usize], TypeDef::Struct(Some(ref s), _) if s == "dx.types.Handle") {
                    ignore[id as usize] = true;
                }
                if let Op::Call(fid, args) = &self.insts[id as usize].op {
                    let name = self.funcs[*fid as usize].name.as_str();
                    if name.starts_with("dx.op.barrier") {
                        return false;
                    }
                    if b == 0
                        && flat_tid.is_none()
                        && name == "dx.op.flattenedThreadIdInGroup.i32"
                        && args.first().and_then(|&a| self.int_value(a)) == Some(96)
                    {
                        flat_tid = Some(id);
                    }
                }
            }
        }
        let min_live = if shared { MIN_INSTS_SHARED } else { MIN_INSTS };
        if !force && live_insts < min_live {
            return false;
        }

        // What each block defines and needs, and who reads each value.
        let mut defs: Vec<HashSet<u32>> = vec![HashSet::new(); n_blocks];
        let mut needed: Vec<HashSet<u32>> = vec![HashSet::new(); n_blocks];
        let mut edge_uses: HashMap<(usize, usize), HashSet<u32>> = HashMap::new();
        let mut uses: Vec<Vec<u32>> = vec![Vec::new(); self.insts.len()];
        let mut term_uses: Vec<bool> = vec![false; self.insts.len()];
        let mut phi_used: Vec<bool> = vec![false; self.insts.len()];
        let mut inst_ops: Vec<Vec<u32>> = vec![Vec::new(); self.insts.len()];

        for &b in &tree.order {
            let blk = &self.blocks[b];
            for &id in &blk.phis {
                defs[b].insert(id);
                if let Op::Phi(inc) = &self.insts[id as usize].op {
                    for &(v, p) in inc {
                        if let V::Inst(u) = v {
                            edge_uses.entry((p, b)).or_default().insert(u);
                            phi_used[u as usize] = true;
                        }
                    }
                }
            }
            for &id in &blk.body {
                let mut ops = Vec::new();
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v {
                        ops.push(u);
                        uses[u as usize].push(id);
                        if !defs[b].contains(&u) {
                            needed[b].insert(u);
                        }
                    }
                });
                inst_ops[id as usize] = ops;
                defs[b].insert(id);
            }
            if let Some(Term::CondBr(V::Inst(c), _, _)) = blk.term {
                term_uses[c as usize] = true;
                if !defs[b].contains(&c) {
                    needed[b].insert(c);
                }
            }
        }

        // The values live into and out of each block.
        let mut lo: Vec<HashSet<u32>> = vec![HashSet::new(); n_blocks];
        let mut hi: Vec<HashSet<u32>> = vec![HashSet::new(); n_blocks];
        for _ in 0..256 {
            let mut changed = false;
            for &b in tree.order.iter().rev() {
                let mut end: HashSet<u32> = HashSet::new();
                for &s in successors(self.blocks[b].term).iter() {
                    if !reached[s] {
                        continue;
                    }
                    end.extend(&lo[s]);
                    if let Some(eu) = edge_uses.get(&(b, s)) {
                        end.extend(eu);
                    }
                }
                let mut start: HashSet<u32> = end.difference(&defs[b]).copied().collect();
                start.extend(&needed[b]);
                if start != lo[b] {
                    changed = true;
                    lo[b] = start;
                }
                hi[b] = end;
            }
            if !changed {
                break;
            }
        }

        // Compute peak live count per block (ignoring Handles).
        let mut peaks: Vec<(usize, usize, Vec<u32>)> = Vec::new();
        for &b in &tree.order {
            let mut live: HashSet<u32> =
                hi[b].iter().copied().filter(|&x| !ignore[x as usize]).collect();
            let mut best_cnt = live.len();
            let mut best_pos = self.blocks[b]
                .body
                .last()
                .or_else(|| self.blocks[b].phis.last())
                .map(|&id| order_pos[id as usize])
                .unwrap_or(0);
            let mut best_set = live.clone();

            if let Some(Term::CondBr(V::Inst(c), _, _)) = self.blocks[b].term
                && !ignore[c as usize]
            {
                live.insert(c);
                if live.len() > best_cnt {
                    best_cnt = live.len();
                    best_set = live.clone();
                }
            }
            for &id in self.blocks[b].body.iter().rev() {
                live.remove(&id);
                for &u in &inst_ops[id as usize] {
                    if !ignore[u as usize] {
                        live.insert(u);
                    }
                }
                if live.len() > best_cnt {
                    best_cnt = live.len();
                    best_pos = order_pos[id as usize];
                    best_set = live.clone();
                }
            }
            peaks.push((best_cnt, best_pos, best_set.into_iter().collect()));
        }
        peaks.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));

        let small = shared && live_insts < MIN_INSTS_MIDDLE;
        let peak_thresh = match () {
            _ if force => 1,
            _ if small => PEAK_SMALL,
            _ => PEAK,
        };
        if peaks.first().map_or(0, |p| p.0) < peak_thresh {
            return false;
        }
        let min_gap = match () {
            _ if force => 1,
            _ if small => MIN_GAP_SMALL,
            _ if shared && live_insts < MIN_INSTS => MIN_GAP_MIDDLE,
            _ => MIN_GAP,
        };
        let (in_loop, nat_loops) = self.tgsm_natural_loops(&tree, &dominates);
        let mut loops_of: Vec<Vec<usize>> = vec![Vec::new(); n_blocks];
        for (lid, members) in nat_loops.iter().enumerate() {
            for &b in members {
                loops_of[b].push(lid);
            }
        }
        for ls in &mut loops_of {
            ls.sort_unstable();
            ls.dedup();
        }
        // The values that wait longest across the places with most live values.
        let mut marked_peaks: Vec<usize> = Vec::new();
        // Ordered, so that one input always gives one program.
        let mut scored: BTreeMap<(u32, usize, usize), SpillCandidate> = BTreeMap::new();
        let tid_pos = flat_tid.map(|t| order_pos[t as usize]).unwrap_or(0);

        for (peak_cnt, peak_pos, live_vec) in peaks {
            if peak_cnt < peak_thresh {
                break;
            }
            if !force && marked_peaks.iter().any(|&p| p.abs_diff(peak_pos) < min_gap) {
                continue;
            }
            marked_peaks.push(peak_pos);

            for i in live_vec {
                if !self.tgsm_is_word_scalar(i) || self.tgsm_is_rematerializable(i) {
                    continue;
                }
                if phi_used[i as usize] || term_uses[i as usize] {
                    continue;
                }
                let def_bb = owner[i as usize];
                if def_bb == usize::MAX {
                    continue;
                }
                // A value made in a loop stays.
                if in_loop[def_bb] {
                    continue;
                }
                let def_p = order_pos[i as usize];
                if def_bb == 0 && flat_tid.is_some() && def_p <= tid_pos {
                    continue;
                }

                // The wait around the peak: from the use before it to the next.
                let mut l = def_p;
                let mut r = usize::MAX;
                for &u in &uses[i as usize] {
                    let up = order_pos[u as usize];
                    if up < peak_pos {
                        if up > l {
                            l = up;
                        }
                    } else if up < r {
                        r = up;
                    }
                }
                if r == usize::MAX || r <= l || r - l < min_gap {
                    continue;
                }
                let gap = r - l;

                // The uses after the wait, by block.
                let mut late_users: Vec<u32> = uses[i as usize]
                    .iter()
                    .copied()
                    .filter(|&u| order_pos[u as usize] >= r)
                    .collect();
                late_users.sort_by_key(|&u| order_pos[u as usize]);
                late_users.dedup();
                if late_users.is_empty()
                    || late_users.len() > MAX_USES
                    || late_users.iter().any(|&u| {
                        let ubb = owner[u as usize];
                        is_phi_inst[u as usize]
                            || order_pos[u as usize] <= def_p
                            || ubb == usize::MAX
                            || (!shared && in_loop[ubb])
                            || !dominates(def_bb, ubb)
                    })
                {
                    continue;
                }
                let mut by_blk: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
                for u in late_users {
                    by_blk.entry(owner[u as usize]).or_default().push(u);
                }
                if by_blk.len() > MAX_READ_BLOCKS {
                    continue;
                }

                let pts = ((peak_cnt.saturating_sub(148).max(1) * 200) / (by_blk.len() + 1)) as u64;
                let entry = scored.entry((i, l, r)).or_insert_with(|| {
                    // The same bits under the other type, read in the same blocks:
                    // one read serves both.
                    let mut bitcast_peels = Vec::new();
                    for &u in &uses[i as usize] {
                        if let Op::Cast(Cast::Bitcast, V::Inst(src)) = self.insts[u as usize].op
                            && src == i
                            && self.tgsm_is_word_scalar(u)
                            && !phi_used[u as usize]
                            && !term_uses[u as usize]
                        {
                            let mut bc_by_blk: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
                            let mut bc_ok = true;
                            for &bu in &uses[u as usize] {
                                if order_pos[bu as usize] < r {
                                    continue;
                                }
                                let bub = owner[bu as usize];
                                if is_phi_inst[bu as usize] || !by_blk.contains_key(&bub) {
                                    bc_ok = false;
                                    break;
                                }
                                bc_by_blk.entry(bub).or_default().push(bu);
                            }
                            if bc_ok && !bc_by_blk.is_empty() {
                                for list in bc_by_blk.values_mut() {
                                    list.sort_by_key(|&id| order_pos[id as usize]);
                                    list.dedup();
                                }
                                bitcast_peels.push((u, bc_by_blk.into_iter().collect()));
                            }
                        }
                    }
                    SpillCandidate {
                        score: 0,
                        gap,
                        def_id: i,
                        def_bb,
                        is_phi: is_phi_inst[i as usize],
                        targets: by_blk.into_iter().collect(),
                        bitcast_peels,
                    }
                });
                entry.score += pts;
            }
        }

        if scored.is_empty() && !shared {
            return false;
        }
        let mut ranked: Vec<SpillCandidate> = scored.into_values().collect();
        ranked.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then(b.gap.cmp(&a.gap))
                .then(a.def_id.cmp(&b.def_id))
        });

        let mut assignments: Vec<(usize, SpillCandidate)> = Vec::new();
        let mut carried_places: Vec<(usize, Carried)> = Vec::new();
        let mut used_defs: HashSet<u32> = HashSet::new();
        let phys_slots: usize;
        if !shared {
            for mut cand in ranked {
                if !used_defs.insert(cand.def_id) {
                    continue;
                }
                // A value has one place, its own or a shared read's.
                cand.bitcast_peels.retain(|(bc_id, _)| used_defs.insert(*bc_id));
                let slot = assignments.len();
                assignments.push((slot, cand));
                if assignments.len() == cap {
                    break;
                }
            }
            phys_slots = assignments.len();
        } else {
            // Values share a place where no block of one is a block of another.
            let max_values = (cap * 3).min(MAX_VALUES);
            let mut slot_occ: Vec<HashSet<usize>> = Vec::new();

            // First the values a loop carries for the code after it: written where
            // they change, read where the loop is left, in no register between.
            if !nat_loops.is_empty() {
                let mut phi_users: Vec<Vec<u32>> = vec![Vec::new(); self.insts.len()];
                for &b in &tree.order {
                    for &pid in &self.blocks[b].phis {
                        if let Op::Phi(inc) = &self.insts[pid as usize].op {
                            for &(v, _) in inc {
                                if let V::Inst(u) = v {
                                    phi_users[u as usize].push(pid);
                                }
                            }
                        }
                    }
                }
                let mut seen_headers: HashSet<usize> = HashSet::new();
                let mut found: Vec<Carried> = Vec::new();
                for (lid, members) in nat_loops.iter().enumerate() {
                    let h_bb = members[0];
                    if tree.preds[h_bb].len() != 2 || !seen_headers.insert(h_bb) {
                        continue;
                    }
                    let loop_set: HashSet<usize> = members.iter().copied().collect();
                    for &hp in &self.blocks[h_bb].phis {
                        if !self.tgsm_is_word_scalar(hp)
                            || term_uses[hp as usize]
                            || !uses[hp as usize].is_empty()
                            || phi_users[hp as usize].len() != 1
                        {
                            continue;
                        }
                        let jp = phi_users[hp as usize][0];
                        if !is_phi_inst[jp as usize]
                            || term_uses[jp as usize]
                            || !uses[jp as usize].is_empty()
                        {
                            continue;
                        }
                        let j_bb = owner[jp as usize];
                        if j_bb == usize::MAX
                            || j_bb == h_bb
                            || !loop_set.contains(&j_bb)
                            || loops_of[j_bb] != loops_of[h_bb]
                        {
                            continue;
                        }
                        let Op::Phi(h_inc) = &self.insts[hp as usize].op else {
                            continue;
                        };
                        if h_inc.len() != 2 {
                            continue;
                        }
                        let (seed, pre_bb, latch_bb) =
                            if h_inc[0].0 == V::Inst(jp) && loop_set.contains(&h_inc[0].1) {
                                (h_inc[1].0, h_inc[1].1, h_inc[0].1)
                            } else if h_inc[1].0 == V::Inst(jp) && loop_set.contains(&h_inc[1].1) {
                                (h_inc[0].0, h_inc[0].1, h_inc[1].1)
                            } else {
                                continue;
                            };
                        if loop_set.contains(&pre_bb)
                            || !dominates(pre_bb, h_bb)
                            || !dominates(pre_bb, j_bb)
                            || !dominates(j_bb, latch_bb)
                            || successors(self.blocks[pre_bb].term).len() != 1
                            || successors(self.blocks[pre_bb].term)[0] != h_bb
                            || seed == V::Inst(hp)
                            || seed == V::Inst(jp)
                            || !loop_set.contains(&latch_bb)
                        {
                            continue;
                        }
                        if let V::Inst(si) = seed {
                            let sb = owner[si as usize];
                            if sb == usize::MAX || !dominates(sb, pre_bb) {
                                continue;
                            }
                        }
                        let Op::Phi(j_inc) = &self.insts[jp as usize].op else {
                            continue;
                        };
                        if j_inc.len() != 2 {
                            continue;
                        }
                        let (keep_bb, update_val, update_bb) =
                            if j_inc[0].0 == V::Inst(hp) && loop_set.contains(&j_inc[0].1) {
                                (j_inc[0].1, j_inc[1].0, j_inc[1].1)
                            } else if j_inc[1].0 == V::Inst(hp) && loop_set.contains(&j_inc[1].1) {
                                (j_inc[1].1, j_inc[0].0, j_inc[0].1)
                            } else {
                                continue;
                            };
                        if keep_bb == update_bb
                            || !loop_set.contains(&update_bb)
                            || loops_of[update_bb] != loops_of[h_bb]
                            || dominates(j_bb, update_bb)
                            || successors(self.blocks[update_bb].term).len() != 1
                            || successors(self.blocks[update_bb].term)[0] != j_bb
                            || update_val == V::Inst(hp)
                            || update_val == V::Inst(jp)
                        {
                            continue;
                        }
                        if let V::Inst(ui) = update_val {
                            let ub = owner[ui as usize];
                            if ub == usize::MAX || !dominates(ub, update_bb) {
                                continue;
                            }
                        }
                        // Neither `update_bb` nor `j_bb` may come round again without
                        // passing `h_bb`.
                        let mut re_seen = vec![false; n_blocks];
                        let mut re_stk: Vec<usize> = successors(self.blocks[j_bb].term)
                            .iter()
                            .copied()
                            .filter(|&s| s != h_bb && loop_set.contains(&s))
                            .collect();
                        let mut re_enters = false;
                        while let Some(cur) = re_stk.pop() {
                            if cur == j_bb || cur == update_bb {
                                re_enters = true;
                                break;
                            }
                            if re_seen[cur] {
                                continue;
                            }
                            re_seen[cur] = true;
                            for &s in successors(self.blocks[cur].term).iter() {
                                if s != h_bb && loop_set.contains(&s) && !re_seen[s] {
                                    re_stk.push(s);
                                }
                            }
                        }
                        if re_enters {
                            continue;
                        }
                        // Every other join that reads `jp` is outside the loop, reached from
                        // a block of it.
                        let mut exits_map: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
                        let mut ok_exits = true;
                        for &u in &phi_users[jp as usize] {
                            if u == hp {
                                continue;
                            }
                            let ub = owner[u as usize];
                            if ub == usize::MAX
                                || loop_set.contains(&ub)
                                || !is_phi_inst[u as usize]
                            {
                                ok_exits = false;
                                break;
                            }
                            let Op::Phi(e_inc) = &self.insts[u as usize].op else {
                                ok_exits = false;
                                break;
                            };
                            for &(ev, ep) in e_inc {
                                if ev == V::Inst(jp) {
                                    if !loop_set.contains(&ep) || !dominates(j_bb, ep) {
                                        ok_exits = false;
                                        break;
                                    }
                                    exits_map.entry(ep).or_default().push(u);
                                }
                            }
                            if !ok_exits {
                                break;
                            }
                        }
                        if !ok_exits || exits_map.is_empty() {
                            continue;
                        }
                        for v in exits_map.values_mut() {
                            v.sort_unstable();
                            v.dedup();
                        }
                        found.push(Carried {
                            loop_id: lid,
                            header_phi: hp,
                            join_phi: jp,
                            h_bb,
                            j_bb,
                            pre_bb,
                            update_bb,
                            seed,
                            update_val,
                            exits: exits_map.into_iter().collect(),
                        });
                    }
                }
                let carried_limit = MAX_CARRIED.min(cap);
                let mut carried_touched: HashSet<u32> = HashSet::new();
                for value in found {
                    if carried_places.len() >= carried_limit {
                        break;
                    }
                    if carried_touched.contains(&value.header_phi)
                        || carried_touched.contains(&value.join_phi)
                        || value.exits.iter().any(|(_, eps)| {
                            eps.iter().any(|ep| used_defs.contains(ep))
                        })
                        || matches!(value.seed, V::Inst(si) if used_defs.contains(&si))
                        || matches!(value.update_val, V::Inst(ui) if used_defs.contains(&ui))
                    {
                        continue;
                    }
                    let mut occ: HashSet<usize> = nat_loops[value.loop_id].iter().copied().collect();
                    occ.insert(value.pre_bb);
                    for &enc in &loops_of[value.pre_bb] {
                        occ.extend(nat_loops[enc].iter().copied());
                    }
                    let chosen_slot = slot_occ
                        .iter()
                        .position(|used| used.is_disjoint(&occ))
                        .or_else(|| {
                            if slot_occ.len() < cap {
                                slot_occ.push(HashSet::new());
                                Some(slot_occ.len() - 1)
                            } else {
                                None
                            }
                        });
                    if let Some(s) = chosen_slot {
                        slot_occ[s].extend(occ);
                        used_defs.insert(value.header_phi);
                        used_defs.insert(value.join_phi);
                        carried_touched.insert(value.header_phi);
                        carried_touched.insert(value.join_phi);
                        for (_, eps) in &value.exits {
                            carried_touched.extend(eps.iter().copied());
                        }
                        carried_places.push((s, value));
                    }
                }
            }

            for mut cand in ranked {
                if assignments.len() >= max_values || !used_defs.insert(cand.def_id) {
                    continue;
                }
                let occ = Self::tgsm_occupied_blocks(
                    cand.def_bb,
                    &cand.targets,
                    &tree.preds,
                    &loops_of,
                    &nat_loops,
                );
                let chosen_slot = slot_occ
                    .iter()
                    .position(|used| used.is_disjoint(&occ))
                    .or_else(|| {
                        if slot_occ.len() < cap {
                            slot_occ.push(HashSet::new());
                            Some(slot_occ.len() - 1)
                        } else {
                            None
                        }
                    });
                if let Some(s) = chosen_slot {
                    slot_occ[s].extend(occ);
                    cand.bitcast_peels.retain(|(bc_id, _)| used_defs.insert(*bc_id));
                    assignments.push((s, cand));
                }
            }
            phys_slots = slot_occ.len();
        }
        if (assignments.is_empty() && carried_places.is_empty()) || phys_slots == 0 {
            return false;
        }

        // The thread's index in its group, at the top of the entry block.
        let i32t = self.int(32);
        let f32t = self.float();
        let lane_id = if let Some(tid) = flat_tid {
            tid
        } else {
            let fty = self.func_ty(i32t, vec![i32t]);
            let _ = self.ptr(fty);
            let f = self.function("dx.op.flattenedThreadIdInGroup.i32", fty, Some(Attr::ReadNone), false);
            let opc96 = self.i32(96);
            let base = self.blocks[0].body.len();
            let V::Inst(tid) = self.call(0, f, vec![opc96]) else {
                unreachable!()
            };
            let tail = self.blocks[0].body.split_off(base);
            self.blocks[0].body.splice(0..0, tail);
            tid
        };
        let lane = V::Inst(lane_id);

        // `[threads * places x i32]`: a thread's own dwords are `threads` apart.
        let arr_ty = self.array(threads * (phys_slots as u32), i32t);
        let global = self.global(SPILL, arr_ty, 3);

        for (slot, cand) in &assignments {
            let slot = *slot;
            let v = V::Inst(cand.def_id);
            let v_ty = self.insts[cand.def_id as usize].ty;
            let k = self.i32((slot as u32) * threads);

            // The write, right after the definition (a join: at its block's start).
            let start = if cand.is_phi {
                if cand.def_bb == 0 {
                    self.blocks[0]
                        .body
                        .iter()
                        .position(|&x| x == lane_id)
                        .unwrap()
                        + 1
                } else {
                    0
                }
            } else {
                self.blocks[cand.def_bb]
                    .body
                    .iter()
                    .position(|&x| x == cand.def_id)
                    .unwrap()
                    + 1
            };
            let base = self.blocks[cand.def_bb].body.len();
            let idx = if slot == 0 {
                lane
            } else {
                self.bin(cand.def_bb, Bin::Add, lane, k)
            };
            let ptr = self.element(cand.def_bb, global, idx);
            let scalar = if v_ty == f32t {
                self.cast(cand.def_bb, Cast::Bitcast, v, i32t)
            } else {
                v
            };
            self.store(cand.def_bb, ptr, scalar);
            let added = self.blocks[cand.def_bb].body.split_off(base);
            self.blocks[cand.def_bb].body.splice(start..start, added);

            // A read before the first late use in each block.
            for (u_bb, dests) in &cand.targets {
                let mut earliest_pos = self.blocks[*u_bb]
                    .body
                    .iter()
                    .position(|&x| x == dests[0])
                    .unwrap();
                for (_, bc_targets) in &cand.bitcast_peels {
                    if let Some((_, bc_dests)) = bc_targets.iter().find(|(b, _)| b == u_bb)
                        && let Some(p) = self.blocks[*u_bb]
                            .body
                            .iter()
                            .position(|&x| x == bc_dests[0])
                        && p < earliest_pos
                    {
                        earliest_pos = p;
                    }
                }
                let at = earliest_pos;
                let base = self.blocks[*u_bb].body.len();
                let idx = if slot == 0 {
                    lane
                } else {
                    self.bin(*u_bb, Bin::Add, lane, k)
                };
                let src_ptr = self.element(*u_bb, global, idx);
                let fresh = self.load(*u_bb, src_ptr);
                let mut f32_view: Option<V> = None;
                let repl = if v_ty == f32t {
                    let fv = self.cast(*u_bb, Cast::Bitcast, fresh, f32t);
                    f32_view = Some(fv);
                    fv
                } else {
                    fresh
                };
                for &d in dests {
                    let swapped = swap_operand(&mut self.insts[d as usize].op, v, repl);
                    debug_assert!(swapped > 0);
                }
                for (bc_id, bc_targets) in &cand.bitcast_peels {
                    let Some((_, bc_dests)) = bc_targets.iter().find(|(b, _)| b == u_bb) else {
                        continue;
                    };
                    let bc_ty = self.insts[*bc_id as usize].ty;
                    let bc_repl = if bc_ty == i32t {
                        fresh
                    } else if let Some(fv) = f32_view {
                        fv
                    } else {
                        let fv = self.cast(*u_bb, Cast::Bitcast, fresh, f32t);
                        f32_view = Some(fv);
                        fv
                    };
                    for &d in bc_dests {
                        swap_operand(&mut self.insts[d as usize].op, V::Inst(*bc_id), bc_repl);
                    }
                }
                let added = self.blocks[*u_bb].body.split_off(base);
                self.blocks[*u_bb].body.splice(at..at, added);
            }
        }

        // A carried value: the seed written before the loop, each new value where
        // it is made, read at each way out; its two joins go.
        for (slot, value) in &carried_places {
            let slot = *slot;
            let v_ty = self.insts[value.header_phi as usize].ty;
            let k = self.i32((slot as u32) * threads);

            // The writes.
            for &(bb, val) in &[(value.pre_bb, value.seed), (value.update_bb, value.update_val)] {
                let idx = if slot == 0 {
                    lane
                } else {
                    self.bin(bb, Bin::Add, lane, k)
                };
                let ptr = self.element(bb, global, idx);
                let scalar = if v_ty == f32t {
                    self.cast(bb, Cast::Bitcast, val, i32t)
                } else {
                    val
                };
                self.store(bb, ptr, scalar);
            }

            // The reads.
            for (ex_bb, exit_phis) in &value.exits {
                let idx = if slot == 0 {
                    lane
                } else {
                    self.bin(*ex_bb, Bin::Add, lane, k)
                };
                let ptr = self.element(*ex_bb, global, idx);
                let fresh = self.load(*ex_bb, ptr);
                let repl = if v_ty == f32t {
                    self.cast(*ex_bb, Cast::Bitcast, fresh, f32t)
                } else {
                    fresh
                };
                for &ep in exit_phis {
                    if let Op::Phi(inc) = &mut self.insts[ep as usize].op {
                        for (ev, eb) in inc.iter_mut() {
                            if *ev == V::Inst(value.join_phi) && *eb == *ex_bb {
                                *ev = repl;
                            }
                        }
                    }
                }
            }

            // The joins.
            self.blocks[value.h_bb].phis.retain(|&p| p != value.header_phi);
            self.blocks[value.j_bb].phis.retain(|&p| p != value.join_phi);
        }

        self.drop_dead();
        true
    }
}

#[cfg(test)]
mod tests;
