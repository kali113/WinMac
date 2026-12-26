//! Level 2 of `WINMAC_LAZY_MAT_SINK`: the picks of one row that
//! [`Module::sink_table_mux_loops`] leaves.
//!
//! Each chain `index == k ? row k : (index == k - 1 ? ... : other)` is
//! followed by itself, whatever else reads its comparisons; chains over one
//! index whose rows lie alike in one buffer then become one read of the
//! picked row. In a loop or not: the program reads fewer rows either way.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::super::super::{Bin, Cast, Const, Module, Op, Term, Ty, V, for_each_operand, pred};
use super::super::DEAD;
use super::{MuxLane, MuxPlan, compute_natural_loops, dom_check, has_intervening_buf_write, parents};

/// Rounds over the blocks: each takes one pick from a block.
const ROUNDS: usize = 12;
/// Dwords one pick reads at most.
const WIDEST: usize = 32;

/// Where a dword of a table is: `base op row + lane`, `op` an `or` or an `add`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Place {
    func: u32,
    handle: V,
    base: V,
    or: bool,
    row: u32,
    lane: u32,
    cast: Option<Ty>,
}

/// One value of one row, and the instructions it is made of.
#[derive(Clone, Copy)]
struct Cell {
    place: Place,
    value: u32,
    extract: u32,
    load: u32,
}

/// One chain, its keys from the lowest up.
struct Chain {
    index: V,
    first: u32,
    cells: Vec<Cell>,
    selects: Vec<u32>,
    last: u32,
    other: V,
    stride: u32,
}

/// Where everything is.
struct Map {
    block: Vec<usize>,
    pos: Vec<usize>,
    phi: Vec<bool>,
    users: Vec<Vec<u32>>,
    branch: Vec<bool>,
}

impl Module {
    /// Reads only the picked row, wherever a pick is. Returns how many.
    pub(crate) fn sink_rows(&mut self) -> usize {
        let mut done = 0;
        for _ in 0..ROUNDS {
            let tree = self.dominator_tree();
            let idom = parents(&tree);
            let (loops_of, _) = compute_natural_loops(self, &tree, &idom);
            let effects = self.effects();
            let n = self.insts.len();
            let mut map = Map {
                block: vec![usize::MAX; n],
                pos: vec![0; n],
                phi: vec![false; n],
                users: vec![Vec::new(); n],
                branch: vec![false; n],
            };
            let blocks = self.blocks.len();
            let (mut writes, mut first, mut last) = (vec![false; blocks], vec![usize::MAX; blocks], vec![0; blocks]);
            for &b in &tree.order {
                let blk = &self.blocks[b];
                for (k, &i) in blk.phis.iter().chain(&blk.body).enumerate() {
                    map.block[i as usize] = b;
                    map.phi[i as usize] = k < blk.phis.len();
                    let pos = k.saturating_sub(blk.phis.len());
                    map.pos[i as usize] = pos;
                    if !map.phi[i as usize] && self.has_effect(&effects, i) {
                        writes[b] = true;
                        first[b] = first[b].min(pos);
                        last[b] = pos;
                    }
                    for_each_operand(&self.insts[i as usize].op, |v| {
                        if let V::Inst(u) = v {
                            map.users[u as usize].push(i);
                        }
                    });
                }
                if let Some(Term::CondBr(V::Inst(c), ..)) = blk.term {
                    map.branch[c as usize] = true;
                }
            }

            let mut plans: Vec<MuxPlan> = Vec::new();
            for &b in &tree.order {
                // Read in another block, in no loop this one is not in, with
                // nothing written between there and position `at` here.
                let clear = |c: &Cell, at: usize| {
                    let from = map.block[c.load as usize];
                    from != b
                        && dom_check(&idom, from, b)
                        && loops_of[from].iter().all(|h| loops_of[b].contains(h))
                        && !has_intervening_buf_write(&tree, &writes, &first, &last, from, map.pos[c.load as usize], b, at)
                };
                let above = |v: V| match v {
                    V::Inst(i) => map.block[i as usize] != b && dom_check(&idom, map.block[i as usize], b),
                    _ => true,
                };
                let chains: Vec<Chain> = (self.blocks[b].body.iter())
                    .filter_map(|&i| self.chain(i, b, &map))
                    .filter(|c| above(c.cells[0].place.handle) && above(c.cells[0].place.base))
                    .collect();
                plans.extend(self.one_pick(b, chains, &map, &clear));
            }
            self.keep_whole_tables(&mut plans, &map);
            if plans.is_empty() {
                break;
            }
            // Of the plans that read one table's rows in more than one block
            // all go in together; each is in a block of its own.
            let mut now: HashMap<u32, V> = HashMap::new();
            for mut plan in plans {
                let at = |v: V| {
                    let mut v = v;
                    while let V::Inst(i) = v
                        && let Some(&to) = now.get(&i)
                    {
                        v = to;
                    }
                    v
                };
                (plan.idx_v, plan.handle, plan.base) = (at(plan.idx_v), at(plan.handle), at(plan.base));
                for lane in &mut plan.lanes {
                    lane.seed = at(lane.seed);
                }
                now.extend(self.apply_mux_plan(plan, &map.block, &map.pos, &map.phi));
                done += 1;
            }
            self.optimise(DEAD);
        }
        done
    }

    /// Drops the plans that leave a row's read alive for something else.
    fn keep_whole_tables(&self, plans: &mut Vec<MuxPlan>, map: &Map) {
        loop {
            let gone: HashSet<u32> = plans.iter().flat_map(|p| p.drop_set.iter().copied()).collect();
            let before = plans.len();
            let dead = |i: u32, by: Option<u32>| {
                !map.branch[i as usize] && map.users[i as usize].iter().all(|u| gone.contains(u) || Some(*u) == by)
            };
            plans.retain(|p| {
                p.table_vals.iter().all(|&(value, extract, load)| {
                    dead(value, None) && (extract == value || dead(extract, Some(value))) && dead(load, Some(extract))
                })
            });
            if plans.len() == before {
                return;
            }
        }
    }

    /// `v` is `index == k`: both.
    fn is_row(&self, v: V) -> Option<(V, u32)> {
        let V::Inst(i) = v else { return None };
        let Op::Cmp(pred::EQ, a, b) = self.insts[i as usize].op else { return None };
        let (index, k) = match (self.int_value(a), self.int_value(b)) {
            (None, Some(k)) => (a, k),
            (Some(k), None) => (b, k),
            _ => return None,
        };
        let word = matches!(self.types[self.type_of(index).0 as usize], super::TypeDef::Int(32));
        (word && (0..=64).contains(&k)).then_some((index, k as u32))
    }

    /// The chain whose last choice is `i`, in block `b`.
    fn chain(&self, i: u32, b: usize, map: &Map) -> Option<Chain> {
        let step = |i: u32| -> Option<(V, u32, Cell, V)> {
            if map.block[i as usize] != b || map.phi[i as usize] {
                return None;
            }
            let Op::Select(c, t, f) = self.insts[i as usize].op else { return None };
            let (index, k) = self.is_row(c)?;
            Some((index, k, self.cell(t)?, f))
        };
        let (index, k, cell, mut other) = step(i)?;
        // Not the last: the next one takes it.
        if !map.branch[i as usize]
            && let [u] = map.users[i as usize][..]
            && let Some((next, _, _, V::Inst(f))) = step(u)
            && f == i
            && next == index
        {
            return None;
        }
        let mut rows = BTreeMap::from([(k, cell)]);
        let mut selects = vec![i];
        while let V::Inst(p) = other
            && !map.branch[p as usize]
            && map.users[p as usize].len() == 1
            && let Some((same, k, cell, f)) = step(p)
            && same == index
            && !rows.contains_key(&k)
        {
            rows.insert(k, cell);
            selects.push(p);
            other = f;
        }
        let first = *rows.keys().next()?;
        let cells: Vec<Cell> = rows.values().copied().collect();
        // Every row from the first on, evenly apart.
        if cells.len() < 3 || !rows.keys().copied().eq(first..first + cells.len() as u32) {
            return None;
        }
        let stride = cells[1].place.row.checked_sub(cells[0].place.row)?;
        let even = cells.iter().zip(0u32..).all(|(c, k)| {
            let row = k.checked_mul(stride).and_then(|o| o.checked_add(cells[0].place.row));
            Some(c.place.row) == row && Place { row: 0, ..c.place } == Place { row: 0, ..cells[0].place }
        });
        (even && (1..=4096).contains(&stride)).then_some(Chain { index, first, cells, selects, last: i, other, stride })
    }

    /// A dword read from a buffer that is not a UAV, at a place some way on
    /// from a base.
    fn cell(&self, v: V) -> Option<Cell> {
        let V::Inst(value) = v else { return None };
        let (extract, cast) = match self.insts[value as usize].op {
            Op::Cast(Cast::Bitcast, V::Inst(x)) => (x, Some(self.insts[value as usize].ty)),
            _ => (value, None),
        };
        let Op::Extract(V::Inst(load), 0) = self.insts[extract as usize].op else { return None };
        let Op::Call(func, args) = &self.insts[load as usize].op else { return None };
        let name = self.funcs[*func as usize].name.as_str();
        let &[_, handle, at, none, mask, align] = &args[..] else { return None };
        let undef = matches!(none, V::Const(c) if matches!(self.consts[c as usize].1, Const::Undef));
        if !matches!(name, "dx.op.rawBufferLoad.f32" | "dx.op.rawBufferLoad.i32")
            || !undef
            || (self.int_value(mask), self.int_value(align)) != (Some(1), Some(4))
            || self.host_tables.contains(&handle)
            || !self.view_not_written(handle, 11)
        {
            return None;
        }
        // Additions of constants on the outside; one `or` of one under them.
        let with_constant = |v: V, op: Bin| {
            let V::Inst(i) = v else { return None };
            match self.insts[i as usize].op {
                Op::Bin(o, x, k) | Op::Bin(o, k, x) if o == op && self.int_value(k).is_some() && self.int_value(x).is_none() => {
                    Some((x, self.int_value(k)? as u32))
                }
                _ => None,
            }
        };
        let (mut base, mut on) = (at, 0u32);
        for _ in 0..8 {
            let Some((x, k)) = with_constant(base, Bin::Add) else { break };
            (base, on) = (x, on.wrapping_add(k));
        }
        let place = Place { func: *func, handle, base, or: false, row: on, lane: 0, cast };
        let place = match with_constant(base, Bin::Or) {
            Some((x, row)) => Place { base: x, or: true, row, lane: on, ..place },
            None => place,
        };
        Some(Cell { place, value, extract, load })
    }

    /// One read for the chains of block `b` that pick alike: the widest.
    fn one_pick(&self, b: usize, chains: Vec<Chain>, map: &Map, clear: &dyn Fn(&Cell, usize) -> bool) -> Option<MuxPlan> {
        let mut alike: Vec<Vec<Chain>> = Vec::new();
        for c in chains {
            let of = |c: &Chain| {
                let p = c.cells[0].place;
                // Rows with an `or` start at one place; the others' starts
                // may differ by the dword they read.
                (c.index, c.first, c.cells.len(), c.stride, p.handle, p.base, p.or, if p.or { p.row } else { 0 })
            };
            match alike.iter_mut().find(|g| of(&g[0]) == of(&c)) {
                Some(g) if g.len() < WIDEST => g.push(c),
                _ => alike.push(vec![c]),
            }
        }
        // The row is read where the block is cut.
        alike.retain(|g| self.cut(b, g, map).is_some_and(|at| g.iter().flat_map(|c| &c.cells).all(|c| clear(c, at))));
        let g = alike.into_iter().rev().max_by_key(Vec::len)?;
        let (one, p) = (&g[0], g[0].cells[0].place);
        let row = if p.or { p.row } else { g.iter().map(|c| c.cells[0].place.row).min()? };
        Some(MuxPlan {
            block: b,
            idx_v: one.index,
            k_start: one.first,
            k_count: one.cells.len() as u32,
            handle: p.handle,
            base: p.base,
            row_off0: row,
            stride: one.stride,
            row_is_or: p.or,
            lanes: g
                .iter()
                .map(|c| {
                    let q = c.cells[0].place;
                    MuxLane {
                        seed: c.other,
                        final_inst: c.last,
                        func_id: q.func,
                        lane_delta: if q.or { q.lane } else { q.row - row },
                        cast_ty: q.cast,
                    }
                })
                .collect(),
            drop_set: g.iter().flat_map(|c| c.selects.iter().copied()).collect(),
            table_vals: g.iter().flat_map(|c| c.cells.iter().map(|c| (c.value, c.extract, c.load))).collect(),
        })
    }

    /// Where block `b` is cut for the picks `g`: behind what they start from,
    /// which has to be made without them.
    fn cut(&self, b: usize, g: &[Chain], map: &Map) -> Option<usize> {
        let gone: HashSet<u32> = g.iter().flat_map(|c| c.selects.iter().copied()).collect();
        let start = std::iter::once(g[0].index).chain(g.iter().map(|c| c.other));
        let mut end = 0;
        for v in start {
            let V::Inst(i) = v else { continue };
            if gone.contains(&i) {
                return None;
            }
            if map.block[i as usize] == b && !map.phi[i as usize] {
                end = end.max(map.pos[i as usize] + 1);
            }
        }
        let clean = self.blocks[b].body[..end].iter().all(|i| {
            let mut clean = !gone.contains(i);
            for_each_operand(&self.insts[*i as usize].op, |v| {
                clean &= !matches!(v, V::Inst(u) if gone.contains(&u));
            });
            clean
        });
        clean.then_some(end)
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::check;
    use super::super::tests::{RawHelper, setup_ro_raw_module};
    use super::*;

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Form {
        /// Rows from the base on, two dwords each; an index of any size.
        Plain,
        /// The rows with an `or`.
        Or,
        /// A store before the pick, in its block: the row is read before it.
        StoreBefore,
        /// A store before the index is known.
        StoreThenIndex,
        /// A store behind it.
        StoreAfter,
        /// A row read by something else too.
        Shared,
        /// Rows not evenly apart.
        Uneven,
    }

    fn picks(form: Form) -> Module {
        let mut m = Module::default();
        let h: RawHelper = setup_ro_raw_module(&mut m);
        let (b0, i32t, f32t) = (0, h.i32t, m.float());
        let two = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(two);
        let input = m.function("dx.op.loadInput.i32", two, Some(crate::emit::bitcode::Attr::ReadNone), false);
        let zero = m.i32(0);
        let one = m.i32(1);
        let base = m.call(b0, input, vec![zero, zero]);
        let index = m.call(b0, input, vec![zero, one]);
        let seven = m.i32(7);
        let index = m.bin(b0, Bin::And, index, seven);
        let mut table = Vec::new();
        for k in 0..5u32 {
            for lane in 0..2u32 {
                let row = 16 * k + if form == Form::Uneven && k == 3 { 4 } else { 0 };
                let (op, at) = if form == Form::Or { (Bin::Or, row + 64) } else { (Bin::Add, row) };
                let mut place = base;
                for (op, k) in [(op, at), (Bin::Add, 4 * lane)] {
                    if k != 0 {
                        let k = m.i32(k);
                        place = m.bin(b0, op, place, k);
                    }
                }
                let (code, none, mask, align) = (m.i32(139), m.undef(i32t), m.i8(1), m.i32(4));
                let r = m.call(b0, h.raw_fn, vec![code, h.handle, place, none, mask, align]);
                table.push(m.extract(b0, r, 0));
            }
        }
        let [then, end] = [0; 2].map(|_| m.new_block());
        let odd = m.bin(b0, Bin::And, base, one);
        let odd = m.cmp(b0, pred::NE, odd, zero);
        m.terminate(b0, Term::CondBr(odd, then, end));
        let write = |m: &mut Module, b: usize| {
            let (code, none, mask, x) = (m.i32(140), m.undef(i32t), m.i8(1), m.f32(0x3F80_0000));
            m.call(b, h.store_fn, vec![code, h.handle, zero, none, x, x, x, x, mask, one]);
        };
        if matches!(form, Form::StoreBefore | Form::StoreThenIndex) {
            write(&mut m, then);
        }
        let index = if form == Form::StoreThenIndex { m.bin(then, Bin::Xor, index, one) } else { index };
        let start = m.f32(0x4000_0000);
        let mut got = [start; 2];
        for k in 0..5u32 {
            let n = m.i32(k);
            let is = m.cmp(then, pred::EQ, index, n);
            for lane in 0..2 {
                got[lane] = m.select(then, is, table[2 * k as usize + lane], got[lane]);
            }
        }
        // The comparisons may have other readers.
        let four = m.i32(4);
        let is = m.cmp(then, pred::EQ, index, four);
        let is = m.cast(then, Cast::ZExt, is, i32t);
        if form == Form::StoreAfter {
            write(&mut m, then);
        }
        let put = |m: &mut Module, x: V| {
            let x = m.cast(then, Cast::Bitcast, x, i32t);
            m.call(then, h.sink_fn, vec![x, is, is, is]);
        };
        put(&mut m, got[0]);
        put(&mut m, got[1]);
        if form == Form::Shared {
            put(&mut m, table[4]);
        }
        let _ = f32t;
        m.terminate(then, Term::Br(end));
        m.terminate(end, Term::Ret);
        check::ssa(&m).unwrap();
        m
    }

    fn reads(m: &Module) -> usize {
        let name = |i: u32| matches!(&m.insts[i as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name.starts_with("dx.op.rawBufferLoad"));
        m.blocks.iter().flat_map(|b| &b.body).filter(|&&i| name(i)).count()
    }

    #[test]
    fn a_pick_outside_a_loop_reads_one_row() {
        for (form, taken) in [
            (Form::Plain, true),
            (Form::Or, true),
            (Form::StoreAfter, true),
            (Form::StoreBefore, true),
            (Form::StoreThenIndex, false),
            (Form::Shared, false),
            (Form::Uneven, false),
        ] {
            let mut m = picks(form);
            let run = |m: &Module| -> Vec<_> { (0..32).map(|s| check::run(m, s)).collect() };
            let before = run(&m);
            assert_eq!(m.sink_table_mux_loops(), 0, "{form:?}");
            assert_eq!(m.sink_rows(), usize::from(taken), "{form:?}");
            check::ssa(&m).unwrap();
            assert_eq!(reads(&m), if taken { 2 } else { 10 }, "{form:?}");
            assert!(run(&m) == before, "{form:?}");
            m.write();
        }
    }
}
