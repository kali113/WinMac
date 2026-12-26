//! Waterfall loops over a texture inside one over a sampler ([`MoreLoops::nested`](super::MoreLoops)).
//!
//! Where both the texture and the sampler differ between the lanes, the console's compiler nests two loops: the outer
//! one picks the lanes with the first waiting lane's sampler, the inner one, a single block, those of them with the first
//! one's texture, and samples. [`track`](super::track) does not take loops that nest, so both run as the console runs
//! them, one sample for each pair of a texture and a sampler among the lanes. Only the inner loop is taken here: each
//! lane the outer one picked samples its own texture, at the outer loop's sampler, and one inner pass serves them all.
//!
//! The lanes that wait in the outer loop must not sample meanwhile (their results would be dropped, but not their cost),
//! so the sample stays behind the lane's own condition, as a branch. That asks for a sample without derivatives: at an
//! explicit level.
//!
//! Exact where what is checked here holds: the inner loop is the read, the compare, the texture's load (the sampler's may
//! stand beside it) and the sample, and nothing else reads what it picks and loads; the sample does not write what a
//! later pass reads; the sampler is the one lane's the outer loop picked, the same through every inner pass; and as
//! for [`width`](super::width), [`Tracer::waterfall`] and [`Tracer::retries_the_rest`] prove which lanes a pass serves.
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use super::{Resources, Role, Site, Source, Term, Tracer, Waterfall};
use crate::gfx10::{Fields, Operand};
use crate::ir::{Exit, Reg, Value};

impl Tracer<'_> {
    /// The inner loop `b`, whose image access and first-lane reads and descriptor loads [`track`](super::track) found,
    /// with what it proves and the sample that needs its guard.
    pub(super) fn nested_loop(
        &self,
        out: &Resources,
        b: usize,
        accesses: &[usize],
        reads: &[Value],
        loads: &[Site],
    ) -> Option<(Waterfall, Site)> {
        let block = &self.p.blocks[b];
        let ops = &block.insts;
        let &[access] = accesses else { return None };
        let names: Vec<&str> = ops.iter().map(|i| i.name()).collect();
        let [
            "v_readfirstlane_b32",
            "v_cmpx_eq_u32",
            descriptors @ ..,
            "image_sample_l" | "image_sample_lz",
            "s_andn2_wrexec_b32",
            "s_cbranch_execnz",
        ] = &names[..]
        else {
            return None;
        };
        let texture_only = matches!(descriptors, ["s_load_dwordx8"]);
        let with_sampler = matches!(descriptors, ["s_load_dwordx8", "s_load_dwordx4"] | ["s_load_dwordx4", "s_load_dwordx8"]);
        if !(texture_only || with_sampler) || access != ops.len() - 3 || reads.len() != 2 || loads.len() != 2 {
            return None;
        }
        // One offset read here, the other by the loop around, right before this one.
        let own = ops[0].writes.first()?.1;
        let other = *reads.iter().find(|v| **v != own).filter(|_| reads.contains(&own))?;
        let (outer, _) = self.defs[other.0 as usize]?;
        let enters = matches!(self.p.blocks[outer].exit, Exit::Jump(to) if to == b);
        if outer == b || !enters || block.preds.len() != 2 || ![b, outer].iter().all(|p| block.preds.contains(p)) {
            return None;
        }
        let descriptor = |role| {
            let d = out.descriptors.iter().find(|d| d.site == (b, access) && d.role == role)?;
            let Source::Loaded { load, first: 0 } = d.source else { return None };
            let offset = out.scalar.iter().find(|s| s.0 == load)?.1.dynamic?;
            let Term::Value(v) = self.origin(offset) else { return None };
            Some((load, v))
        };
        let load = 2 + descriptors.iter().position(|n| *n == "s_load_dwordx8")?;
        let (sampler, by) = descriptor(Role::Sampler)?;
        if descriptor(Role::Resource) != Some(((b, load), own)) || by != other || with_sampler && (sampler.0 != b) {
            return None;
        }
        let loaded = |i: usize| ops[i].writes.iter().all(|w| self.read_only_at(w.1, b, &[access]));
        if !self.read_only_at(own, b, &[1, load]) || !(2..access).all(loaded) {
            return None;
        }
        // The sample must not change what a later pass reads.
        let Fields::Image { addr, dim: 1, tfe: false, lwe: false, .. } = &ops[access].fields else {
            return None;
        };
        let address = |r: Reg| {
            addr.iter().any(|a| match *a {
                Operand::Vector { reg, dwords } => (0..dwords).any(|k| Reg::V(reg + k) == r),
                _ => true,
            })
        };
        let feeds_back = |r: Reg| !matches!(r, Reg::V(_)) || ops[..access].iter().any(|i| i.read(r).is_some()) || address(r);
        if ops[access].writes.iter().any(|w| feeds_back(w.0)) || !self.retries_the_rest(b, access) {
            return None;
        }
        let mut proof = self.waterfall_with(b, accesses, &[own], true).ok()?;
        proof.loads.push((b, load));
        proof.more.push((b, load));
        Some((proof, (b, access)))
    }
}
