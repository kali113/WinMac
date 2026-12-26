//! Bounds checks of group-shared memory that always hold ([`Module::prove_bounds`]).
//!
//! A console access past the program's group-shared memory reads 0 and drops writes, so each one is lowered with a
//! comparison of its index and a select, or a branch, on the outcome (`Lower::ds`). A tile program's index is
//! mostly made of the thread's place in its group and of the counters of short loops, and those take few values: where
//! all of them are known and none is past the end, the comparison is `true`.
//!
//! Exact: a value counts as known only where every one it can take is worked out here, from
//!
//! - constants and the thread's place in its group, below the group's declared size (a dispatch cannot run another one;
//!   the console's dispatches in threads, `Program::thread_counts`, can leave groups partly empty but are not asked
//!   about);
//! - the counter of a loop of one block that starts at a constant, steps by one and leaves the loop on a comparison with
//!   one;
//! - 32-bit integer arithmetic on those, and a select between two.
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use super::super::{Bin, Module, Op, Term, TypeDef, V, pred};
use super::{map_operands, opposite};

/// Every value something can take (some may not occur).
type Values = Rc<[u32]>;

/// The values kept for one instruction, and the pairs tried for one and for all.
const KEPT: usize = 4096;
const PAIRS: usize = 32768;
const ALL_PAIRS: usize = 1 << 20;
/// The most passes of a loop whose counter is followed.
const PASSES: usize = 64;
const DEPTH: u8 = 40;

struct Range<'a> {
    m: &'a Module,
    threads: [u32; 3],
    known: HashMap<V, Option<Values>>,
    pairs: usize,
}

impl Module {
    pub(super) fn op_of(&self, v: V) -> Option<&Op> {
        let V::Inst(i) = v else { return None };
        Some(&self.insts[i as usize].op)
    }

    fn is_word(&self, v: V) -> bool {
        matches!(self.types[self.type_of(v).0 as usize], TypeDef::Int(32))
    }

    fn word(&self, v: V) -> Option<u32> {
        self.int_value(v).filter(|_| self.is_word(v)).map(|x| x as u32)
    }

    /// The counter of the loop `b`, a block that branches to itself unless `test` is `leaves`, and the values it has in
    /// it. (Where another condition can end the loop too, it has some of them.)
    fn counter(&self, b: usize, test: V, leaves: bool) -> Option<(V, Values)> {
        let &Op::Cmp(p, next, limit) = self.op_of(test)? else { return None };
        let p = if leaves { p } else { opposite(p) };
        let limit = self.word(limit)?;
        let &Op::Bin(Bin::Add, phi, step) = self.op_of(next)? else { return None };
        let step = self.word(step)?;
        let V::Inst(i) = phi else { return None };
        if !self.blocks[b].phis.contains(&i) || !self.is_word(phi) {
            return None;
        }
        let Op::Phi(from) = self.op_of(phi)? else { return None };
        let &[one, other] = &from[..] else { return None };
        let ((first, before), (again, back)) = if one.1 == b { (other, one) } else { (one, other) };
        if before == b || back != b || again != next {
            return None;
        }
        let ends = |x: u32| {
            let (s, l) = (x as i32, limit as i32);
            Some(match p {
                pred::EQ => x == limit,
                pred::IUGE => x >= limit,
                pred::IUGT => x > limit,
                pred::SGE => s >= l,
                pred::SGT => s > l,
                _ => return None,
            })
        };
        let mut x = self.word(first)?;
        let mut taken = Vec::new();
        while taken.len() < PASSES {
            taken.push(x);
            x = x.wrapping_add(step);
            if ends(x)? {
                return Some((phi, taken.into()));
            }
        }
        None
    }

    /// Makes each noted bounds check of group-shared memory ([`Module::shared_bounds`]) that holds for every thread of
    /// a group of `threads` true.
    pub(crate) fn prove_bounds(&mut self, threads: [u32; 3]) {
        if threads.iter().any(|&n| n == 0 || n > 1024) {
            return;
        }
        let checks = std::mem::take(&mut self.shared_bounds);
        let mut range = Range::new(self, threads);
        let holds: Vec<u32> = (checks.into_iter())
            .filter_map(|check| {
                let V::Inst(i) = check else { return None };
                let &Op::Cmp(pred::IULT, index, words) = self.op_of(check)? else { return None };
                let words = self.word(words)?;
                range.of(index, 0)?.iter().all(|&x| x < words).then_some(i)
            })
            .collect();
        if holds.is_empty() {
            return;
        }
        let yes = self.bool(true);
        let holds = |v: V| if matches!(v, V::Inst(i) if holds.contains(&i)) { yes } else { v };
        for inst in &mut self.insts {
            map_operands(&mut inst.op, holds);
        }
        for block in &mut self.blocks {
            if let Some(Term::CondBr(cond, ..)) = &mut block.term {
                *cond = holds(*cond);
            }
        }
    }
}

impl<'a> Range<'a> {
    fn new(m: &'a Module, threads: [u32; 3]) -> Self {
        let mut known = HashMap::new();
        for (b, block) in m.blocks.iter().enumerate() {
            let Some(Term::CondBr(test, yes, no)) = block.term else { continue };
            if (yes == b) == (no == b) {
                continue;
            }
            let leaves = no == b;
            // Either of two tests may end the loop.
            let tests = match m.op_of(test) {
                Some(&Op::Bin(Bin::Or, x, y)) if leaves => vec![x, y],
                Some(&Op::Bin(Bin::And, x, y)) if !leaves => vec![x, y],
                _ => vec![test],
            };
            known.extend(tests.iter().filter_map(|&t| m.counter(b, t, leaves)).map(|(v, x)| (v, Some(x))));
        }
        Self { m, threads, known, pairs: ALL_PAIRS }
    }

    /// Every value `v` can take, if that is worked out.
    fn of(&mut self, v: V, depth: u8) -> Option<Values> {
        if let Some(x) = self.known.get(&v) {
            return x.clone();
        }
        if depth > DEPTH || !self.m.is_word(v) {
            return None;
        }
        // (A value made of itself is not worked out.)
        self.known.insert(v, None);
        let made = self.made(v, depth + 1);
        self.known.insert(v, made.clone());
        made
    }

    fn made(&mut self, v: V, depth: u8) -> Option<Values> {
        if let Some(x) = self.m.word(v) {
            return Some([x].into());
        }
        match self.m.op_of(v)? {
            Op::Call(f, args) => {
                let below = match (&self.m.funcs[*f as usize].name[..], &args[..]) {
                    ("dx.op.threadIdInGroup.i32", &[_, axis]) => *self.threads.get(self.m.word(axis)? as usize)?,
                    ("dx.op.flattenedThreadIdInGroup.i32", _) => self.threads.iter().product(),
                    _ => return None,
                };
                (below as usize <= KEPT).then(|| (0..below).collect())
            }
            &Op::Select(_, x, y) => {
                let (x, y) = (self.of(x, depth)?, self.of(y, depth)?);
                let all: BTreeSet<u32> = x.iter().chain(y.iter()).copied().collect();
                (all.len() <= KEPT).then(|| all.into_iter().collect())
            }
            &Op::Bin(op, x, y) => {
                let (x, y) = (self.of(x, depth)?, self.of(y, depth)?);
                let pairs = x.len() * y.len();
                if pairs > PAIRS {
                    return None;
                }
                self.pairs = self.pairs.checked_sub(pairs)?;
                let mut all = BTreeSet::new();
                for (&x, &y) in x.iter().flat_map(|x| y.iter().map(move |y| (x, y))) {
                    all.insert(match op {
                        Bin::Add => x.wrapping_add(y),
                        Bin::Sub => x.wrapping_sub(y),
                        Bin::Mul => x.wrapping_mul(y),
                        Bin::And => x & y,
                        Bin::Or => x | y,
                        Bin::Xor => x ^ y,
                        // (A shift by 32 or more has no value in LLVM.)
                        Bin::Shl => x.checked_shl(y)?,
                        Bin::LShr => x.checked_shr(y)?,
                        _ => return None,
                    });
                }
                (all.len() <= KEPT).then(|| all.into_iter().collect())
            }
            _ => None,
        }
    }
}
