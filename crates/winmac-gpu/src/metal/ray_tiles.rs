//! mac: where the sorted lists of the ray-traced light's tiles go
//! (`WINMAC_RAY_TILE_SORT`, `crate::ray_tiles`): a few buffers of ours, each
//! with the pass's report, room for a copy of the title's list and a block
//! of descriptors past the title's in the view heap's twin.
//!
//! One is taken for each pass recorded and held by the segment that records
//! it, so it is given out again only once the GPU has run that segment (or
//! never will). That is also when its report is read.

use std::sync::Mutex;

use super::Handle;
use super::pages::Ours;
use crate::descriptor::metal::{Entry, MetalHeap};
use crate::ray_tiles::{Checked, REPORT, Report, TABLE};

/// Buffers made at most: a pass in every frame in flight and a few more.
const MOST: usize = 8;
/// Where the list starts in a buffer, after the report.
const LIST_AT: usize = 4096;

/// A buffer, and the typed views made of its list: format, words, handle,
/// resource id.
struct Slot {
    index: u32,
    memory: Ours,
    /// Bytes of the list it has room for.
    room: u64,
    views: Vec<(u64, u64, Handle, u64)>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        for v in &self.views {
            super::memory::bury_view(v.2);
        }
    }
}

struct Slots {
    idle: Vec<Slot>,
    made: usize,
}
static SLOTS: Mutex<Slots> = Mutex::new(Slots {
    idle: Vec::new(),
    made: 0,
});

fn slots() -> std::sync::MutexGuard<'static, Slots> {
    SLOTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// An idle buffer with room for `bytes`.
fn take(bytes: u64) -> Option<Slot> {
    let mut s = slots();
    // The one that has the room, else the last, made anew.
    let at = s
        .idle
        .iter()
        .position(|i| i.room >= bytes)
        .or_else(|| s.idle.len().checked_sub(1));
    let index = match at {
        Some(at) => {
            let slot = s.idle.swap_remove(at);
            if slot.room >= bytes {
                return Some(slot);
            }
            slot.index
        }
        None if s.made < MOST => {
            s.made += 1;
            s.made as u32 - 1
        }
        None => return None,
    };
    let room = bytes.next_multiple_of(1 << 16);
    match Ours::new(
        LIST_AT
            .checked_add(usize::try_from(room).ok()?)?
            .next_multiple_of(1 << 16),
    ) {
        Some(memory) => Some(Slot {
            index,
            memory,
            room,
            views: Vec::new(),
        }),
        None => {
            // Its place is lost: there is no memory for it.
            tracing::warn!(
                bytes,
                "ray tile lists (WINMAC_RAY_TILE_SORT): no memory for a copy of the lists"
            );
            None
        }
    }
}

impl Slot {
    /// The resource id of a typed view of the list's first `words` words in
    /// Metal format `format`.
    fn view(&mut self, format: u64, words: u64) -> Option<u64> {
        if let Some(v) = self.views.iter().find(|v| (v.0, v.1) == (format, words)) {
            return Some(v.3);
        }
        let v =
            super::metal()?.buffer_view(self.memory.handle(), LIST_AT as u64, words, format, 4)?;
        // The title has one list; a second size or format is a new one.
        for old in self.views.drain(..) {
            super::memory::bury_view(old.2);
        }
        self.views.push((format, words, v.handle, v.resource_id));
        Some(v.resource_id)
    }

    fn word(&self, at: usize) -> *mut u32 {
        // SAFETY: the callers stay inside the buffer.
        unsafe { self.memory.at.cast::<u32>().add(at) }
    }
}

/// What a pass is recorded with ([`hold`]).
pub(crate) struct Plan {
    /// The GPU addresses of the sorted list and the report.
    pub(crate) list: u64,
    pub(crate) report: u64,
    /// The typed view of that list.
    pub(crate) view: u64,
    /// The first descriptor of the table's copy.
    pub(crate) block: u32,
}

/// A buffer in use by a recorded pass.
pub(crate) struct Held {
    slot: Option<Slot>,
    /// The twin that has the block, by address, the block and the first
    /// descriptor it copies.
    twin: usize,
    block: u32,
    first: u32,
    bytes: u64,
    view: u64,
    least: u32,
    /// Read the lists back, and these descriptors of the table's copy: the
    /// ones the first program uses, and what they were when recorded.
    check: Option<Vec<(u32, Entry, u32)>>,
    /// The list's place in the table.
    list: u32,
    /// The programs that read it.
    pub(crate) programs: u32,
}

/// Takes a buffer for a list of `bytes` in Metal format `format`, the
/// `list`th descriptor of the table that starts at descriptor `first` of heap
/// twin `twin`.
pub(crate) fn hold(
    twin: &MetalHeap,
    first: u32,
    bytes: u64,
    format: u64,
    list: u32,
    least: u32,
    check: Option<Vec<(u32, Entry, u32)>>,
) -> Result<(Held, Plan), &'static str> {
    let mut slot = take(bytes).ok_or("no buffer for the sorted lists is free")?;
    let block = twin.spare(slot.index, TABLE);
    let view = slot.view(format, bytes / 4);
    let gpu = slot.memory.gpu;
    let (Some(block), Some(view)) = (block, view) else {
        let why = if block.is_none() {
            "the view heap has no room for a copy of the table"
        } else {
            "no typed view of the sorted lists"
        };
        slots().idle.push(slot);
        return Err(why);
    };
    for i in 0..REPORT {
        // SAFETY: inside the buffer; no GPU work names it now.
        unsafe { slot.word(i).write_volatile(0) };
    }
    let plan = Plan {
        list: gpu + LIST_AT as u64,
        report: gpu,
        view,
        block,
    };
    let held = Held {
        slot: Some(slot),
        twin: std::ptr::from_ref(twin) as usize,
        block,
        first,
        bytes,
        view,
        least,
        check,
        list,
        programs: 0,
    };
    Ok((held, plan))
}

impl Held {
    /// What a check of the lists and of the table's copy says.
    fn verify(
        &self,
        slot: &Slot,
        r: &Report,
        twin: &MetalHeap,
        used: &[(u32, Entry, u32)],
    ) -> Checked {
        let words = (self.bytes / 4) as usize;
        // SAFETY: the list's words, inside the buffer; the GPU is done with it.
        let lists = unsafe { std::slice::from_raw_parts(slot.word(LIST_AT / 4), words) };
        if let Err(what) = crate::ray_tiles::verify(r, lists, self.least) {
            return Checked::Wrong(what);
        }
        let ours = Entry {
            gpu: slot.memory.gpu + LIST_AT as u64,
            view: self.view,
            metadata: self.bytes,
        };
        let mut checked = Checked::Right;
        for &(i, was, stride) in used {
            let copy = twin.peek((self.block + i) as usize);
            if i == self.list {
                if copy != Some((ours, stride)) {
                    return Checked::Wrong("its descriptor");
                }
            } else if copy != Some((was, stride)) && copy != twin.peek((self.first + i) as usize) {
                // The title may have written the slot between the recording and the pass, and again since.
                checked = Checked::Unsure;
            }
        }
        checked
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let Some(slot) = self.slot.take() else { return };
        // SAFETY: the report, inside the buffer.
        let report = Report::new(&std::array::from_fn(|i| unsafe {
            slot.word(i).read_volatile()
        }));
        // Without the heap there is nothing to compare the table's copy with, and no block to clear.
        if let Some(twin) = crate::descriptor::metal::live(self.twin) {
            let checked = self.check.as_ref().map_or(Checked::Not, |used| {
                self.verify(&slot, &report, &twin, used)
            });
            twin.clear_spare(self.block, TABLE);
            crate::ray_tiles::back(&report, checked, self.programs, self.least);
        }
        slots().idle.push(slot);
    }
}
