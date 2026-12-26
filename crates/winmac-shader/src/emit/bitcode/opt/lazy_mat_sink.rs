//! Mac (`WINMAC_LAZY_MAT_SINK`, `emit::Options::lazy_mat_sink`): values of
//! read-only buffers that a program reads long before it needs them are read
//! where they are needed, so that they are not held in registers in between.
//!
//! - [`Module::sink_table_mux_loops`]: a loop that picks one of at least three
//!   rows of up to four dwords, all read before the loop, by a chain of
//!   `index == k ? row : previous` reads only the row it picks, inside the
//!   loop. Taken only where every read of the table goes with it. Level 2
//!   ([`rows`]): outside loops too, rows of up to 32 dwords, and where the
//!   comparisons have other readers.
//! - [`Module::sink_loads`]: in a program of [`SINK_MIN_LIVE_INSTS`]
//!   instructions or more, a read whose values are all used further down
//!   moves to the block that dominates those uses, never into a loop.
//!   Level 2: from [`SINK_MIN_LIVE_INSTS_MORE`].
//!
//! Exact: the same reads of the same places, of memory that is not written
//! between the old place and the new one: the views are not UAVs, and no
//! store, atomic, barrier or other call with an effect can run on a path
//! between the two (the same memory may be bound a second time for writing).
//! The host's own tables stay where they are.
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use std::collections::{HashMap, HashSet, VecDeque};

use super::super::{Bin, Cast, Const, Inst, Module, Op, Term, Ty, TypeDef, V, for_each_operand, pred, successors};
use super::{DEAD, Tree, map_operands};

mod rows;

/// Instructions from which a program's reads are moved down.
const SINK_MIN_LIVE_INSTS: usize = 3_000;
const SINK_MIN_LIVE_INSTS_MORE: usize = 1_200;
/// How far (in instructions) a read with one value has to be from its use.
const SINK_MIN_SPAN_INSTS: usize = 64;
/// Rounds over the tables of a program.
const MAX_MUX_ROUNDS: usize = 6;

/// Decoded single-lane RO `rawBufferLoad.{f32,i32}` (`mask=1, align=4`) table entry.
#[derive(Clone, Copy, Debug)]
struct TableEntry {
    load_inst: u32,
    extract_inst: u32,
    func_id: u32,
    handle: V,
    base: V,
    row_off: u32,
    lane_delta: u32,
    row_is_or: bool,
    cast_ty: Option<Ty>,
}

/// Planned rewrite for one loop block containing a `K x W` table-mux select chain.
struct MuxPlan {
    block: usize,
    idx_v: V,
    k_start: u32,
    k_count: u32,
    handle: V,
    base: V,
    row_off0: u32,
    stride: u32,
    row_is_or: bool,
    /// Per-lane metadata (`len == W`, `1..=4`).
    lanes: Vec<MuxLane>,
    /// All `icmp` + `select` instructions belonging to the mux chain in `block`.
    drop_set: HashSet<u32>,
    /// All pre-loaded table `(leaf_val, extract_inst, load_inst)` triples consumed by this mux chain (`K * W`).
    table_vals: Vec<(u32, u32, u32)>,
}

#[derive(Clone, Copy)]
struct MuxLane {
    seed: V,
    final_inst: u32,
    func_id: u32,
    lane_delta: u32,
    cast_ty: Option<Ty>,
}

/// Computes `dominates(a, b)` using `tree.idom`.
fn parents(tree: &Tree) -> Vec<usize> {
    let mut idom = vec![usize::MAX; tree.children.len()];
    idom[0] = 0;
    for (b, children) in tree.children.iter().enumerate() {
        for &c in children {
            idom[c] = b;
        }
    }
    idom
}

fn dom_check(idom: &[usize], a: usize, mut b: usize) -> bool {
    if a == b {
        return true;
    }
    let n = idom.len();
    if a >= n || b >= n || idom[a] == usize::MAX || idom[b] == usize::MAX {
        return false;
    }
    while b != a && b != 0 {
        let p = idom[b];
        if p == usize::MAX || p == b {
            return false;
        }
        b = p;
    }
    b == a
}

/// Lowest common ancestor of two reached blocks in `tree.idom`.
fn dom_lca(idom: &[usize], mut a: usize, b: usize) -> usize {
    if a == usize::MAX || b == usize::MAX {
        return usize::MAX;
    }
    if a == b {
        return a;
    }
    // Collect ancestors of `a`.
    let mut anc = HashSet::new();
    let mut cur = a;
    loop {
        anc.insert(cur);
        if cur == 0 {
            break;
        }
        let p = idom[cur];
        if p == usize::MAX || p == cur {
            break;
        }
        cur = p;
    }
    a = b;
    loop {
        if anc.contains(&a) {
            return a;
        }
        if a == 0 {
            return usize::MAX;
        }
        let p = idom[a];
        if p == usize::MAX || p == a {
            return usize::MAX;
        }
        a = p;
    }
}

/// Computes sorted list of natural loop headers enclosing each block.
fn compute_natural_loops(m: &Module, tree: &Tree, idom: &[usize]) -> (Vec<Vec<usize>>, HashMap<usize, HashSet<usize>>) {
    let n = m.blocks.len();
    let mut loops_of: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut loop_bodies: HashMap<usize, HashSet<usize>> = HashMap::new();
    for &u in &tree.order {
        for &h in successors(m.blocks[u].term).iter() {
            if dom_check(idom, h, u) {
                let body = loop_bodies.entry(h).or_default();
                body.insert(h);
                let mut stk = vec![u];
                while let Some(x) = stk.pop() {
                    if body.insert(x) {
                        for &p in &tree.preds[x] {
                            stk.push(p);
                        }
                    }
                }
            }
        }
    }
    for (&h, body) in &loop_bodies {
        for &b in body {
            loops_of[b].push(h);
        }
    }
    for ls in &mut loops_of {
        ls.sort_unstable();
        ls.dedup();
    }
    (loops_of, loop_bodies)
}
/// Returns `true` if `def_b` can reach a `Term::Ret` (or any block with no successors)
/// without passing through `target_b` (i.e., `target_b` does NOT post-dominate `def_b`).
fn can_bypass_target(m: &Module, def_b: usize, target_b: usize) -> bool {
    if def_b == target_b {
        return false;
    }
    let n = m.blocks.len();
    let mut seen = vec![false; n];
    let mut q = VecDeque::new();
    seen[def_b] = true;
    seen[target_b] = true;
    q.push_back(def_b);
    while let Some(b) = q.pop_front() {
        let succs = successors(m.blocks[b].term);
        if succs.is_empty() {
            return true;
        }
        for &s in succs.iter() {
            if !seen[s] {
                seen[s] = true;
                q.push_back(s);
            }
        }
    }
    false
}

/// Backward-BFS buffer-write alias query between `(def_b, load_pos)` and `(target_b, insert_pos)`.
fn has_intervening_buf_write(
    tree: &Tree,
    blk_has_write: &[bool],
    first_write: &[usize],
    last_write: &[usize],
    def_b: usize,
    load_pos: usize,
    target_b: usize,
    insert_pos: usize,
) -> bool {
    if def_b == target_b {
        return blk_has_write[def_b]
            && first_write[def_b] < insert_pos
            && last_write[def_b] > load_pos;
    }
    if blk_has_write[target_b] && first_write[target_b] < insert_pos {
        return true;
    }
    if blk_has_write[def_b] && last_write[def_b] > load_pos {
        return true;
    }
    let n = tree.preds.len();
    let mut seen = vec![false; n];
    let mut q = VecDeque::new();
    for &p in &tree.preds[target_b] {
        if p != def_b && !seen[p] {
            seen[p] = true;
            q.push_back(p);
        }
    }
    while let Some(cur) = q.pop_front() {
        if blk_has_write[cur] {
            return true;
        }
        for &p in &tree.preds[cur] {
            if p != def_b && !seen[p] {
                seen[p] = true;
                q.push_back(p);
            }
        }
    }
    false
}
impl Module {
    /// Runs both parts. Returns the loops rewritten and the reads moved.
    pub(crate) fn lazy_mat_sink(&mut self, level: u8) -> (usize, usize) {
        if self.blocks.is_empty() || level == 0 {
            return (0, 0);
        }
        let mut mux = self.sink_table_mux_loops();
        if level >= 2 {
            mux += self.sink_rows();
        }
        let sunk = self.sink_loads(if level >= 2 { SINK_MIN_LIVE_INSTS_MORE } else { SINK_MIN_LIVE_INSTS });
        (mux, sunk)
    }

    /// Whether `v` is the `annotateHandle` of a view of the resource kind
    /// `kind` that is not a UAV.
    fn view_not_written(&self, v: V, kind: i64) -> bool {
        let V::Inst(i) = v else { return false };
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return false;
        };
        if self.funcs[*f as usize].name != "dx.op.annotateHandle" || args.len() != 3 {
            return false;
        }
        let V::Const(c) = args[2] else { return false };
        let Const::Aggregate(fields) = &self.consts[c as usize].1 else {
            return false;
        };
        // The low byte is the resource kind; bit 12 says it is a UAV.
        fields.first().is_some_and(|&p| {
            matches!(self.consts[p as usize].1, Const::Int(p) if p & 0x10ff == kind)
        })
    }

    /// Whether `v` is `Add`/`Or` with one constant `i32` operand.
    fn is_add_or_const(&self, v: V) -> bool {
        let V::Inst(i) = v else { return false };
        matches!(
            self.insts[i as usize].op,
            Op::Bin(Bin::Or | Bin::Add, a, b)
                if self.int_value(a).is_some() || self.int_value(b).is_some()
        )
    }

    /// Decodes an address into `(base, row_off, lane_delta, row_is_or)` matching:
    /// - `add(or(base, row_off), lane_delta)`
    /// - `or(base, row_off)` (`lane_delta = 0`)
    /// - `add(add(base, row_off), lane_delta)`
    /// - `add(base, row_off)` (`lane_delta = 0`)
    fn decode_table_addr(&self, addr: V) -> Option<(V, u32, u32, bool)> {
        let V::Inst(ai) = addr else { return None };
        let mut lane_delta = 0u32;
        let inner = match self.insts[ai as usize].op {
            Op::Bin(Bin::Add, x, y) => {
                if let Some(c) = self.int_value(y) {
                    let c = c as u32;
                    if self.is_add_or_const(x) {
                        lane_delta = c;
                        x
                    } else {
                        return Some((x, c, 0, false));
                    }
                } else if let Some(c) = self.int_value(x) {
                    let c = c as u32;
                    if self.is_add_or_const(y) {
                        lane_delta = c;
                        y
                    } else {
                        return Some((y, c, 0, false));
                    }
                } else {
                    return None;
                }
            }
            Op::Bin(Bin::Or, _, _) => addr,
            _ => return None,
        };
        let V::Inst(ii) = inner else { return None };
        match self.insts[ii as usize].op {
            Op::Bin(Bin::Or, x, y) => {
                if let Some(c) = self.int_value(y) {
                    Some((x, c as u32, lane_delta, true))
                } else if let Some(c) = self.int_value(x) {
                    Some((y, c as u32, lane_delta, true))
                } else {
                    None
                }
            }
            Op::Bin(Bin::Add, x, y) => {
                if let Some(c) = self.int_value(y) {
                    Some((x, c as u32, lane_delta, false))
                } else if let Some(c) = self.int_value(x) {
                    Some((y, c as u32, lane_delta, false))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Decodes a pre-loaded table cell value (`[bitcast] -> extractvalue(ld, 0) -> rawBufferLoad(mask=1, align=4)`).
    fn decode_table_entry(&self, val: V, ro_handles: &HashSet<V>) -> Option<TableEntry> {
        let V::Inst(mut cur) = val else { return None };
        let mut cast_ty = None;
        if let Op::Cast(Cast::Bitcast, src) = self.insts[cur as usize].op {
            cast_ty = Some(self.insts[cur as usize].ty);
            let V::Inst(si) = src else { return None };
            cur = si;
        }
        let Op::Extract(V::Inst(ld), 0) = self.insts[cur as usize].op else {
            return None;
        };
        let Op::Call(fid, args) = &self.insts[ld as usize].op else {
            return None;
        };
        let name = self.funcs[*fid as usize].name.as_str();
        if (name != "dx.op.rawBufferLoad.f32" && name != "dx.op.rawBufferLoad.i32")
            || args.len() != 6
        {
            return None;
        }
        let handle = args[1];
        if !ro_handles.contains(&handle) {
            return None;
        }
        if !matches!(args[3], V::Const(c) if matches!(self.consts[c as usize].1, Const::Undef))
            || self.int_value(args[4]) != Some(1)
            || self.int_value(args[5]) != Some(4)
        {
            return None;
        }
        let (base, row_off, lane_delta, row_is_or) = self.decode_table_addr(args[2])?;
        Some(TableEntry {
            load_inst: ld,
            extract_inst: cur,
            func_id: *fid,
            handle,
            base,
            row_off,
            lane_delta,
            row_is_or,
            cast_ty,
        })
    }

    /// Reads only the row a loop picks, inside the loop.
    pub(super) fn sink_table_mux_loops(&mut self) -> usize {
        let mut total_rewritten = 0usize;
        for _round in 0..MAX_MUX_ROUNDS {
            let tree = self.dominator_tree();
            let idom = parents(&tree);
            let effects = self.effects();
            let n_blocks = self.blocks.len();
            let (loops_of, loop_bodies) = compute_natural_loops(self, &tree, &idom);
            if loop_bodies.is_empty() {
                break;
            }

            let mut ro_handles = HashSet::new();
            for i in 0..self.insts.len() {
                let v = V::Inst(i as u32);
                if self.view_not_written(v, 11) {
                    ro_handles.insert(v);
                }
            }
            if ro_handles.is_empty() {
                break;
            }

            let mut def_bb = vec![usize::MAX; self.insts.len()];
            let mut def_pos = vec![0usize; self.insts.len()];
            let mut is_phi = vec![false; self.insts.len()];
            let mut users: Vec<Vec<u32>> = vec![Vec::new(); self.insts.len()];
            let mut term_used = vec![false; self.insts.len()];
            let mut blk_has_write = vec![false; n_blocks];
            let mut first_write = vec![usize::MAX; n_blocks];
            let mut last_write = vec![0usize; n_blocks];

            for &b in &tree.order {
                let blk = &self.blocks[b];
                for &p in &blk.phis {
                    def_bb[p as usize] = b;
                    is_phi[p as usize] = true;
                    for_each_operand(&self.insts[p as usize].op, |v| {
                        if let V::Inst(u) = v {
                            users[u as usize].push(p);
                        }
                    });
                }
                for (pos, &i) in blk.body.iter().enumerate() {
                    def_bb[i as usize] = b;
                    def_pos[i as usize] = pos;
                    if self.has_effect(&effects, i) {
                        blk_has_write[b] = true;
                        if first_write[b] == usize::MAX {
                            first_write[b] = pos;
                        }
                        last_write[b] = pos;
                    }
                    for_each_operand(&self.insts[i as usize].op, |v| {
                        if let V::Inst(u) = v {
                            users[u as usize].push(i);
                        }
                    });
                }
                if let Some(Term::CondBr(V::Inst(c), ..)) = blk.term {
                    term_used[c as usize] = true;
                }
            }

            // Collect candidate plans across all distinct loop blocks first so we can check
            // whether pre-loaded table entries shared across multiple arms become 100% dead.
            let mut candidates: Vec<MuxPlan> = Vec::new();
            for &b in &tree.order {
                if loops_of[b].is_empty() {
                    continue;
                }
                // Check that NONE of the enclosing loops for `b` contain any buffer write/atomic/UAV-barrier.
                let loop_clean = loops_of[b].iter().all(|h| {
                    loop_bodies[h].iter().all(|&lb| !blk_has_write[lb])
                });
                if !loop_clean {
                    continue;
                }

                // Group `icmp eq i32 %idx, k` (0 <= k <= 64) in `b.body` by `%idx`.
                let mut by_idx: HashMap<V, Vec<(u32, u32)>> = HashMap::new();
                for &i in &self.blocks[b].body {
                    let Op::Cmp(pred::EQ, lhs, rhs) = self.insts[i as usize].op else {
                        continue;
                    };
                    if term_used[i as usize] {
                        continue;
                    }
                    let (idx_v, k_opt) = if let Some(c) = self.int_value(rhs) {
                        (lhs, u32::try_from(c).ok())
                    } else if let Some(c) = self.int_value(lhs) {
                        (rhs, u32::try_from(c).ok())
                    } else {
                        continue;
                    };
                    let Some(k) = k_opt else { continue };
                    if k > 64 {
                        continue;
                    }
                    if self.types[self.type_of(idx_v).0 as usize] != TypeDef::Int(32) {
                        continue;
                    }
                    by_idx.entry(idx_v).or_default().push((k, i));
                }

                let mut found_for_b: Option<MuxPlan> = None;
                let mut idx_keys: Vec<V> = by_idx.keys().copied().collect();
                idx_keys.sort();
                'idx_loop: for idx_v in idx_keys {
                    let mut pairs = by_idx.remove(&idx_v).unwrap();
                    pairs.sort_by_key(|&(k, _)| k);
                    // Require unique `icmp` per key `k`.
                    let mut key_map: Vec<(u32, u32)> = Vec::new();
                    let mut dup = false;
                    for &(k, cmp_i) in &pairs {
                        if key_map.last().is_some_and(|&(pk, _)| pk == k) {
                            dup = true;
                            break;
                        }
                        key_map.push((k, cmp_i));
                    }
                    if dup || key_map.len() < 3 {
                        continue;
                    }

                    // Find the longest contiguous run of keys `k_start..=k_end` (`len >= 3`).
                    let mut run_start = 0usize;
                    while run_start < key_map.len() {
                        let mut run_end = run_start + 1;
                        while run_end < key_map.len()
                            && key_map[run_end].0 == key_map[run_end - 1].0 + 1
                        {
                            run_end += 1;
                        }
                        let run = &key_map[run_start..run_end];
                        run_start = run_end;
                        if run.len() < 3 {
                            continue;
                        }

                        if let Some(plan) = self.try_build_mux_plan(
                            b,
                            idx_v,
                            run,
                            &tree,
                            &idom,
                            &loops_of,
                            &ro_handles,
                            &def_bb,
                            &def_pos,
                            &is_phi,
                            &users,
                            &term_used,
                            &blk_has_write,
                            &first_write,
                            &last_write,
                        ) {
                            found_for_b = Some(plan);
                            break 'idx_loop;
                        }
                    }
                }
                if let Some(plan) = found_for_b {
                    candidates.push(plan);
                }
            }

            if candidates.is_empty() {
                break;
            }

            // Filter candidates by profitability: keep plans whose pre-loaded table values
            // are ONLY used by the union of committed mux plans (so all hoisted loads die!).
            let mut active = vec![true; candidates.len()];
            loop {
                let mut mux_drops: HashSet<u32> = HashSet::new();
                for (ci, plan) in candidates.iter().enumerate() {
                    if active[ci] {
                        mux_drops.extend(plan.drop_set.iter().copied());
                    }
                }
                let mut changed = false;
                for (ci, plan) in candidates.iter().enumerate() {
                    if !active[ci] {
                        continue;
                    }
                    let all_dead = plan.table_vals.iter().all(|&(tv, ex_i, ld_i)| {
                        let tv_ok = !term_used[tv as usize]
                            && users[tv as usize].iter().all(|u| mux_drops.contains(u));
                        let ex_ok = ex_i == tv
                            || (!term_used[ex_i as usize]
                                && users[ex_i as usize]
                                    .iter()
                                    .all(|&u| u == tv || mux_drops.contains(&u)));
                        let ld_ok = !term_used[ld_i as usize]
                            && users[ld_i as usize].iter().all(|&u| u == ex_i);
                        tv_ok && ex_ok && ld_ok
                    });
                    if !all_dead {
                        active[ci] = false;
                        changed = true;
                    }
                }
                if !changed {
                    break;
                }
            }

            let committed: Vec<MuxPlan> = candidates
                .into_iter()
                .zip(active)
                .filter_map(|(p, ok)| ok.then_some(p))
                .collect();
            if committed.is_empty() {
                break;
            }

            // Apply each committed plan (all operate on distinct blocks `plan.block`),
            // threading `global_repl` in case an earlier plan's `final_inst` feeds a later plan.
            let mut global_repl: HashMap<u32, V> = HashMap::new();
            for mut plan in committed {
                let resolve_v = |v: V, map: &HashMap<u32, V>| -> V {
                    let mut cur = v;
                    while let V::Inst(i) = cur {
                        match map.get(&i) {
                            Some(&nv) => cur = nv,
                            None => break,
                        }
                    }
                    cur
                };
                plan.idx_v = resolve_v(plan.idx_v, &global_repl);
                plan.handle = resolve_v(plan.handle, &global_repl);
                plan.base = resolve_v(plan.base, &global_repl);
                for lane in &mut plan.lanes {
                    lane.seed = resolve_v(lane.seed, &global_repl);
                }
                let plan_repl = self.apply_mux_plan(plan, &def_bb, &def_pos, &is_phi);
                global_repl.extend(plan_repl);
                total_rewritten += 1;
            }
            self.optimise(DEAD);
        }
        total_rewritten
    }

    #[allow(clippy::too_many_arguments)]
    fn try_build_mux_plan(
        &self,
        b: usize,
        idx_v: V,
        run: &[(u32, u32)],
        tree: &Tree,
        idom: &[usize],
        loops_of: &[Vec<usize>],
        ro_handles: &HashSet<V>,
        def_bb: &[usize],
        def_pos: &[usize],
        is_phi: &[bool],
        users: &[Vec<u32>],
        term_used: &[bool],
        blk_has_write: &[bool],
        first_write: &[usize],
        last_write: &[usize],
    ) -> Option<MuxPlan> {
        let k_start = run[0].0;
        let k_count = run.len() as u32;
        let first_cmp = run[0].1;

        // Every user of every `cmp_k` in the run must be a `Select(V::Inst(cmp_k), t_v, f_v)` in `b`.
        let mut first_sels: Vec<(u32, V, V)> = Vec::new();
        for &u in &users[first_cmp as usize] {
            if def_bb[u as usize] != b || is_phi[u as usize] {
                return None;
            }
            let Op::Select(c, t_v, f_v) = self.insts[u as usize].op else {
                return None;
            };
            if c != V::Inst(first_cmp) {
                return None;
            }
            first_sels.push((u, t_v, f_v));
        }
        let width = first_sels.len();
        if width == 0 || width > 4 {
            return None;
        }
        // Sort initial lane selects by position in `b.body` for determinism.
        first_sels.sort_by_key(|&(u, _, _)| def_pos[u as usize]);

        let mut drop_set: HashSet<u32> = HashSet::new();
        drop_set.insert(first_cmp);
        let mut cur_sels: Vec<u32> = Vec::with_capacity(width);
        let mut seeds: Vec<V> = Vec::with_capacity(width);
        // `grid[k_off][j]` = `(raw_table_val, decoded_entry)`.
        let mut grid: Vec<Vec<(u32, TableEntry)>> = Vec::with_capacity(run.len());
        let mut row0 = Vec::with_capacity(width);
        for &(sel_u, t_v, f_v) in &first_sels {
            let V::Inst(tv_i) = t_v else { return None };
            let entry = self.decode_table_entry(t_v, ro_handles)?;
            drop_set.insert(sel_u);
            cur_sels.push(sel_u);
            seeds.push(f_v);
            row0.push((tv_i, entry));
        }
        grid.push(row0);

        // Trace remaining `k_off = 1..run.len()` along every lane `j in 0..width`.
        for &(_, cmp_k) in &run[1..] {
            if users[cmp_k as usize].len() != width {
                return None;
            }
            drop_set.insert(cmp_k);
            let mut next_sels = vec![u32::MAX; width];
            let mut row_entries = vec![None; width];
            for &u in &users[cmp_k as usize] {
                if def_bb[u as usize] != b || is_phi[u as usize] {
                    return None;
                }
                let Op::Select(c, t_v, f_v) = self.insts[u as usize].op else {
                    return None;
                };
                if c != V::Inst(cmp_k) {
                    return None;
                }
                let V::Inst(prev_u) = f_v else { return None };
                let lane_j = cur_sels.iter().position(|&s| s == prev_u)?;
                if next_sels[lane_j] != u32::MAX {
                    return None;
                }
                // Intermediate select `prev_u` must have NO other uses outside this chain.
                if term_used[prev_u as usize] || users[prev_u as usize] != [u] {
                    return None;
                }
                let V::Inst(tv_i) = t_v else { return None };
                let entry = self.decode_table_entry(t_v, ro_handles)?;
                next_sels[lane_j] = u;
                row_entries[lane_j] = Some((tv_i, entry));
                drop_set.insert(u);
            }
            if next_sels.contains(&u32::MAX) {
                return None;
            }
            cur_sels = next_sels;
            grid.push(row_entries.into_iter().map(Option::unwrap).collect());
        }

        // Validate uniform handle, base, `row_is_or`, affine `row_off`, per-lane `lane_delta`/`func_id`/`cast_ty`,
        // dominance, loop-invariance, and zero intervening buffer writes.
        let e00 = grid[0][0].1;
        let handle = e00.handle;
        let base = e00.base;
        let row_is_or = e00.row_is_or;
        let row_off0 = e00.row_off;
        let row_off1 = grid[1][0].1.row_off;
        let stride = row_off1.checked_sub(row_off0)?;
        if stride == 0 || stride > 4096 {
            return None;
        }
        // `handle` and `base` must dominate `b` (and NOT be defined inside `b.body` after split).
        if let V::Inst(hi) = handle
            && (def_bb[hi as usize] == b || !dom_check(idom, def_bb[hi as usize], b))
        {
            return None;
        }
        if let V::Inst(bi) = base
            && (def_bb[bi as usize] == b || !dom_check(idom, def_bb[bi as usize], b))
        {
            return None;
        }

        let mut table_vals = Vec::with_capacity(run.len() * width);
        let mut lanes = Vec::with_capacity(width);
        for j in 0..width {
            let e0j = grid[0][j].1;
            if e0j.lane_delta >= 256 {
                return None;
            }
            for (k_off, row) in grid.iter().enumerate() {
                let (tv_i, ent) = row[j];
                let expected_row_off = row_off0.checked_add(stride.checked_mul(k_off as u32)?)?;
                if ent.handle != handle
                    || ent.base != base
                    || ent.row_is_or != row_is_or
                    || ent.row_off != expected_row_off
                    || ent.lane_delta != e0j.lane_delta
                    || ent.func_id != e0j.func_id
                    || ent.cast_ty != e0j.cast_ty
                {
                    return None;
                }
                let ld_b = def_bb[ent.load_inst as usize];
                // Pre-loaded table entry must be defined strictly outside `b` and its enclosing loops.
                if ld_b == b
                    || ld_b == usize::MAX
                    || !dom_check(idom, ld_b, b)
                    || loops_of[b].iter().any(|h| loops_of[ld_b].contains(h))
                {
                    return None;
                }
                if has_intervening_buf_write(
                    tree,
                    blk_has_write,
                    first_write,
                    last_write,
                    ld_b,
                    def_pos[ent.load_inst as usize],
                    b,
                    0,
                ) {
                    return None;
                }
                table_vals.push((tv_i, ent.extract_inst, ent.load_inst));
            }
            lanes.push(MuxLane {
                seed: seeds[j],
                final_inst: cur_sels[j],
                func_id: e0j.func_id,
                lane_delta: e0j.lane_delta,
                cast_ty: e0j.cast_ty,
            });
        }

        // Verify clean partition of `b.body` into `prefix` + `drop_set` + `suffix`:
        // `prefix` must hold any definition of `idx_v` or `seeds[j]` that lives in `b.body`,
        // and NO instruction in `prefix` may depend on `drop_set` or `suffix`.
        let mut prefix_end = 0usize;
        for &v in std::iter::once(&idx_v).chain(seeds.iter()) {
            if let V::Inst(vi) = v {
                let vb = def_bb[vi as usize];
                if vb == b {
                    if !is_phi[vi as usize] {
                        if drop_set.contains(&vi) {
                            return None;
                        }
                        prefix_end = prefix_end.max(def_pos[vi as usize] + 1);
                    }
                } else if !dom_check(idom, vb, b) {
                    return None;
                }
            }
        }
        // Check no instruction in `0..prefix_end` is in `drop_set` or uses `drop_set`.
        for &inst_i in &self.blocks[b].body[..prefix_end] {
            if drop_set.contains(&inst_i) {
                return None;
            }
            let mut bad = false;
            for_each_operand(&self.insts[inst_i as usize].op, |v| {
                if let V::Inst(u) = v
                    && drop_set.contains(&u)
                {
                    bad = true;
                }
            });
            if bad {
                return None;
            }
        }

        Some(MuxPlan {
            block: b,
            idx_v,
            k_start,
            k_count,
            handle,
            base,
            row_off0,
            stride,
            row_is_or,
            lanes,
            drop_set,
            table_vals,
        })
    }

    fn apply_mux_plan(
        &mut self,
        plan: MuxPlan,
        def_bb: &[usize],
        def_pos: &[usize],
        is_phi: &[bool],
    ) -> HashMap<u32, V> {
        let b = plan.block;
        let orig_term = self.blocks[b].term.expect("mux block must have terminator");
        let orig_body = std::mem::take(&mut self.blocks[b].body);

        // Compute `prefix_end` (matches `try_build_mux_plan`).
        let mut prefix_end = 0usize;
        for v in std::iter::once(plan.idx_v).chain(plan.lanes.iter().map(|l| l.seed)) {
            if let V::Inst(vi) = v
                && (vi as usize) < def_bb.len()
                && def_bb[vi as usize] == b
                && !is_phi[vi as usize]
            {
                prefix_end = prefix_end.max(def_pos[vi as usize] + 1);
            }
        }

        let mut prefix = Vec::with_capacity(prefix_end);
        let mut suffix = Vec::with_capacity(orig_body.len().saturating_sub(prefix_end));
        for (pos, inst_i) in orig_body.into_iter().enumerate() {
            if plan.drop_set.contains(&inst_i) {
                continue;
            }
            if pos < prefix_end {
                prefix.push(inst_i);
            } else {
                suffix.push(inst_i);
            }
        }
        self.blocks[b].body = prefix;

        let bb_read = self.new_block();
        let bb_merge = self.new_block();

        // In `b`: compute `off = (k_start == 0) ? idx : sub(idx, k_start)` and `in_range = ult(off, k_count)`.
        let off_v = if plan.k_start == 0 {
            plan.idx_v
        } else {
            let ks_c = self.i32(plan.k_start);
            self.bin(b, Bin::Sub, plan.idx_v, ks_c)
        };
        let kc_c = self.i32(plan.k_count);
        let in_range = self.cmp(b, pred::IULT, off_v, kc_c);
        self.blocks[b].term = Some(Term::CondBr(in_range, bb_read, bb_merge));

        // In `bb_read`: compute exact dynamic `row_off_dyn` matching `row_off0 + stride * (idx - k_start)`.
        let row_off_dyn = if plan.stride.is_power_of_two()
            && (plan.row_off0 & (plan.stride - 1)) == 0
        {
            let sh = plan.stride.trailing_zeros();
            let base_step = plan.row_off0 >> sh;
            let step_v = if base_step == 0 {
                off_v
            } else if base_step == plan.k_start {
                plan.idx_v
            } else if base_step > plan.k_start {
                let adj = self.i32(base_step - plan.k_start);
                self.bin(bb_read, Bin::Add, plan.idx_v, adj)
            } else {
                let bs_c = self.i32(base_step);
                self.bin(bb_read, Bin::Add, off_v, bs_c)
            };
            if sh == 0 {
                step_v
            } else {
                let sh_c = self.i32(sh);
                self.bin(bb_read, Bin::Shl, step_v, sh_c)
            }
        } else {
            let scaled = if plan.stride == 1 {
                off_v
            } else if plan.stride.is_power_of_two() {
                let sh_c = self.i32(plan.stride.trailing_zeros());
                self.bin(bb_read, Bin::Shl, off_v, sh_c)
            } else {
                let st_c = self.i32(plan.stride);
                self.bin(bb_read, Bin::Mul, off_v, st_c)
            };
            if plan.row_off0 == 0 {
                scaled
            } else {
                let r0_c = self.i32(plan.row_off0);
                self.bin(bb_read, Bin::Add, scaled, r0_c)
            }
        };

        let row_addr = self.bin(
            bb_read,
            if plan.row_is_or { Bin::Or } else { Bin::Add },
            plan.base,
            row_off_dyn,
        );

        let i32t = self.int(32);
        let op139 = self.i32(139);
        let undef_i32 = self.undef(i32t);
        let mask1 = self.i8(1);
        let align4 = self.i32(4);

        let mut loaded_vals = Vec::with_capacity(plan.lanes.len());
        for lane in &plan.lanes {
            let addr_j = if lane.lane_delta == 0 {
                row_addr
            } else {
                let d_c = self.i32(lane.lane_delta);
                self.bin(bb_read, Bin::Add, row_addr, d_c)
            };
            let ld = self.call(
                bb_read,
                V::Func(lane.func_id),
                vec![op139, plan.handle, addr_j, undef_i32, mask1, align4],
            );
            let ex = self.extract(bb_read, ld, 0);
            let val = if let Some(cty) = lane.cast_ty {
                self.cast(bb_read, Cast::Bitcast, ex, cty)
            } else {
                ex
            };
            loaded_vals.push(val);
        }
        self.blocks[bb_read].term = Some(Term::Br(bb_merge));

        // In `bb_merge`: emit 1 PHI per lane replacing `lane.final_inst`, attach `suffix` and `orig_term`.
        let mut repl: HashMap<u32, V> = HashMap::with_capacity(plan.lanes.len());
        for (lane, loaded_v) in plan.lanes.iter().zip(loaded_vals) {
            let phi_ty = self.insts[lane.final_inst as usize].ty;
            let phi_idx = self.insts.len() as u32;
            self.insts.push(Inst {
                ty: phi_ty,
                op: Op::Phi(vec![(lane.seed, b), (loaded_v, bb_read)]),
            });
            self.blocks[bb_merge].phis.push(phi_idx);
            repl.insert(lane.final_inst, V::Inst(phi_idx));
        }
        self.blocks[bb_merge].body = suffix;
        self.blocks[bb_merge].term = Some(orig_term);

        // Update all PHI incoming predecessor labels `b -> bb_merge` in every successor of `orig_term`
        // (including `b` itself when `b` was a self-backedge loop!).
        for &succ in successors(Some(orig_term)).iter() {
            for &p in &self.blocks[succ].phis {
                if let Op::Phi(inc) = &mut self.insts[p as usize].op {
                    for (_, pred_b) in inc.iter_mut() {
                        if *pred_b == b {
                            *pred_b = bb_merge;
                        }
                    }
                }
            }
        }

        // Replace every use of each `lane.final_inst` with its new PHI across the module.
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                map_operands(&mut self.insts[i as usize].op, |v| {
                    if let V::Inst(vi) = v
                        && let Some(&nv) = repl.get(&vi)
                    {
                        nv
                    } else {
                        v
                    }
                });
            }
        }
        for blk in &mut self.blocks {
            if let Some(Term::CondBr(V::Inst(c), t, f)) = blk.term
                && let Some(&nv) = repl.get(&c)
            {
                blk.term = Some(Term::CondBr(nv, t, f));
            }
        }
        repl
    }

    /// Moves reads down to where their values are used, in programs of
    /// `min_live_insts` instructions or more.
    pub(super) fn sink_loads(&mut self, min_live_insts: usize) -> usize {
        let tree = self.dominator_tree();
        let idom = parents(&tree);
        let effects = self.effects();
        let n_blocks = self.blocks.len();
        if n_blocks <= 1 {
            return 0;
        }
        let live_insts: usize = tree
            .order
            .iter()
            .map(|&b| self.blocks[b].phis.len() + self.blocks[b].body.len())
            .sum();
        if live_insts < min_live_insts {
            return 0;
        }

        let (loops_of, _) = compute_natural_loops(self, &tree, &idom);

        // Raw buffer views (kind 11) and typed buffer views (kind 10).
        let mut ro_raw_handles = HashSet::new();
        let mut ro_typed_handles = HashSet::new();
        for i in 0..self.insts.len() {
            let v = V::Inst(i as u32);
            if self.view_not_written(v, 11) {
                ro_raw_handles.insert(v);
            } else if self.view_not_written(v, 10) {
                ro_typed_handles.insert(v);
            }
        }
        if ro_raw_handles.is_empty() && ro_typed_handles.is_empty() {
            return 0;
        }

        let mut def_bb = vec![usize::MAX; self.insts.len()];
        let mut def_pos = vec![0usize; self.insts.len()];
        let mut lin = vec![0usize; self.insts.len()];
        let mut is_phi = vec![false; self.insts.len()];
        let mut users: Vec<Vec<u32>> = vec![Vec::new(); self.insts.len()];
        let mut term_uses: Vec<Vec<usize>> = vec![Vec::new(); self.insts.len()];
        let mut blk_has_write = vec![false; n_blocks];
        let mut first_write = vec![usize::MAX; n_blocks];
        let mut last_write = vec![0usize; n_blocks];
        let mut blk_first_lin = vec![0usize; n_blocks];

        let mut cursor = 0usize;
        for &b in &tree.order {
            blk_first_lin[b] = cursor;
            let blk = &self.blocks[b];
            for &p in &blk.phis {
                def_bb[p as usize] = b;
                is_phi[p as usize] = true;
                lin[p as usize] = cursor;
                cursor += 1;
                for_each_operand(&self.insts[p as usize].op, |v| {
                    if let V::Inst(u) = v {
                        users[u as usize].push(p);
                    }
                });
            }
            for (pos, &i) in blk.body.iter().enumerate() {
                def_bb[i as usize] = b;
                def_pos[i as usize] = pos;
                lin[i as usize] = cursor;
                cursor += 1;
                if self.has_effect(&effects, i) {
                    blk_has_write[b] = true;
                    if first_write[b] == usize::MAX {
                        first_write[b] = pos;
                    }
                    last_write[b] = pos;
                }
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Inst(u) = v {
                        users[u as usize].push(i);
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(c), ..)) = blk.term {
                term_uses[c as usize].push(b);
            }
        }

        // Cache `(def_b, target_b) -> can_bypass` queries.
        let mut bypass_cache: HashMap<(usize, usize), bool> = HashMap::new();
        let mut moved_from: HashMap<usize, HashSet<u32>> = HashMap::new();
        let mut insert_into: HashMap<usize, Vec<u32>> = HashMap::new();
        let mut claimed_addrs: HashSet<u32> = HashSet::new();
        let mut sunk_count = 0usize;

        for &def_b in &tree.order {
            for &ld in &self.blocks[def_b].body {
                let Op::Call(fid, args) = &self.insts[ld as usize].op else {
                    continue;
                };
                let name = self.funcs[*fid as usize].name.as_str();
                let is_raw = name == "dx.op.rawBufferLoad.f32" || name == "dx.op.rawBufferLoad.i32";
                let is_typed = !is_raw
                    && (name == "dx.op.bufferLoad.f32" || name == "dx.op.bufferLoad.i32");
                if (!is_raw || args.len() < 6) && (!is_typed || args.len() < 4) {
                    continue;
                }
                let handle = args[1];
                let addr = args[2];
                if is_raw && !ro_raw_handles.contains(&handle) {
                    continue;
                }
                if is_typed && !ro_typed_handles.contains(&handle) {
                    continue;
                }
                // Constant places of the first block stay (the compiler reads
                // them ahead of the program), and so do the host's tables.
                if (def_b == 0 && self.int_value(addr).is_some())
                    || self.host_tables.contains(&handle)
                {
                    continue;
                }
                if term_uses[ld as usize].contains(&def_b) || users[ld as usize].is_empty() {
                    continue;
                }

                // Cluster: `ld` -> all `extractvalue(ld, _)` in `def_b` -> optional single-use `bitcast` in `def_b`.
                let mut extracts: Vec<u32> = Vec::new();
                let mut ok_cluster = true;
                for &u in &users[ld as usize] {
                    if def_bb[u as usize] != def_b
                        || is_phi[u as usize]
                        || !matches!(self.insts[u as usize].op, Op::Extract(V::Inst(src), _) if src == ld)
                    {
                        ok_cluster = false;
                        break;
                    }
                    extracts.push(u);
                }
                if !ok_cluster || extracts.is_empty() {
                    continue;
                }
                extracts.sort_by_key(|&u| def_pos[u as usize]);
                extracts.dedup();

                let mut casts: Vec<u32> = Vec::new();
                let mut outputs: Vec<u32> = Vec::new();
                for &ex in &extracts {
                    if term_uses[ex as usize].is_empty() && users[ex as usize].len() == 1 {
                        let u = users[ex as usize][0];
                        if def_bb[u as usize] == def_b
                            && !is_phi[u as usize]
                            && matches!(
                                self.insts[u as usize].op,
                                Op::Cast(Cast::Bitcast, V::Inst(src)) if src == ex
                            )
                        {
                            casts.push(u);
                            outputs.push(u);
                            continue;
                        }
                    }
                    outputs.push(ex);
                }
                casts.sort_by_key(|&u| def_pos[u as usize]);

                // Collect effective use blocks of all outputs (for PHI uses, use the incoming predecessor!).
                let mut eff_blocks: Vec<usize> = Vec::new();
                let mut used_in_def_b = false;
                for &out_i in &outputs {
                    for &tb in &term_uses[out_i as usize] {
                        if tb == def_b {
                            used_in_def_b = true;
                            break;
                        }
                        eff_blocks.push(tb);
                    }
                    if used_in_def_b {
                        break;
                    }
                    for &u in &users[out_i as usize] {
                        let ub = def_bb[u as usize];
                        if ub == usize::MAX {
                            continue;
                        }
                        if is_phi[u as usize] {
                            if let Op::Phi(inc) = &self.insts[u as usize].op {
                                for &(iv, pred_b) in inc {
                                    if iv == V::Inst(out_i) {
                                        if pred_b == def_b {
                                            used_in_def_b = true;
                                            break;
                                        }
                                        eff_blocks.push(pred_b);
                                    }
                                }
                            }
                        } else if ub == def_b {
                            used_in_def_b = true;
                            break;
                        } else {
                            eff_blocks.push(ub);
                        }
                        if used_in_def_b {
                            break;
                        }
                    }
                    if used_in_def_b {
                        break;
                    }
                }
                if used_in_def_b || eff_blocks.is_empty() {
                    continue;
                }

                // Compute lowest common dominator `target_b` of all effective use blocks.
                let mut target_b = eff_blocks[0];
                for &eb in &eff_blocks[1..] {
                    target_b = dom_lca(&idom, target_b, eb);
                    if target_b == usize::MAX || target_b == def_b {
                        break;
                    }
                }
                if target_b == usize::MAX
                    || target_b == def_b
                    || !dom_check(&idom, def_b, target_b)
                {
                    continue;
                }

                // Strictly NEVER sink into a deeper or sibling loop nest.
                if !loops_of[target_b].iter().all(|h| loops_of[def_b].contains(h)) {
                    continue;
                }

                // Alias guard: zero intervening buffer stores / atomics / UAV barriers.
                if has_intervening_buf_write(
                    &tree,
                    &blk_has_write,
                    &first_write,
                    &last_write,
                    def_b,
                    def_pos[ld as usize],
                    target_b,
                    0,
                ) {
                    continue;
                }

                // Optional single-use pure address offset `add(base, c)` / `or(base, c)` in `def_b`.
                let mut sink_addr: Option<(u32, V)> = None;
                if let V::Inst(ai) = addr
                    && def_bb[ai as usize] == def_b
                    && !is_phi[ai as usize]
                    && !claimed_addrs.contains(&ai)
                    && term_uses[ai as usize].is_empty()
                    && users[ai as usize] == [ld]
                    && let Op::Bin(Bin::Add | Bin::Or, x, y) = self.insts[ai as usize].op
                {
                    if self.int_value(y).is_some() {
                        sink_addr = Some((ai, x));
                    } else if self.int_value(x).is_some() {
                        sink_addr = Some((ai, y));
                    }
                }

                // Profitability guard: sink if genuinely conditional (`!post_dom`), OR multi-lane
                // (`extracts.len() >= 2`), OR distant shared-base address (`span >= 64`).
                let is_conditional = *bypass_cache
                    .entry((def_b, target_b))
                    .or_insert_with(|| can_bypass_target(self, def_b, target_b));
                let span = blk_first_lin[target_b].saturating_sub(lin[ld as usize]);
                let shared_base_win = sink_addr.is_some_and(|(_, base_v)| {
                    span >= SINK_MIN_SPAN_INSTS
                        && matches!(base_v, V::Inst(bi) if users[bi as usize].len() >= 2)
                });
                if !is_conditional && extracts.len() < 2 && !shared_base_win {
                    continue;
                }

                // Record cluster move (preserving exact dependency order: addr -> ld -> extracts -> casts).
                let rm = moved_from.entry(def_b).or_default();
                let ins = insert_into.entry(target_b).or_default();
                if let Some((ai, _)) = sink_addr {
                    claimed_addrs.insert(ai);
                    rm.insert(ai);
                    ins.push(ai);
                }
                rm.insert(ld);
                ins.push(ld);
                for &ex in &extracts {
                    rm.insert(ex);
                    ins.push(ex);
                }
                for &bc in &casts {
                    rm.insert(bc);
                    ins.push(bc);
                }
                sunk_count += 1;
            }
        }

        if sunk_count == 0 {
            return 0;
        }

        for (def_b, rm) in moved_from {
            self.blocks[def_b].body.retain(|i| !rm.contains(i));
        }
        for (target_b, mut ins) in insert_into {
            ins.extend(std::mem::take(&mut self.blocks[target_b].body));
            self.blocks[target_b].body = ins;
        }
        sunk_count
    }
}

#[cfg(test)]
mod tests {
    use super::super::check;
    use super::*;
    use crate::emit::bitcode::Attr;

    pub(super) struct RawHelper {
        pub(super) i32t: Ty,
        handle_ty: Ty,
        pub(super) raw_fn: V,
        pub(super) store_fn: V,
        pub(super) sink_fn: V,
        pub(super) handle: V,
    }

    pub(super) fn setup_ro_raw_module(m: &mut Module) -> RawHelper {
        setup_view(m, 11)
    }

    /// A program with one view, of the properties word `flags`.
    fn setup_view(m: &mut Module, flags: u32) -> RawHelper {
        let i8t = m.int(8);
        let i32t = m.int(32);
        let f32t = m.float();
        let void = m.void();
        let i8p = m.ptr(i8t);
        let handle_ty = m.named_struct("dx.types.Handle", vec![i8p]);
        let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
        let res_ret = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
        let ann_ty = m.func_ty(handle_ty, vec![i32t, handle_ty, props_ty]);
        let _ = m.ptr(ann_ty);
        let ann_fn = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
        let raw_ty = m.func_ty(res_ret, vec![i32t, handle_ty, i32t, i32t, i8t, i32t]);
        let _ = m.ptr(raw_ty);
        let raw_fn = m.function("dx.op.rawBufferLoad.f32", raw_ty, Some(Attr::ReadOnly), false);
        let store_ty = m.func_ty(void, vec![i32t, handle_ty, i32t, i32t, f32t, f32t, f32t, f32t, i8t, i32t]);
        let _ = m.ptr(store_ty);
        let store_fn = m.function("dx.op.rawBufferStore.f32", store_ty, None, false);
        let sink_ty = m.func_ty(void, vec![i32t, i32t, i32t, i32t]);
        let _ = m.ptr(sink_ty);
        let sink_fn = m.function("dx.op.sink4", sink_ty, None, false);

        let b0 = m.new_block();
        let raw_h = m.undef(handle_ty);
        let p0 = m.i32(flags); // a raw buffer view that is not a UAV
        let p1 = m.i32(0);
        let props = m.aggregate(props_ty, &[p0, p1]);
        let c216 = m.i32(216);
        let handle = m.call(b0, ann_fn, vec![c216, raw_h, props]);
        RawHelper { i32t, handle_ty, raw_fn, store_fn, sink_fn, handle }
    }

    fn emit_hoisted_row(
        m: &mut Module,
        bb: usize,
        h: &RawHelper,
        base: V,
        row_off: u32,
        row_is_or: bool,
    ) -> [V; 4] {
        let op139 = m.i32(139);
        let undef = m.undef(h.i32t);
        let mask1 = m.i8(1);
        let align4 = m.i32(4);
        let ro_c = m.i32(row_off);
        let row_addr = m.bin(bb, if row_is_or { Bin::Or } else { Bin::Add }, base, ro_c);
        let mut out = [V::Const(0); 4];
        for (j, slot) in out.iter_mut().enumerate() {
            let addr = if j == 0 {
                row_addr
            } else {
                let d = m.i32((j * 4) as u32);
                m.bin(bb, Bin::Add, row_addr, d)
            };
            let ld = m.call(bb, h.raw_fn, vec![op139, h.handle, addr, undef, mask1, align4]);
            let ex = m.extract(bb, ld, 0);
            *slot = m.cast(bb, Cast::Bitcast, ex, h.i32t);
        }
        out
    }

    fn count_raw_loads(m: &Module) -> usize {
        let mut n = 0;
        for blk in &m.blocks {
            for &i in &blk.body {
                if let Op::Call(f, _) = &m.insts[i as usize].op
                    && m.funcs[*f as usize].name.starts_with("dx.op.rawBufferLoad")
                {
                    n += 1;
                }
            }
        }
        n
    }

    #[test]
    fn a_loop_reads_the_row_it_picks_lanes_in_any_order() {
        let mut m = Module::default();
        let h = setup_ro_raw_module(&mut m);
        let b0 = 0usize;
        let b_loop = m.new_block();
        let b_exit = m.new_block();

        let rec = m.i32(3);
        let sh9 = m.i32(9);
        let base = m.bin(b0, Bin::Shl, rec, sh9);
        let seed = emit_hoisted_row(&mut m, b0, &h, base, 160, false);
        // Hoist 7 rows (k = 1..=7) at `base | (160 + 32*k)`.
        let mut rows = Vec::new();
        for k in 1u32..=7 {
            rows.push(emit_hoisted_row(&mut m, b0, &h, base, 160 + 32 * k, true));
        }
        m.terminate(b0, Term::Br(b_loop));

        let phi_i = m.phi(b_loop, h.i32t);
        let one = m.i32(1);
        // Lanes out of order: `+0, +12, +8, +4`.
        let perm = [0usize, 3, 2, 1];
        let mut cur = [seed[perm[0]], seed[perm[1]], seed[perm[2]], seed[perm[3]]];
        for (idx_r, row) in rows.iter().enumerate() {
            let kc = m.i32((idx_r + 1) as u32);
            let cmp = m.cmp(b_loop, pred::EQ, phi_i, kc);
            let mut next = cur;
            for j in 0..4 {
                next[j] = m.select(b_loop, cmp, row[perm[j]], cur[j]);
            }
            cur = next;
        }
        let _ = m.call(b_exit, h.sink_fn, vec![cur[0], cur[1], cur[2], cur[3]]);
        let next_i = m.bin(b_loop, Bin::Add, phi_i, one);
        let lim = m.i32(8);
        let done = m.cmp(b_loop, pred::IUGE, next_i, lim);
        m.set_phi(phi_i, vec![(one, b0), (next_i, b_loop)]);
        m.terminate(b_loop, Term::CondBr(done, b_exit, b_loop));
        m.terminate(b_exit, Term::Ret);
        let before = runs(&m);

        assert_eq!(count_raw_loads(&m), 32); // 4 seed + 28 hoisted
        let (mux, _) = m.lazy_mat_sink(1);
        assert_eq!(mux, 1);
        assert_eq!(count_raw_loads(&m), 8); // 4 of the first row + 4 in the loop
        check::ssa(&m).expect("in SSA form");
        assert_eq!(runs(&m), before);
    }

    #[test]
    fn two_loops_over_one_table_each_read_their_row() {
        let mut m = Module::default();
        let h = setup_ro_raw_module(&mut m);
        let b0 = 0usize;
        let b_arm_a = m.new_block();
        let b_arm_b = m.new_block();
        let (exit_a, exit_b) = (m.new_block(), m.new_block());

        let rec = m.i32(5);
        let sh9 = m.i32(9);
        let base = m.bin(b0, Bin::Shl, rec, sh9);
        let row1 = emit_hoisted_row(&mut m, b0, &h, base, 192, true);
        let mut rows = Vec::new();
        for k in 2u32..=7 {
            rows.push(emit_hoisted_row(&mut m, b0, &h, base, 160 + 32 * k, true));
        }
        let z = m.i32(0);
        let cond = m.cmp(b0, pred::NE, rec, z);
        m.terminate(b0, Term::CondBr(cond, b_arm_a, b_arm_b));

        // Build TWO distinct arms sharing the EXACT same 24 hoisted table words (`k = 2..=7`).
        let one = m.i32(1);
        let lim = m.i32(8);
        for (arm, b_exit) in [(b_arm_a, exit_a), (b_arm_b, exit_b)] {
            let phi_i = m.phi(arm, h.i32t);
            let mut cur = row1;
            for (idx_r, row) in rows.iter().enumerate() {
                let kc = m.i32((idx_r + 2) as u32);
                let cmp = m.cmp(arm, pred::EQ, phi_i, kc);
                let mut next = cur;
                for j in 0..4 {
                    next[j] = m.select(arm, cmp, row[j], cur[j]);
                }
                cur = next;
            }
            let _ = m.call(b_exit, h.sink_fn, vec![cur[0], cur[1], cur[2], cur[3]]);
            let next_i = m.bin(arm, Bin::Add, phi_i, one);
            let done = m.cmp(arm, pred::IUGE, next_i, lim);
            m.set_phi(phi_i, vec![(one, b0), (next_i, arm)]);
            m.terminate(arm, Term::CondBr(done, b_exit, arm));
            m.terminate(b_exit, Term::Ret);
        }
        let before = runs(&m);

        assert_eq!(count_raw_loads(&m), 28); // 4 row1 + 24 hoisted shared by both arms
        let mux = m.sink_table_mux_loops();
        assert_eq!(mux, 2);
        assert_eq!(count_raw_loads(&m), 12); // 4 row1 + 4 in arm A + 4 in arm B (all 24 hoisted gone!)
        check::ssa(&m).expect("in SSA form");
        assert_eq!(runs(&m), before);
    }

    #[test]
    fn a_loop_that_stores_keeps_the_table() {
        let mut m = Module::default();
        let h = setup_ro_raw_module(&mut m);
        let b0 = 0usize;
        let b_loop = m.new_block();
        let b_exit = m.new_block();

        let rec = m.i32(3);
        let sh9 = m.i32(9);
        let base = m.bin(b0, Bin::Shl, rec, sh9);
        let seed = emit_hoisted_row(&mut m, b0, &h, base, 160, false);
        let mut rows = Vec::new();
        for k in 1u32..=4 {
            rows.push(emit_hoisted_row(&mut m, b0, &h, base, 160 + 32 * k, true));
        }
        m.terminate(b0, Term::Br(b_loop));

        let phi_i = m.phi(b_loop, h.i32t);
        let one = m.i32(1);
        let mut cur = seed;
        for (idx_r, row) in rows.iter().enumerate() {
            let kc = m.i32((idx_r + 1) as u32);
            let cmp = m.cmp(b_loop, pred::EQ, phi_i, kc);
            let mut next = cur;
            for j in 0..4 {
                next[j] = m.select(b_loop, cmp, row[j], cur[j]);
            }
            cur = next;
        }
        // A store inside the loop keeps the reads in front of it.
        let op140 = m.i32(140);
        let uav = m.undef(h.handle_ty);
        let z = m.i32(0);
        let undef = m.undef(h.i32t);
        let zf = m.f32(0);
        let m1 = m.i8(1);
        let a4 = m.i32(4);
        let _ = m.call(b_loop, h.store_fn, vec![op140, uav, z, undef, zf, zf, zf, zf, m1, a4]);
        let _ = m.call(b_exit, h.sink_fn, vec![cur[0], cur[1], cur[2], cur[3]]);
        let next_i = m.bin(b_loop, Bin::Add, phi_i, one);
        let lim = m.i32(5);
        let done = m.cmp(b_loop, pred::IUGE, next_i, lim);
        m.set_phi(phi_i, vec![(one, b0), (next_i, b_loop)]);
        m.terminate(b_loop, Term::CondBr(done, b_exit, b_loop));
        m.terminate(b_exit, Term::Ret);

        assert_eq!(m.sink_table_mux_loops(), 0);
        assert_eq!(count_raw_loads(&m), 20);
    }

    #[test]
    fn a_read_moves_into_the_branch_that_uses_it() {
        let mut m = Module::default();
        let h = setup_ro_raw_module(&mut m);
        let b0 = 0usize;
        let b_then = m.new_block();
        let b_else = m.new_block();
        let b_join = m.new_block();

        let dyn_idx = m.i32(7);
        let sh4 = m.i32(4);
        let base = m.bin(b0, Bin::Shl, dyn_idx, sh4);
        let c16 = m.i32(16);
        let addr_dyn = m.bin(b0, Bin::Add, base, c16);
        let op139 = m.i32(139);
        let undef = m.undef(h.i32t);
        let m1 = m.i8(1);
        let a4 = m.i32(4);
        // A read at a place known at run time: moves into `b_then`.
        let ld_dyn = m.call(b0, h.raw_fn, vec![op139, h.handle, addr_dyn, undef, m1, a4]);
        let ex_dyn = m.extract(b0, ld_dyn, 0);
        let bc_dyn = m.cast(b0, Cast::Bitcast, ex_dyn, h.i32t);
        // A constant place of the first block: stays.
        let c64 = m.i32(64);
        let ld_const = m.call(b0, h.raw_fn, vec![op139, h.handle, c64, undef, m1, a4]);
        let ex_const = m.extract(b0, ld_const, 0);
        let bc_const = m.cast(b0, Cast::Bitcast, ex_const, h.i32t);

        let z = m.i32(0);
        let cond = m.cmp(b0, pred::NE, base, z);
        m.terminate(b0, Term::CondBr(cond, b_then, b_else));

        let _ = m.call(b_then, h.sink_fn, vec![bc_dyn, bc_const, z, z]);
        m.terminate(b_then, Term::Br(b_join));
        m.terminate(b_else, Term::Br(b_join));
        m.terminate(b_join, Term::Ret);

        let V::Inst(ld_dyn_i) = ld_dyn else { unreachable!() };
        let V::Inst(ld_const_i) = ld_const else { unreachable!() };
        let before = runs(&m);
        let sunk = m.sink_loads(0);
        assert_eq!(sunk, 1);
        assert_eq!(runs(&m), before);
        assert!(!m.blocks[b0].body.contains(&ld_dyn_i));
        assert!(m.blocks[b_then].body.contains(&ld_dyn_i));
        assert!(m.blocks[b0].body.contains(&ld_const_i));
        check::ssa(&m).expect("conditional RO load sinking must preserve valid SSA");
    }

    #[test]
    fn a_read_never_moves_into_a_loop() {
        let mut m = Module::default();
        let h = setup_ro_raw_module(&mut m);
        let b0 = 0usize;
        let b_loop = m.new_block();
        let b_exit = m.new_block();

        let dyn_idx = m.i32(7);
        let sh4 = m.i32(4);
        let base = m.bin(b0, Bin::Shl, dyn_idx, sh4);
        let op139 = m.i32(139);
        let undef = m.undef(h.i32t);
        let m1 = m.i8(1);
        let a4 = m.i32(4);
        let ld = m.call(b0, h.raw_fn, vec![op139, h.handle, base, undef, m1, a4]);
        let ex = m.extract(b0, ld, 0);
        let bc = m.cast(b0, Cast::Bitcast, ex, h.i32t);
        m.terminate(b0, Term::Br(b_loop));

        let phi_i = m.phi(b_loop, h.i32t);
        let one = m.i32(1);
        let z = m.i32(0);
        let _ = m.call(b_loop, h.sink_fn, vec![bc, phi_i, z, z]);
        let ni = m.bin(b_loop, Bin::Add, phi_i, one);
        let lim = m.i32(4);
        let done = m.cmp(b_loop, pred::IUGE, ni, lim);
        m.set_phi(phi_i, vec![(z, b0), (ni, b_loop)]);
        m.terminate(b_loop, Term::CondBr(done, b_exit, b_loop));
        m.terminate(b_exit, Term::Ret);

        assert_eq!(m.sink_loads(0), 0);
        }

    fn runs(m: &Module) -> Vec<Vec<(String, Vec<u64>)>> {
        check::SEEDS.iter().map(|&s| check::run(m, s).0).collect()
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Between {
        Nothing,
        Store,
        Barrier,
    }

    /// A read in the first block, used in one arm of a branch.
    fn branched(flags: u32, between: Between) -> Module {
        let mut m = Module::default();
        let h = setup_view(&mut m, flags);
        let void = m.void();
        let i32t = m.int(32);
        let ty = m.func_ty(void, vec![i32t, i32t]);
        m.ptr(ty);
        let barrier = m.function("dx.op.barrier", ty, None, false);
        let (b0, then, out) = (0, m.new_block(), m.new_block());
        let (seven, four) = (m.i32(7), m.i32(4));
        let place = m.bin(b0, Bin::Shl, seven, four);
        let (op, undef, mask, align) = (m.i32(139), m.undef(h.i32t), m.i8(3), m.i32(4));
        let ld = m.call(b0, h.raw_fn, vec![op, h.handle, place, undef, mask, align]);
        let (x, y) = (m.extract(b0, ld, 0), m.extract(b0, ld, 1));
        match between {
            Between::Store => {
                let (op, z, zf, one) = (m.i32(140), m.i32(0), m.f32(0), m.i8(1));
                let uav = m.undef(h.handle_ty);
                m.call(b0, h.store_fn, vec![op, uav, z, undef, zf, zf, zf, zf, one, align]);
            }
            Between::Barrier => drop(m.call(b0, barrier, vec![four, four])),
            Between::Nothing => {}
        }
        let zero = m.i32(0);
        let c = m.cmp(b0, pred::NE, place, zero);
        m.terminate(b0, Term::CondBr(c, then, out));
        m.call(then, h.sink_fn, vec![x, y, x, y]);
        m.terminate(then, Term::Br(out));
        m.terminate(out, Term::Ret);
        m
    }

    #[test]
    fn a_store_or_barrier_on_the_way_keeps_the_read_where_it_is() {
        assert_eq!(branched(11, Between::Nothing).sink_loads(0), 1);
        assert_eq!(branched(11, Between::Store).sink_loads(0), 0);
        assert_eq!(branched(11, Between::Barrier).sink_loads(0), 0);
    }

    #[test]
    fn a_view_that_can_be_written_or_the_hosts_table_stays() {
        assert_eq!(branched(11 | 0x1000, Between::Nothing).sink_loads(0), 0);
        let mut m = branched(11, Between::Nothing);
        let handle = m.blocks[0].body.iter().find_map(|&i| match &m.insts[i as usize].op {
            Op::Call(_, args) if args.len() == 3 => Some(V::Inst(i)),
            _ => None,
        });
        m.host_tables.push(handle.expect("the view's handle"));
        assert_eq!(m.sink_loads(0), 0);
    }

    #[test]
    fn a_short_program_is_left_alone() {
        assert_eq!(branched(11, Between::Nothing).lazy_mat_sink(1), (0, 0));
    }
}
