//! Mac: the sample of a texture's waterfall loop inside a sampler's (`resource::nested`), behind the lane's own
//! condition.
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use super::*;

impl Lower<'_> {
    /// Lowers the image instruction `inst` at (b, i) if it is such a sample: only the lanes its guard names run it,
    /// the others keep what its registers held. `None` for any other.
    pub(super) fn nested_image(&mut self, inst: &Inst, b: usize, i: usize) -> Option<Result<(), Why>> {
        if !self.x.res.waterfall.guarded.contains(&(b, i)) {
            return None;
        }
        match self.guard(b, i) {
            Ok(guard) => Some(self.behind(inst, b, i, guard?)),
            Err(why) => Some(Err(why)),
        }
    }

    fn behind(&mut self, inst: &Inst, b: usize, i: usize, guard: V) -> Result<(), Why> {
        let mut kept = Vec::with_capacity(inst.writes.len());
        for &(reg, _) in &inst.writes {
            // As `write_placed` keeps them.
            let old = inst.read(reg);
            let read = old.is_some_and(|v| self.read_phis.contains(&v));
            kept.push(match old.map(|v| self.i32_of(v)) {
                Some(Ok(v)) => v,
                _ => self.s.m.i32(0),
            });
            if let Some(v) = old.filter(|_| !read) {
                self.read_phis.remove(&v);
            }
        }
        let at = self.begin_guarded(Some(guard));
        self.image_op(inst, b, i, true)?;
        let mut values = Vec::with_capacity(kept.len());
        for (&(_, v), old) in inst.writes.iter().zip(kept) {
            values.push((self.i32_of(v)?, old));
        }
        let joined = self.end_guarded(at, &values);
        for (&(_, v), x) in inst.writes.iter().zip(joined) {
            self.floats.remove(&v);
            self.vals.insert(v, Val::I32(x));
        }
        Ok(())
    }
}
