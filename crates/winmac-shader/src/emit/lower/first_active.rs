//! Mac (`Mac::first_active`, `emit::Options::first_active`,
//! `WINMAC_FIRST_ACTIVE_LANE=1`): `v_readfirstlane_b32` under a narrowed
//! EXEC.
//!
//! The console reads the first lane whose EXEC bit is set. The translation
//! uses the host's first lane that runs the block. They are the same lane
//! where a branch turned the others off; where the program narrows EXEC and
//! goes on without a branch, every lane still runs the block, each result
//! kept or dropped by its own EXEC bit, and the host's first lane may be one
//! the program has turned off.
//!
//! There the lane is taken from a ballot of EXEC made in the block that
//! writes it ([`Lower::exec_half_ballot`]): its lowest set bit. With no lane
//! left on it is the host's first lane, as without the switch (the console
//! reads lane 0).
//!
//! Only where the lanes are the console's one to one: a compute program of
//! 32-lane console waves on a host of 32-lane waves. A value the same in
//! every lane is read as before, since any lane holds it.

use super::Lower;
use crate::emit::bitcode::{Attr, V, pred};
use crate::gfx10::{Fields, Operand};
use crate::ir::{Inst, Reg};
use crate::native::StageIo;

impl Lower<'_> {
    /// `x` (the source of the first-lane read `inst`) in the first lane of
    /// `inst`'s EXEC; `None` where the host's first lane is to be read.
    pub(super) fn first_active_lane(&mut self, inst: &Inst, x: V) -> Option<V> {
        let native = self.x.native;
        if !self.x.mac.first_active
            || native.wave64
            || !self.x.host_wave32
            || !matches!(native.io, StageIo::Cs(_))
        {
            return None;
        }
        let b = self.cur_ir;
        let i = self.x.p.blocks[b].insts.iter().position(|q| std::ptr::eq(q, inst))?;
        self.x.st.guards[b][i]?;
        if let Fields::Valu(v) = &inst.fields
            && let Some(&Operand::Vector { reg, .. }) = v.src.first()
            && inst.read(Reg::V(reg)).is_some_and(|x| self.alike.contains(&x))
        {
            return None;
        }
        let (on, _) = self.exec_half_ballot(inst)?;
        let c = self.cur;
        let zero = self.s.m.i32(0);
        let lowest = self.unary_bits(c, 32, on);
        let none = self.s.m.cmp(c, pred::EQ, on, zero);
        // (Lane 0 where none is on: its value is not used.)
        let lane = self.s.m.select(c, none, zero, lowest);
        let own = self.read_lane(x, lane);
        let first = self.s.op(c, "waveReadLaneFirst.i32", Attr::NoUnwind, self.s.t.i32, 118, &[x]);
        Some(self.s.m.select(c, none, first, own))
    }
}
