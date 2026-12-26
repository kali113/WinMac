//! Mac (`WINMAC_REMAT_RO=1`, `emit::Options::remat_ro`): a read of a
//! read-only raw buffer (or of a constant buffer) at a constant place, held
//! in registers until a much later block, is made again right before that
//! block's first use of it.
//!
//! Exact: the copy is the same call with the same arguments, of memory no
//! program writes while it runs (a raw buffer view that is not a UAV; the
//! host's own tables; a constant buffer). The same memory may be bound a
//! second time for writing, so a raw read is moved only where no store,
//! atomic, barrier or other call with an effect can run between the two.
//!
//! Which programs, by what the compiled program has to hold:
//! - with loops and fewer than [`MANY_HANDLES`] handles: any later use
//!   [`LOOPS`] away;
//! - with that many handles or more: never into a loop, and further away
//!   ([`MANY`]);
//! - a very large pixel program without loops: constant buffers too
//!   ([`GIANT`]).
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use std::collections::{BTreeMap, VecDeque};

use super::super::{Const, Inst, Module, Op, Term, V, for_each_operand, successors};
use super::map_operands;

/// How far (in instructions) a use has to be from the read, and in how many
/// blocks one read is made again.
#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub(super) span: usize,
    pub(super) blocks: usize,
}

const LOOPS: Limits = Limits {
    span: 200,
    blocks: 16,
};
const MANY: Limits = Limits {
    span: 4_000,
    blocks: 2,
};
const GIANT: Limits = Limits {
    span: 2_500,
    blocks: 2,
};
const MANY_HANDLES: usize = 120;
/// Instructions from which a pixel program without loops counts as very large.
const GIANT_INSTS: usize = 8_000;

struct Again {
    block: usize,
    at: usize,
    load: u32,
    /// The extracted value, the dword it takes, and who reads it there.
    uses: Vec<(u32, u32, Vec<u32>)>,
}

impl Module {
    /// Whether `v` is the `annotateHandle` of a raw buffer view that is not a
    /// UAV, or one of the host's own tables.
    fn read_only_raw(&self, v: V) -> bool {
        if self.host_tables.contains(&v) {
            return true;
        }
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
        // Resource kind 11 is a raw buffer; bit 12 says it is a UAV.
        fields.first().is_some_and(|&p| {
            matches!(self.consts[p as usize].1, Const::Int(p) if p & 0x10ff == 11)
        })
    }

    /// Runs the pass with the usual limits.
    pub(crate) fn remat_ro(&mut self, pixel: bool) -> bool {
        self.remat_ro_within(pixel, LOOPS, MANY, GIANT, GIANT_INSTS)
    }

    pub(super) fn remat_ro_within(
        &mut self,
        pixel: bool,
        loops: Limits,
        many: Limits,
        giant: Limits,
        giant_insts: usize,
    ) -> bool {
        let n_blocks = self.blocks.len();
        if n_blocks <= 1 {
            return false;
        }
        let tree = self.dominator_tree();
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
        let back_edges: Vec<(usize, usize)> = tree
            .order
            .iter()
            .flat_map(|&u| {
                successors(self.blocks[u].term)
                    .iter()
                    .filter(|&&h| dominates(h, u))
                    .map(|&h| (u, h))
                    .collect::<Vec<_>>()
            })
            .collect();
        let handles = self
            .insts
            .iter()
            .filter(|i| {
                matches!(&i.op, Op::Call(f, _)
                    if self.funcs[*f as usize].name == "dx.op.annotateHandle")
            })
            .count();
        let size: usize = tree
            .order
            .iter()
            .map(|&b| self.blocks[b].phis.len() + self.blocks[b].body.len())
            .sum();
        let giant = (pixel && back_edges.is_empty() && size >= giant_insts).then_some(giant);
        let limits = match giant {
            Some(g) => g,
            None if handles >= MANY_HANDLES => many,
            None if back_edges.is_empty() => return false,
            None => loops,
        };
        // With many handles, nothing is read again inside a loop.
        let mut in_loop = vec![false; n_blocks];
        if giant.is_none() && handles >= MANY_HANDLES {
            for &(u, h) in &back_edges {
                let mut stack = vec![u];
                in_loop[h] = true;
                while let Some(x) = stack.pop() {
                    if !in_loop[x] {
                        in_loop[x] = true;
                        stack.extend(&tree.preds[x]);
                    }
                }
            }
        }

        // Where each instruction is, who reads it, and where each block has
        // its first and last effect.
        let effects = self.effects();
        let n = self.insts.len();
        let mut block_of = vec![usize::MAX; n];
        let mut at = vec![0usize; n];
        let mut line = vec![0usize; n];
        let mut joins = vec![false; n];
        let mut users: Vec<Vec<u32>> = vec![Vec::new(); n];
        let mut effect: Vec<Option<(usize, usize)>> = vec![None; n_blocks];
        let mut next = 0;
        for &b in &tree.order {
            let blk = &self.blocks[b];
            for (k, &i) in blk.phis.iter().chain(&blk.body).enumerate() {
                block_of[i as usize] = b;
                line[i as usize] = next;
                next += 1;
                if k < blk.phis.len() {
                    joins[i as usize] = true;
                } else {
                    let pos = k - blk.phis.len();
                    at[i as usize] = pos;
                    if self.has_effect(&effects, i) {
                        effect[b].get_or_insert((pos, pos)).1 = pos;
                    }
                }
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Inst(u) = v {
                        users[u as usize].push(i);
                    }
                });
            }
        }

        // Whether an effect can run after position `load` of block `from` and
        // before position `to` of block `into`, on some path between them
        // that does not pass `from` again.
        let between = |from: usize, load: usize, into: usize, to: usize| {
            if effect[into].is_some_and(|(first, _)| first < to)
                || effect[from].is_some_and(|(_, last)| last > load)
            {
                return true;
            }
            let mut seen = vec![false; n_blocks];
            let mut queue = VecDeque::from([into]);
            while let Some(b) = queue.pop_front() {
                for &p in &tree.preds[b] {
                    if p != from && !seen[p] {
                        if effect[p].is_some() {
                            return true;
                        }
                        seen[p] = true;
                        queue.push_back(p);
                    }
                }
            }
            false
        };

        let mut plans = Vec::new();
        for &b in &tree.order {
            if in_loop[b] {
                continue;
            }
            for (pos, &load) in self.blocks[b].body.iter().enumerate() {
                let Op::Call(f, args) = &self.insts[load as usize].op else {
                    continue;
                };
                let name = self.funcs[*f as usize].name.as_str();
                let constant = giant.is_some()
                    && args.len() == 3
                    && name.starts_with("dx.op.cbufferLoadLegacy.")
                    && self.int_value(args[2]).is_some();
                let raw = args.len() == 6
                    && name.starts_with("dx.op.rawBufferLoad.")
                    && self.read_only_raw(args[1])
                    && self.int_value(args[2]).is_some();
                if !constant && !raw {
                    continue;
                }
                let written_never = constant || self.host_tables.contains(&args[1]);
                let handle_block = match args[1] {
                    V::Inst(h) => block_of[h as usize],
                    _ => 0,
                };
                let extracts = &users[load as usize];
                if handle_block == usize::MAX
                    || !extracts.iter().all(|&e| {
                        matches!(self.insts[e as usize].op, Op::Extract(V::Inst(s), _) if s == load)
                    })
                {
                    continue;
                }
                let mut far: BTreeMap<usize, Vec<(u32, u32, u32)>> = BTreeMap::new();
                for &e in extracts {
                    let Op::Extract(_, dword) = self.insts[e as usize].op else {
                        continue;
                    };
                    for &user in &users[e as usize] {
                        let u = block_of[user as usize];
                        if u != usize::MAX
                            && u != b
                            && !joins[user as usize]
                            && !in_loop[u]
                            && line[user as usize].abs_diff(line[load as usize]) >= limits.span
                            && dominates(handle_block, u)
                        {
                            far.entry(u).or_default().push((e, dword, user));
                        }
                    }
                }
                if far.len() > limits.blocks {
                    continue;
                }
                for (u, found) in far {
                    let first = found.iter().map(|&(_, _, user)| at[user as usize]).min();
                    let first = first.unwrap_or(0);
                    if !written_never && between(b, pos, u, first) {
                        continue;
                    }
                    let mut uses: BTreeMap<(u32, u32), Vec<u32>> = BTreeMap::new();
                    for (e, dword, user) in found {
                        uses.entry((dword, e)).or_default().push(user);
                    }
                    plans.push(Again {
                        block: u,
                        at: first,
                        load,
                        uses: uses.into_iter().map(|((d, e), u)| (e, d, u)).collect(),
                    });
                }
            }
        }
        if plans.is_empty() {
            return false;
        }

        // From the back of each block, so that the earlier places stay.
        plans.sort_by_key(|p| (p.block, std::cmp::Reverse(p.at)));
        for plan in plans {
            let load = self.insts.len() as u32;
            let copy = self.insts[plan.load as usize].clone();
            self.insts.push(copy);
            let mut made = vec![load];
            let mut dwords: BTreeMap<u32, V> = BTreeMap::new();
            for (old, dword, users) in plan.uses {
                let ty = self.insts[old as usize].ty;
                let new = *dwords.entry(dword).or_insert_with(|| {
                    let id = self.insts.len() as u32;
                    self.insts.push(Inst {
                        ty,
                        op: Op::Extract(V::Inst(load), dword),
                    });
                    made.push(id);
                    V::Inst(id)
                });
                for user in users {
                    map_operands(&mut self.insts[user as usize].op, |v| {
                        if v == V::Inst(old) { new } else { v }
                    });
                }
                // A branch of this block on the old value keeps it.
                if let Some(Term::CondBr(c, t, f)) = self.blocks[plan.block].term
                    && c == V::Inst(old)
                {
                    self.blocks[plan.block].term = Some(Term::CondBr(new, t, f));
                }
            }
            self.blocks[plan.block].body.splice(plan.at..plan.at, made);
        }
        // The reads nothing takes any more.
        self.optimise(super::DEAD);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::check;
    use super::*;
    use crate::emit::bitcode::{Attr, Bin, pred};

    const NEAR: Limits = Limits {
        span: 1,
        blocks: 4,
    };

    #[derive(Clone, Copy, PartialEq)]
    enum Between {
        Nothing,
        Store,
        Barrier,
        /// A store in the loop, after the use: it reaches the next round.
        StoreLater,
    }

    /// A read in the first block, used in a loop. `flags` are the first word
    /// of the view's properties.
    fn program(flags: u32, between: Between) -> (Module, usize, usize, usize) {
        let mut m = Module::default();
        let (void, i8t, i32t, f32t) = (m.void(), m.int(8), m.int(32), m.float());
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let i8p = m.ptr(i8t);
        let handle = m.named_struct("dx.types.Handle", vec![i8p]);
        let props = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
        let ret = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
        let ty = m.func_ty(handle, vec![i32t, handle, props]);
        m.ptr(ty);
        let annotate = m.function("dx.op.annotateHandle", ty, Some(Attr::ReadNone), false);
        let ty = m.func_ty(ret, vec![i32t, handle, i32t, i32t, i8t, i32t]);
        m.ptr(ty);
        let load = m.function("dx.op.rawBufferLoad.f32", ty, Some(Attr::ReadOnly), false);
        let ty = m.func_ty(void, vec![i32t, f32t]);
        m.ptr(ty);
        let store = m.function("dx.op.rawBufferStore.f32", ty, None, false);
        let barrier = m.function("dx.op.barrier", ty, None, false);
        let (b0, body, exit) = (m.new_block(), m.new_block(), m.new_block());
        let zero = m.i32(0);
        let p = m.i32(flags);
        let props = m.aggregate(props, &[p, zero]);
        let unbound = m.undef(handle);
        let view = m.call(b0, annotate, vec![zero, unbound, props]);
        let mask = m.i8(15);
        let (place, four) = (m.i32(16), m.i32(4));
        let read = m.call(b0, load, vec![zero, view, place, zero, mask, four]);
        let value = m.extract(b0, read, 2);
        match between {
            Between::Store => drop(m.call(b0, store, vec![zero, value])),
            Between::Barrier => drop(m.call(b0, barrier, vec![zero, value])),
            _ => {}
        }
        m.terminate(b0, Term::Br(body));
        let zerof = m.f32(0);
        m.call(body, store, vec![zero, zerof]);
        // The use comes after the loop's own store, unless the store is to
        // follow it. It decides the loop, so nothing else has to read it.
        let other = m.new_block();
        m.terminate(body, Term::Br(other));
        let sum = m.bin(other, Bin::Add, value, value);
        let more = m.cmp(other, pred::OLT, sum, zerof);
        if between == Between::StoreLater {
            m.call(other, store, vec![zero, zerof]);
        }
        m.terminate(other, Term::CondBr(more, body, exit));
        m.terminate(exit, Term::Ret);
        (m, b0, body, other)
    }

    fn run(m: &mut Module) -> bool {
        m.remat_ro_within(false, NEAR, NEAR, NEAR, usize::MAX)
    }

    fn loads(m: &Module, b: usize) -> usize {
        m.blocks[b]
            .body
            .iter()
            .filter(|&&i| {
                matches!(&m.insts[i as usize].op, Op::Call(f, _)
                    if m.funcs[*f as usize].name.starts_with("dx.op.rawBufferLoad"))
            })
            .count()
    }

    #[test]
    fn a_read_only_read_moves_to_its_use() {
        // Without the loop's store: the read-only view, nothing with an effect.
        let (mut m, b0, body, other) = program(11, Between::Nothing);
        m.blocks[body].body.pop();
        assert!(run(&mut m));
        check::ssa(&m).unwrap();
        assert_eq!((loads(&m, b0), loads(&m, other)), (0, 1));
    }

    #[test]
    fn a_store_or_barrier_on_the_way_keeps_the_read() {
        for between in [Between::Store, Between::Barrier, Between::StoreLater] {
            let (mut m, b0, body, other) = program(11, between);
            if between != Between::StoreLater {
                m.blocks[body].body.pop();
            }
            assert!(!run(&mut m));
            assert_eq!((loads(&m, b0), loads(&m, other)), (1, 0));
        }
        // The loop's store before the use counts too.
        let (mut m, ..) = program(11, Between::Nothing);
        assert!(!run(&mut m));
    }

    #[test]
    fn a_view_that_can_be_written_keeps_the_read() {
        let (mut m, _, body, _) = program(11 | 0x1000, Between::Nothing);
        m.blocks[body].body.pop();
        assert!(!run(&mut m));
    }

    #[test]
    fn the_usual_limits_leave_a_short_program() {
        let (mut m, _, body, _) = program(11, Between::Nothing);
        m.blocks[body].body.pop();
        assert!(!m.remat_ro(false));
    }
}
