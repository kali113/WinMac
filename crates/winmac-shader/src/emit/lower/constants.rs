//! Mac (`Mac::fast_constants`, `emit::Options::fast_constants`): the
//! constant buffers a program names in its descriptor tables, read as
//! constant buffers and not as raw buffers. In a file of its own so that
//! `lower.rs` stays under the asset policy's file size limit.
//!
//! A raw buffer is device memory to Metal's compiler, which may change
//! while the program runs. A constant buffer is constant memory, which the
//! compiler may read once for a whole draw or dispatch, before its threads
//! start. In small Metal programs on a virtual M1 it did that for unchecked
//! raw reads too, but not for many bounds-checked ones: there this form is
//! the one that stays fast. Apple's converter takes both from the same heap
//! entry (address and byte count).
//!
//! **Which reads.** `s_buffer_load_dword*` at a byte offset known now, a
//! multiple of 4 within the 64 KiB a constant buffer has, through a constant
//! buffer descriptor at a fixed place in a table ([`Lower::entry_address`]:
//! the same for every lane). Not a coherent (`glc`) read, and none of a
//! program that orders its device memory (`Lower::device_sync`: it may read
//! again what was written meanwhile). Every other read stays as it was.
//!
//! **The same values.** The host's constant buffer reads check no bounds;
//! the console's (and a checked raw read) give 0 for each dword past the
//! view's end, so for all of an empty view. So, with `bytes` the view's byte
//! count, asked of its raw view:
//!
//! * An empty view's entry has no address. The constant buffer is then taken
//!   from [`READABLE_VIEW`](super::super::READABLE_VIEW), whose memory is
//!   always there, never from the empty entry.
//! * A row (16 bytes) that starts past the end is read at row 0 instead. A
//!   row that starts inside ends in the same page, as constant buffers are
//!   16-byte aligned (`emit`, "Constant buffers in the heap").
//! * A dword that ends past the end is 0, whatever was read for it.
//!
//! No read leaves the memory of a view, and all of this is the same for
//! every thread, so it moves in front of the threads with the reads.

use std::cell::Cell;

use super::{Bin, Lower, Site};
use crate::emit::bitcode::{Attr, V, pred};
use crate::resource::Source;

#[cfg(test)]
mod tests;

/// The bytes a constant buffer has at most.
const CONSTANT_BYTES: u32 = 1 << 16;

thread_local! {
    /// Scalar loads in the translations this thread made since
    /// [`take_constant_loads`]: from constant buffers in tables, read as
    /// constant buffers and left as raw reads; and from buffers of the
    /// resource heap itself, of a kind nothing names, always raw reads.
    static LOADS: Cell<[u32; 3]> = const { Cell::new([0; 3]) };
}

pub(crate) fn take_constant_loads() -> [u32; 3] {
    LOADS.take()
}

fn count_load(which: usize) {
    let mut n = LOADS.get();
    n[which] += 1;
    LOADS.set(n);
}

/// Counts a scalar load from a buffer of the resource heap itself.
pub(super) fn count_heap_load() {
    count_load(2);
}

/// A constant buffer in a table, as [`Lower::constant_view`] makes it.
#[derive(Clone, Copy)]
pub(super) struct ConstantView {
    /// Its raw view, and its bytes as that view gives them.
    raw: V,
    bytes: V,
    /// The constant buffer, never one without memory.
    buffer: V,
}

impl Lower<'_> {
    /// The `count` dwords from byte `at` on of the constant buffer `src`
    /// names in a table, read as a constant buffer; `None` where that is not
    /// known to read what a raw read does (module notes), or without
    /// [`Mac::fast_constants`](super::Mac::fast_constants).
    pub(super) fn table_constant_dwords(
        &mut self,
        site: Site,
        src: &Source,
        at: V,
        count: u32,
        coherent: bool,
    ) -> Result<Option<Vec<V>>, &'static str> {
        let byte = self
            .s
            .m
            .int_value(at)
            .map(|x| x as u32)
            .filter(|b| b.is_multiple_of(4) && *b <= CONSTANT_BYTES - 4 * count);
        let fixed = matches!(src, Source::Loaded { load, .. } if self.entry_address(*load).is_some());
        let taken = byte.filter(|_| fixed && !coherent && !self.device_sync);
        count_load(usize::from(taken.is_none()));
        let Some(byte) = taken.filter(|_| self.x.mac.fast_constants) else {
            return Ok(None);
        };
        let view = self.constant_view(site, src)?;
        let c = self.cur;
        let mut row = None;
        let mut out = Vec::with_capacity(count as usize);
        for b in (byte..byte + 4 * count).step_by(4) {
            let r = match row {
                Some((r, x)) if r == b >> 4 => x,
                _ => {
                    let mut index = self.s.m.i32(b >> 4);
                    if b >> 4 != 0 {
                        let (start, first) = (self.s.m.i32(b & !15), self.s.m.i32(0));
                        let inside = self.s.m.cmp(c, pred::IUGT, view.bytes, start);
                        index = self.s.m.select(c, inside, index, first);
                    }
                    let args = [view.buffer, index];
                    self.s.op(c, "cbufferLoadLegacy.i32", Attr::ReadOnly, self.s.t.cbuf_ret, 59, &args)
                }
            };
            row = Some((b >> 4, r));
            let x = self.s.m.extract(c, r, b >> 2 & 3);
            let (last, zero) = (self.s.m.i32(b + 3), self.s.m.i32(0));
            let inside = self.s.m.cmp(c, pred::IUGT, view.bytes, last);
            let x = self.s.m.select(c, inside, x, zero);
            // The host works out what this dword is as it does a raw read's.
            self.s.m.checked_reads.insert(x, (view.raw, b));
            out.push(x);
        }
        Ok(Some(out))
    }

    /// The constant buffer `src` names, made once a program, in its entry
    /// block (its place in the table is fixed).
    fn constant_view(&mut self, site: Site, src: &Source) -> Result<ConstantView, &'static str> {
        let raw = self.handle(site, src, false, (11, 0))?;
        if let Some(view) = self.constant_views.iter().find(|v| v.raw == raw) {
            return Ok(*view);
        }
        let entry = self.s.entry;
        let i32t = self.s.t.i32;
        let sizes = self.s.m.named_struct("dx.types.Dimensions", vec![i32t; 4]);
        let level = self.s.m.undef(i32t);
        let size = self.s.op(entry, "getDimensions", Attr::ReadOnly, sizes, 72, &[raw, level]);
        let bytes = self.s.m.extract(entry, size, 0);
        let index = self.s.m.heap_handle_index(raw).ok_or("a constant buffer outside the heap")?;
        let (zero, readable) = (self.s.m.i32(0), self.s.m.i32(super::super::READABLE_VIEW));
        let empty = self.s.m.cmp(entry, pred::EQ, bytes, zero);
        let index = self.s.m.select(entry, empty, readable, index);
        let buffer = self.s.heap_handle(entry, index, false, false, (13, CONSTANT_BYTES));
        let view = ConstantView { raw, bytes, buffer };
        self.constant_views.push(view);
        Ok(view)
    }
}
