//! Mac (`WINMAC_NO_LOOP_DISCARD=1`, `emit::Options::no_loop_discard`): a pixel program's loops don't make it one that
//! discards.
//!
//! The lowering stops a loop after a great many passes, which no program of the title comes to, and lets a pixel that
//! got there discard itself. So every pixel program with a loop holds a discard. An Apple GPU draws opaque pixels only
//! where nothing nearer covers them, and it decides that before the pixel program runs. For a program that may discard
//! it can't: the pixels behind have to be worked out too, although the discard never runs.
//!
//! Here the stopped pixel writes zeros to its targets in place of the discard, where the program has no other discard
//! and writes nothing but colours (no depth, stencil or coverage, which a pixel that ends early would leave open).
//!
//! The same results for every program whose loops end by themselves. One that runs into the limit gives a black pixel in
//! place of none.
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use std::collections::BTreeMap;

use super::super::{Const, Module, Op, Ty, TypeDef, V};

impl Module {
    /// The calls, in blocks that run, to functions whose names start with `name`.
    #[cfg(test)]
    pub(crate) fn calls_to(&self, name: &str) -> usize {
        let reached = self.reached();
        (self.blocks.iter().zip(&reached).filter(|(_, r)| **r))
            .flat_map(|(b, _)| &b.body)
            .filter(|&&i| match &self.insts[i as usize].op {
                Op::Call(f, _) => self.funcs[*f as usize].name.starts_with(name),
                _ => false,
            })
            .count()
    }

    /// Takes the discard out of `stop`, the block a pixel leaves a stopped loop through; whether it did.
    pub(crate) fn stop_without_discard(&mut self, stop: usize) -> bool {
        let reached = self.reached();
        let called = |i: u32| match &self.insts[i as usize].op {
            Op::Call(f, args) => Some((self.funcs[*f as usize].name.as_str(), args)),
            _ => None,
        };
        let all = || {
            (self.blocks.iter().enumerate())
                .filter(|(b, _)| reached[*b])
                .flat_map(|(b, blk)| blk.body.iter().map(move |&i| (b, i)))
        };
        let is_discard = |i: u32| called(i).is_some_and(|(name, _)| name.starts_with("dx.op.discard"));
        if !reached[stop]
            || !matches!(self.blocks[stop].body[..], [i] if is_discard(i))
            || all().any(|(b, i)| b != stop && is_discard(i))
        {
            return false;
        }
        // Each output's parts, as the program's own stores name them.
        let mut stores: BTreeMap<(i64, i64, i64), (V, Vec<V>, Ty)> = BTreeMap::new();
        for (_, i) in all() {
            let Op::Call(f, args) = &self.insts[i as usize].op else { continue };
            if !self.funcs[*f as usize].name.starts_with("dx.op.storeOutput.") {
                continue;
            }
            let [_, id, row, column, value] = args[..] else { return false };
            let (Some(a), Some(b), Some(c)) = (self.int_value(id), self.int_value(row), self.int_value(column)) else {
                return false;
            };
            stores.insert((a, b, c), (V::Func(*f), args.clone(), self.type_of(value)));
        }
        let mut made = Vec::new();
        for (f, args, ty) in stores.into_values() {
            let zero = match self.types[ty.0 as usize] {
                TypeDef::Int(_) => Const::Int(0),
                TypeDef::Float => Const::Float(0),
                _ => return false,
            };
            made.push((f, args, self.constant(ty, zero)));
        }
        self.blocks[stop].body.clear();
        for (f, mut args, zero) in made {
            args[4] = zero;
            self.call(stop, f, args);
        }
        true
    }
}
