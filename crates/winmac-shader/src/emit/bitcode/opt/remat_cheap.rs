//! Mac (`WINMAC_REMAT_CHEAP=1`, `emit::Options::remat_cheap`): a one-step
//! value that stays live across a crowded block is made again right before
//! its later reads, from an operand that is live there anyway.
//!
//! Exact: only copies of single instructions without an effect (a float's
//! negation or absolute value, an integer operation or a comparison with a
//! constant), with the same operands.
//!
//! A value moves only where
//! - some block holds [`PEAK`] live values or more, and the value and its
//!   operand are both among the live ones there;
//! - each later block that reads it is dominated by its block, lies in the
//!   same loops (never into a deeper one), and there are at most
//!   [`MAX_BLOCKS`] of them;
//! - no join reads it.
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use std::collections::{HashMap, HashSet};

use super::super::{Bin, Const, Module, Op, Term, TypeDef, V, for_each_operand, pred, successors};
use super::{Tree, map_operands};

/// Live values (handles apart) from which a block counts as crowded.
const PEAK: usize = 110;
/// The most blocks a value is made again in.
const MAX_BLOCKS: usize = 3;

/// What has to be copied to make a value again.
#[derive(Clone, Copy)]
enum Form {
    /// The instruction itself; its one instruction operand is `src`.
    One { src: u32 },
    /// A comparison of the absolute value `abs` of `src` with the smallest
    /// normal number: both instructions.
    Tiny { abs: u32, src: u32 },
}

impl Module {
    fn float_bits(&self, v: V) -> Option<u32> {
        let V::Const(c) = v else { return None };
        match self.consts[c as usize].1 {
            Const::Float(bits) => Some(bits),
            _ => None,
        }
    }

    /// The source of `id` where it is `dx.op.unary.f32` `FAbs` of an instruction.
    fn abs_of(&self, id: u32) -> Option<u32> {
        let Op::Call(f, args) = &self.insts[id as usize].op else {
            return None;
        };
        if self.funcs[*f as usize].name != "dx.op.unary.f32"
            || args.first().and_then(|&a| self.int_value(a)) != Some(6)
        {
            return None;
        }
        match args.get(1) {
            Some(&V::Inst(src)) => Some(src),
            _ => None,
        }
    }

    fn cheap_form(&self, id: u32) -> Option<Form> {
        let inst = &self.insts[id as usize];
        let ty = &self.types[inst.ty.0 as usize];
        let one = |a: V, b: V| match (a, b) {
            (V::Inst(src), V::Const(_)) | (V::Const(_), V::Inst(src)) => Some(Form::One { src }),
            _ => None,
        };
        match &inst.op {
            // `fsub -0.0, x`: a negation.
            Op::Bin(Bin::Sub, a, V::Inst(src))
                if *ty == TypeDef::Float
                    && self.float_bits(*a).is_some_and(|b| b & 0x7fff_ffff == 0) =>
            {
                Some(Form::One { src: *src })
            }
            Op::Call(..) if *ty == TypeDef::Float => self.abs_of(id).map(|src| Form::One { src }),
            Op::Bin(
                Bin::And
                | Bin::Or
                | Bin::Xor
                | Bin::Shl
                | Bin::LShr
                | Bin::AShr
                | Bin::Add
                | Bin::Sub,
                a,
                b,
            ) if *ty == TypeDef::Int(32) => one(*a, *b),
            Op::Cmp(p, a, b) => {
                if *p == pred::OLT
                    && let V::Inst(abs) = *a
                    && self.float_bits(*b) == Some(0x0080_0000)
                    && let Some(src) = self.abs_of(abs)
                {
                    return Some(Form::Tiny { abs, src });
                }
                one(*a, *b)
            }
            _ => None,
        }
    }

    /// Runs the pass with the usual bar for a crowded block.
    pub(crate) fn remat_cheap(&mut self) -> bool {
        self.remat_cheap_from(PEAK)
    }

    /// The pass, counting a block as crowded from `peak` live values.
    pub(super) fn remat_cheap_from(&mut self, peak: usize) -> bool {
        let n_blocks = self.blocks.len();
        if n_blocks <= 1 {
            return false;
        }
        let tree: Tree = self.dominator_tree();
        let mut reached = vec![false; n_blocks];
        for &b in &tree.order {
            reached[b] = true;
        }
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

        let n = self.insts.len();
        let mut owner = vec![usize::MAX; n];
        let mut handle = vec![false; n];
        let mut joined = vec![false; n];
        let mut reads: Vec<Vec<u32>> = vec![Vec::new(); n];
        let mut read_in: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut defs: Vec<HashSet<u32>> = vec![HashSet::new(); n_blocks];
        let mut needed: Vec<HashSet<u32>> = vec![HashSet::new(); n_blocks];
        let mut edge: HashMap<(usize, usize), HashSet<u32>> = HashMap::new();
        for &b in &tree.order {
            let blk = &self.blocks[b];
            for &id in blk.phis.iter().chain(&blk.body) {
                owner[id as usize] = b;
                handle[id as usize] = matches!(
                    &self.types[self.insts[id as usize].ty.0 as usize],
                    TypeDef::Struct(Some(s), _) if s == "dx.types.Handle"
                );
            }
            for &id in &blk.phis {
                defs[b].insert(id);
                if let Op::Phi(inc) = &self.insts[id as usize].op {
                    for &(v, p) in inc {
                        if let V::Inst(u) = v {
                            edge.entry((p, b)).or_default().insert(u);
                            joined[u as usize] = true;
                        }
                    }
                }
            }
            for &id in &blk.body {
                let mut ops = Vec::new();
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v {
                        ops.push(u);
                        read_in[u as usize].push(b);
                        if !defs[b].contains(&u) {
                            needed[b].insert(u);
                        }
                    }
                });
                reads[id as usize] = ops;
                defs[b].insert(id);
            }
            if let Some(Term::CondBr(V::Inst(c), _, _)) = blk.term {
                read_in[c as usize].push(b);
                if !defs[b].contains(&c) {
                    needed[b].insert(c);
                }
            }
        }

        // What is live into and out of each block.
        let mut live_in: Vec<HashSet<u32>> = vec![HashSet::new(); n_blocks];
        let mut live_out: Vec<HashSet<u32>> = vec![HashSet::new(); n_blocks];
        for _ in 0..256 {
            let mut changed = false;
            for &b in tree.order.iter().rev() {
                let mut end = HashSet::new();
                for &s in successors(self.blocks[b].term).iter() {
                    if reached[s] {
                        end.extend(&live_in[s]);
                        if let Some(e) = edge.get(&(b, s)) {
                            end.extend(e);
                        }
                    }
                }
                let mut start: HashSet<u32> = end.difference(&defs[b]).copied().collect();
                start.extend(&needed[b]);
                if start != live_in[b] {
                    changed = true;
                    live_in[b] = start;
                }
                live_out[b] = end;
            }
            if !changed {
                break;
            }
        }

        // The fullest point of each crowded block.
        let mut crowded: Vec<HashSet<u32>> = Vec::new();
        for &b in &tree.order {
            let mut live: HashSet<u32> = live_out[b]
                .iter()
                .copied()
                .filter(|&x| !handle[x as usize])
                .collect();
            if let Some(Term::CondBr(V::Inst(c), _, _)) = self.blocks[b].term
                && !handle[c as usize]
            {
                live.insert(c);
            }
            let mut best = live.clone();
            for &id in self.blocks[b].body.iter().rev() {
                live.remove(&id);
                for &u in &reads[id as usize] {
                    if !handle[u as usize] {
                        live.insert(u);
                    }
                }
                if live.len() > best.len() {
                    best = live.clone();
                }
            }
            if best.len() >= peak {
                crowded.push(best);
            }
        }
        if crowded.is_empty() {
            return false;
        }

        // The natural loops each block is in.
        let mut loops: Vec<Vec<usize>> = vec![Vec::new(); n_blocks];
        let mut next = 0;
        for &u in &tree.order {
            for &h in successors(self.blocks[u].term).iter() {
                if dominates(h, u) {
                    let mut seen = vec![false; n_blocks];
                    seen[h] = true;
                    loops[h].push(next);
                    let mut stack = vec![u];
                    while let Some(x) = stack.pop() {
                        if !seen[x] {
                            seen[x] = true;
                            loops[x].push(next);
                            stack.extend(&tree.preds[x]);
                        }
                    }
                    next += 1;
                }
            }
        }

        let mut chosen: Vec<(u32, Form, Vec<usize>)> = Vec::new();
        let mut roots = HashSet::new();
        let mut moved = HashSet::new();
        for &b in &tree.order {
            for &id in &self.blocks[b].body {
                if joined[id as usize] || roots.contains(&id) {
                    continue;
                }
                let Some(form) = self.cheap_form(id) else {
                    continue;
                };
                let (Form::One { src } | Form::Tiny { src, .. }) = form;
                if moved.contains(&src)
                    || owner[src as usize] == usize::MAX
                    || !crowded.iter().any(|s| s.contains(&id) && s.contains(&src))
                {
                    continue;
                }
                let mut later: Vec<usize> = read_in[id as usize]
                    .iter()
                    .copied()
                    .filter(|&u| u != b)
                    .collect();
                later.sort_unstable();
                later.dedup();
                if later.is_empty()
                    || later.len() > MAX_BLOCKS
                    || !later
                        .iter()
                        .all(|&u| loops[u] == loops[b] && dominates(owner[src as usize], u))
                {
                    continue;
                }
                roots.insert(src);
                moved.insert(id);
                chosen.push((id, form, later));
            }
        }
        if chosen.is_empty() {
            return false;
        }

        for (id, form, later) in chosen {
            let original = self.insts[id as usize].clone();
            for u in later {
                let at = self.blocks[u]
                    .body
                    .iter()
                    .position(|&i| {
                        let mut found = false;
                        for_each_operand(&self.insts[i as usize].op, |v| found |= v == V::Inst(id));
                        found
                    })
                    .unwrap_or(self.blocks[u].body.len());
                let mut copy = original.clone();
                let mut made = Vec::with_capacity(2);
                if let Form::Tiny { abs, .. } = form {
                    let a = self.insts.len() as u32;
                    let first = self.insts[abs as usize].clone();
                    self.insts.push(first);
                    made.push(a);
                    map_operands(&mut copy.op, |v| if v == V::Inst(abs) { V::Inst(a) } else { v });
                }
                let new = self.insts.len() as u32;
                self.insts.push(copy);
                made.push(new);
                let swap = |v: V| if v == V::Inst(id) { V::Inst(new) } else { v };
                for &i in &self.blocks[u].body[at..] {
                    map_operands(&mut self.insts[i as usize].op, swap);
                }
                if let Some(Term::CondBr(c, t, f)) = self.blocks[u].term {
                    self.blocks[u].term = Some(Term::CondBr(swap(c), t, f));
                }
                self.blocks[u].body.splice(at..at, made);
            }
        }
        // The originals nothing reads any more.
        self.optimise(super::DEAD);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::check;
    use super::*;
    use crate::emit::bitcode::Attr;

    struct Kit {
        m: Module,
        source: V,
        abs: V,
        sink: V,
    }

    fn kit() -> Kit {
        let mut m = Module::default();
        let (void, i32t, f32t) = (m.void(), m.int(32), m.float());
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let ty = m.func_ty(i32t, vec![i32t]);
        m.ptr(ty);
        let source = m.function("dx.op.source.i32", ty, Some(Attr::ReadNone), false);
        let ty = m.func_ty(f32t, vec![i32t, f32t]);
        m.ptr(ty);
        let abs = m.function("dx.op.unary.f32", ty, Some(Attr::ReadNone), false);
        let ty = m.func_ty(void, vec![i32t, i32t, f32t, f32t]);
        m.ptr(ty);
        let sink = m.function("dx.op.sink", ty, None, false);
        Kit { m, source, abs, sink }
    }

    /// A value and its operand made in the first block, live through the
    /// second, read in the third.
    fn crossing() -> (Module, [usize; 3], [V; 2]) {
        let Kit {
            mut m,
            source,
            abs,
            sink,
        } = kit();
        let f32t = m.float();
        let (b0, b1, b2) = (m.new_block(), m.new_block(), m.new_block());
        let (zero, one, six, mask) = (m.i32(0), m.i32(1), m.i32(6), m.i32(0xffff));
        let (fzero, normal) = (m.f32(0), m.f32(0x0080_0000));
        let raw = m.call(b0, source, vec![zero]);
        let bits = m.call(b0, source, vec![one]);
        let x = m.cast(b0, crate::emit::bitcode::Cast::Bitcast, bits, f32t);
        let low = m.bin(b0, Bin::And, raw, mask);
        let a = m.call(b0, abs, vec![six, x]);
        let tiny = m.cmp(b0, pred::OLT, a, normal);
        m.terminate(b0, Term::Br(b1));
        let mid = m.bin(b1, Bin::Add, raw, one);
        m.terminate(b1, Term::Br(b2));
        let chosen = m.select(b2, tiny, fzero, x);
        m.call(b2, sink, vec![mid, low, chosen, x]);
        m.terminate(b2, Term::Ret);
        (m, [b0, b1, b2], [low, tiny])
    }

    fn in_block(m: &Module, b: usize, v: V) -> bool {
        m.blocks[b].body.iter().any(|&i| V::Inst(i) == v)
    }

    #[test]
    fn a_cheap_value_is_made_again_after_a_crowded_block() {
        let (mut m, [b0, _, b2], [low, tiny]) = crossing();
        let before: Vec<_> = (0..16).map(|s| check::run(&m, s)).collect();
        let size = m.blocks[b2].body.len();
        assert!(m.remat_cheap_from(1));
        check::ssa(&m).unwrap();
        assert!(!in_block(&m, b0, low) && !in_block(&m, b0, tiny));
        // The mask, the absolute value and its comparison moved.
        assert_eq!(m.blocks[b2].body.len(), size + 3);
        let after: Vec<_> = (0..16).map(|s| check::run(&m, s)).collect();
        assert!(before == after);
        m.write();
    }

    #[test]
    fn a_program_that_is_not_crowded_stays() {
        let (mut m, ..) = crossing();
        let before = m.write();
        assert!(!m.remat_cheap());
        assert!(m.write() == before);
    }

    #[test]
    fn nothing_moves_into_a_loop() {
        let Kit {
            mut m,
            source,
            sink,
            ..
        } = kit();
        let i32t = m.int(32);
        let (b0, loop_, exit) = (m.new_block(), m.new_block(), m.new_block());
        let (zero, one, mask) = (m.i32(0), m.i32(1), m.i32(0xffff));
        let f = m.f32(0);
        let raw = m.call(b0, source, vec![zero]);
        let low = m.bin(b0, Bin::And, raw, mask);
        m.terminate(b0, Term::Br(loop_));
        let i = m.phi(loop_, i32t);
        m.call(loop_, sink, vec![raw, low, f, f]);
        let next = m.bin(loop_, Bin::Add, i, one);
        let more = m.cmp(loop_, pred::IULT, next, mask);
        m.terminate(loop_, Term::CondBr(more, loop_, exit));
        m.set_phi(i, vec![(zero, b0), (next, loop_)]);
        m.terminate(exit, Term::Ret);
        assert!(!m.remat_cheap_from(1));
        assert!(in_block(&m, b0, low));
    }

    #[test]
    fn a_value_a_join_reads_stays() {
        let Kit {
            mut m,
            source,
            sink,
            ..
        } = kit();
        let i32t = m.int(32);
        let (b0, b1) = (m.new_block(), m.new_block());
        let (zero, mask) = (m.i32(0), m.i32(0xffff));
        let f = m.f32(0);
        let raw = m.call(b0, source, vec![zero]);
        let low = m.bin(b0, Bin::And, raw, mask);
        m.terminate(b0, Term::Br(b1));
        let join = m.phi(b1, i32t);
        m.call(b1, sink, vec![raw, join, f, f]);
        m.terminate(b1, Term::Ret);
        m.set_phi(join, vec![(low, b0)]);
        assert!(!m.remat_cheap_from(1));
    }
}
