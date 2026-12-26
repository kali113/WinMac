//! Waterfall loops that only read a texture's width ([`MoreLoops::width`](super::MoreLoops)).
//!
//! Where each lane has a texture of its own, the console's compiler loads the descriptor again in a loop of its own to
//! take the width out of it:
//!
//! ```text
//! L: v_readfirstlane_b32 s20, v7          the first waiting lane's descriptor offset
//!    v_cmpx_eq_u32 s20, v7                the lanes with the same one
//!    s_load_dwordx8 s[12:19], s[4:5], s20
//!    v_alignbit_b32 v8, s14, s13, 30      width - 1
//!    s_andn2_wrexec_b32 s21, s21          the lanes still waiting
//!    s_cbranch_execnz L
//! ```
//!
//! No image instruction uses this load, so [`track`](super::track) does not look at the loop, and it runs once for each
//! different texture among the lanes. Each lane can ask for the width of its own texture instead, and one pass serves all.
//!
//! Exact where what is checked here holds: the loop is these six instructions and nothing else reads what it loads or
//! picks; [`Tracer::waterfall`] proves which lanes each pass serves; the first pass serves the lanes with EXEC set on
//! entry and each later one those the passes before left ([`Tracer::retries_the_rest`]); and the same descriptor is
//! also read by 1D image loads, and by nothing else, which is what tells the translation the kind of view to size.
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use super::{Resources, Role, Site, Source, Tracer, Waterfall};
use crate::gfx10::{Fields, Operand};
use crate::ir::{EXEC, Reg, Value};
use crate::native::RootType;

const LOOP: [&str; 6] = [
    "v_readfirstlane_b32",
    "v_cmpx_eq_u32",
    "s_load_dwordx8",
    "v_alignbit_b32",
    "s_andn2_wrexec_b32",
    "s_cbranch_execnz",
];
/// The descriptor's load and the width taken out of it, in [`LOOP`].
const LOAD: usize = 2;
const WIDTH: usize = 3;

impl Tracer<'_> {
    /// The loops of the program that only read a width, with what each proves.
    pub(super) fn width_loops(&self, out: &Resources) -> Vec<Waterfall> {
        (0..self.p.blocks.len()).filter_map(|b| self.width_loop(out, b)).collect()
    }

    fn width_loop(&self, out: &Resources, b: usize) -> Option<Waterfall> {
        let ops = &self.p.blocks[b].insts;
        if !ops.iter().map(|i| i.name()).eq(LOOP) {
            return None;
        }
        let first = ops[0].writes.first()?.1;
        let own = self.first_lane_source(first)?;
        let site = (b, LOAD);
        let address = out.scalar.iter().find(|s| s.0 == site)?.1;
        let root = self.layout.get(address.param)?.root;
        if address.dynamic != Some(first) || !matches!(root, RootType::Table | RootType::ResourceHeap) {
            return None;
        }
        let Fields::Smem { data: Some(Operand::Scalar { code: base, dwords: 8 }), cache, .. } = ops[LOAD].fields else {
            return None;
        };
        if cache.glc || cache.slc || cache.dlc || base > 98 {
            return None;
        }
        // Bits 30 to 61 of dwords 1 and 2, whole, into one VGPR that the loop does not read before.
        let Fields::Valu(ref f) = ops[WIDTH].fields else { return None };
        let plain = f.neg == 0 && f.abs == 0 && !f.clamp && f.omod == 0 && f.opsel == 0 && f.sdwa.is_none() && f.dpp.is_none();
        let of = |s: &Operand, k: u8| matches!(*s, Operand::Scalar { code, dwords: 1 } if code == base + k);
        let [hi, lo, Operand::Const(158)] = &f.src[..] else { return None };
        let Some(Operand::Vector { reg, dwords: 1 }) = f.dst else { return None };
        if !plain || !of(hi, 2) || !of(lo, 1) || ops[..WIDTH].iter().any(|i| i.read(Reg::V(reg)).is_some()) {
            return None;
        }
        let words = &ops[LOAD].writes;
        let whole = words.len() == 8 && words.iter().zip(0..).all(|(w, k)| w.0 == Reg::S(base + k));
        let taken = (1..=2).all(|k| ops[WIDTH].read(Reg::S(base + k)) == ops[LOAD].write(Reg::S(base + k)));
        let private = self.read_only_at(first, b, &[1, LOAD]) && words.iter().all(|w| self.read_only_at(w.1, b, &[WIDTH]));
        if !whole || !taken || !private {
            return None;
        }
        // The other loads of the same descriptor: 1D image loads read them, and nothing else.
        let mut sized = false;
        for d in &out.descriptors {
            for leaf in d.source.leaves() {
                let &Source::Loaded { load, first: word } = leaf else { continue };
                if load == site {
                    return None;
                }
                let Some((_, a)) = out.scalar.iter().find(|s| s.0 == load) else { continue };
                if (a.param, a.offset) != (address.param, address.offset)
                    || a.dynamic.and_then(|v| self.first_lane_source(v)) != Some(own)
                {
                    continue;
                }
                let user = self.inst(d.site);
                let line = matches!(user.fields, Fields::Image { dim: 0, .. });
                if word != 0 || d.role != Role::Resource || user.name() != "image_load" || !line {
                    return None;
                }
                sized = true;
            }
        }
        if !sized || !self.retries_the_rest(b, WIDTH) {
            return None;
        }
        let mut proof = self.waterfall(b, &[WIDTH], &[first]).ok()?;
        if proof.reads != [first] || proof.compares != [(b, 1)] {
            return None;
        }
        proof.loads.push(site);
        proof.more.push(site);
        Some(proof)
    }

    /// Whether only the instructions `at` of block `b` read `v`.
    pub(super) fn read_only_at(&self, v: Value, b: usize, at: &[usize]) -> bool {
        self.p.blocks.iter().enumerate().all(|(k, block)| {
            block.phis.iter().all(|phi| !phi.args.contains(&v))
                && (block.insts.iter().enumerate())
                    .all(|(i, inst)| k == b && at.contains(&i) || inst.reads.iter().all(|r| r.1 != v))
        })
    }

    /// Whether the single-block waterfall `b`, whose access is instruction `access` and whose mask of waiting lanes is
    /// kept beside EXEC, starts with both the same (`s_mov_b32 sX, exec_lo`) and hands the lanes an access did not
    /// serve to the next pass in both (`s_andn2_wrexec_b32 sX, sX`). By the values themselves: it holds for whatever
    /// EXEC is on entry, where the conditions [`Tracer::waterfall`] compares do not say it.
    pub(super) fn retries_the_rest(&self, b: usize, access: usize) -> bool {
        self.retries_the_rest_in(b, access).is_some()
    }

    fn retries_the_rest_in(&self, b: usize, access: usize) -> Option<()> {
        let holds = |x: bool| x.then_some(());
        let block = &self.p.blocks[b];
        let ops = &block.insts;
        let (retry, exit) = (ops.get(access + 1)?, ops.get(access + 2)?);
        holds(block.preds.len() == 2 && ops.len() == access + 3)?;
        holds(retry.name() == "s_andn2_wrexec_b32" && exit.name() == "s_cbranch_execnz")?;
        holds(ops[0].name() == "v_readfirstlane_b32" && ops[1].name() == "v_cmpx_eq_u32")?;
        let Fields::Sop { dst: Some(Operand::Scalar { code, dwords: 1 }), src, .. } = &retry.fields else {
            return None;
        };
        holds(*code < 106 && matches!(src[..], [Operand::Scalar { code: from, dwords: 1 }] if from == *code))?;
        let (exec, waiting) = (Reg::S(EXEC), Reg::S(*code));
        let joined = |r| block.phis.iter().find(|phi| phi.reg == r);
        let (e, w) = (joined(exec)?, joined(waiting)?);
        // Within a pass.
        holds(ops[0].read(exec)? == e.value && ops[1].read(exec)? == e.value)?;
        holds(retry.read(waiting)? == w.value)?;
        holds(retry.read(exec)? == ops[access].read(exec)? && retry.read(exec)? == ops[1].write(exec)?)?;
        holds(exit.read(exec)? == retry.write(exec)?)?;
        // To the next.
        let back = block.preds.iter().position(|&p| p == b)?;
        holds(e.args[back] == retry.write(exec)? && w.args[back] == retry.write(waiting)?)?;
        // On entry.
        let entry = 1 - back;
        let at: Site = self.defs[w.args[entry].0 as usize]?;
        let copy = self.inst(at);
        holds(at.0 == block.preds[entry] && copy.name() == "s_mov_b32")?;
        holds(copy.read(exec)? == e.args[entry] && copy.write(waiting)? == w.args[entry])
    }
}
