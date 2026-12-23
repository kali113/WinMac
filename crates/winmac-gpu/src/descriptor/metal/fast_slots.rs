//! mac: `WINMAC_METAL_FAST_SLOTS=1` (off unless set): the slots of a view heap that are given a constant buffer view or a
//! raw or structured view of placed memory, written straight from the title's record, and those given a texture view
//! whose entry is kept, written from a thread's own copy of it.
//!
//! The title gives some 40,000 to 100,000 slots a frame a new view, most of them of these kinds, and each record names
//! its view whole (`super::inline`): what the slot takes is the record's address, the GPU address of the wrap it lies in,
//! and what every view of its shape has. The way every view goes ([`MetalHeap::sync_changed`]) keeps a 200 byte entry
//! per record and thread, hashes it, hashes its wrap once more for the segment's pins and again for the wrap's uses, and
//! took 0.4 to 0.6 us a slot in the city. Here a thread keeps the places of the title's pages it met ([`PagePlace`], good
//! until a wrap moves), the shapes' parts are worked out once for all threads ([`BufferShape`]), and a wrap's use of a
//! chunk of the heap is a bit ([`WrapUses`]).
//!
//! A texture view's entry is made and kept by the way every view goes ([`VIEW_CACHE`], [`PLACED_CACHE`]). A thread copies
//! those it meets ([`KeptTexture`]), so that a slot takes neither the shared caches' locks nor three references to a
//! texture it only shows once.
//!
//! What a slot holds afterwards is what the other way would have written. Everything else is left to that way: texture
//! views not kept yet and those of depth textures, typed buffer views, samplers, table records of buffers, slots a depth
//! texture, a typed view or a ray tracing structure hangs on or whose entry the GPU has yet to write, and ranges no one
//! buffer holds.

use super::*;
use std::cell::RefCell;
use std::sync::OnceLock;

/// `WINMAC_METAL_FAST_SLOTS=1`.
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_METAL_FAST_SLOTS");
        if on {
            tracing::info!("WINMAC_METAL_FAST_SLOTS=1: slots given a constant, raw or structured buffer view are written from their records");
        }
        on
    })
}

/// Rows of a heap's [`WrapUses`]: some three times the wraps and spans that live at once.
const USE_ROWS: usize = 1 << 16;
/// How many rows a wrap may take, the first free one of them.
const USE_PROBES: usize = 8;

/// Moves whenever a row of any heap's [`WrapUses`] was emptied, and when a heap goes: the threads' places
/// ([`PagePlace::uses`]) name rows, and are good only while it stands.
static ROWS_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Which chunks (`1 << WRAP_CHUNK_SHIFT` slots) of a heap may hold slots made from which wraps, a bit each: a row of
/// chunks per wrap. Written while `BUILDING` is held for reading, emptied while it is held for writing. A wrap that finds
/// all its rows taken is noted in [`USES`], as all are without the switch.
pub(super) struct WrapUses {
    /// The wrap each row belongs to (0: none).
    owners: Box<[AtomicU64]>,
    bits: Box<[AtomicU64]>,
    /// Words of a row.
    words: usize,
}

/// `n` zeroed words, their pages untouched (a heap's rows are 10 MB, of which few are used).
fn zeroed(n: usize) -> Box<[AtomicU64]> {
    let words = vec![0u64; n].into_boxed_slice();
    // SAFETY: an `AtomicU64` has the size, alignment and values of a `u64`.
    unsafe { Box::from_raw(Box::into_raw(words) as *mut [AtomicU64]) }
}

/// The rows wrap `wrap_id` may take: ids are given in turn, so the first is free unless a wrap 65,536 older lives.
#[inline]
fn rows_of(wrap_id: u64) -> impl Iterator<Item = usize> {
    (0..USE_PROBES as u64).map(move |k| match k {
        0 => wrap_id as usize & (USE_ROWS - 1),
        k => (wrap_id.wrapping_mul(0x9e37_79b9_7f4a_7c15 ^ k << 1) >> 48) as usize & (USE_ROWS - 1),
    })
}

impl WrapUses {
    /// The rows of a heap of `chunks` chunks; none (every wrap is noted elsewhere) unless `on`.
    pub(super) fn new(on: bool, chunks: usize) -> WrapUses {
        let words = chunks.div_ceil(64);
        let rows = if on && words != 0 { USE_ROWS } else { 0 };
        WrapUses { owners: zeroed(rows), bits: zeroed(rows * words), words }
    }

    fn row(&self, row: usize) -> &[AtomicU64] {
        &self.bits[row * self.words..(row + 1) * self.words]
    }

    /// The rows wrap `wrap_id` holds (more than one if a row before its own came free since).
    fn held(&self, wrap_id: u64) -> impl Iterator<Item = usize> {
        rows_of(wrap_id).filter(move |&row| {
            wrap_id != 0 && self.owners.get(row).is_some_and(|o| o.load(Ordering::Acquire) == wrap_id)
        })
    }

    /// A row of wrap `wrap_id`'s, taken for it if it has none; `None` where others hold all it may take.
    fn claim(&self, wrap_id: u64) -> Option<&[AtomicU64]> {
        if wrap_id == 0 || self.owners.is_empty() {
            return None;
        }
        rows_of(wrap_id)
            .find(|&row| {
                let owner = &self.owners[row];
                match owner.load(Ordering::Acquire) {
                    0 => match owner.compare_exchange(0, wrap_id, Ordering::AcqRel, Ordering::Acquire) {
                        Ok(_) => true,
                        Err(now) => now == wrap_id,
                    },
                    held => held == wrap_id,
                }
            })
            .map(|row| self.row(row))
    }

    /// Notes that chunk `chunk` holds a slot made from wrap `wrap_id`; false where the wrap has no row here.
    pub(super) fn note(&self, wrap_id: u64, chunk: u32) -> bool {
        let Some(row) = self.claim(wrap_id) else { return false };
        note_bit(&row[chunk as usize >> 6], chunk);
        true
    }

    /// Whether chunk `chunk` is noted for wrap `wrap_id`.
    pub(super) fn has(&self, wrap_id: u64, chunk: u32) -> bool {
        self.held(wrap_id).any(|row| self.row(row)[chunk as usize >> 6].load(Ordering::Relaxed) & 1u64 << (chunk & 63) != 0)
    }

    /// Whether any chunk is noted for wrap `wrap_id`.
    pub(super) fn any(&self, wrap_id: u64) -> bool {
        self.held(wrap_id).any(|row| self.row(row).iter().any(|w| w.load(Ordering::Relaxed) != 0))
    }

    /// Takes the chunks noted for wrap `wrap_id` out into `chunks`, and leaves its rows free: whether it had one. The
    /// caller holds `BUILDING` for writing.
    pub(super) fn take(&self, wrap_id: u64, chunks: &mut Vec<u32>) -> bool {
        let mut had = false;
        for row in self.held(wrap_id) {
            for (k, word) in self.row(row).iter().enumerate() {
                let mut bits = word.swap(0, Ordering::Relaxed);
                while bits != 0 {
                    chunks.push((k as u32) << 6 | bits.trailing_zeros());
                    bits &= bits - 1;
                }
            }
            self.owners[row].store(0, Ordering::Release);
            had = true;
        }
        if had {
            ROWS_EPOCH.fetch_add(1, Ordering::Release);
        }
        had
    }
}

/// A heap goes: the threads' places name rows of it, and another heap may come to be where it was.
pub(super) fn rows_gone() {
    ROWS_EPOCH.fetch_add(1, Ordering::Release);
}

#[inline]
fn note_bit(word: &AtomicU64, chunk: u32) {
    let bit = 1u64 << (chunk & 63);
    if word.load(Ordering::Relaxed) & bit == 0 {
        word.fetch_or(bit, Ordering::Relaxed);
    }
}

/// What a slot takes from the shape (`super::inline`) of a placed buffer view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BufferShape {
    /// Where the view's range starts, from the placed address, and its bytes.
    offset: u64,
    size: u64,
    /// The address its view address words hold, from the placed address, and their record count.
    named: u64,
    records: u32,
    /// Its dword of the view-stride table.
    stride: u32,
    /// The stand-in typed accesses go through.
    stand: u64,
    kind: ShapeKind,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ShapeKind {
    /// Not written here: a texture's.
    #[default]
    Texture,
    /// Nor this: a typed buffer view, or a view of a buffer that is none of these.
    Typed,
    /// A raw or structured buffer view.
    Buffer,
}

impl BufferShape {
    fn of(&(unordered, ref resource, ref rest): &super::super::inline::Shape) -> BufferShape {
        use super::super::host;
        if resource[0] != 1 {
            return BufferShape::default();
        }
        let words: [u32; 10] = std::array::from_fn(|k| rest[k]);
        // As the functions every view goes through give them, for a view placed at an address of no meaning.
        const AT: u64 = 0x12_3456_0000;
        let mut desc = [0u32; 16];
        desc[..10].copy_from_slice(&words);
        (desc[10], desc[11]) = (AT as u32, (AT >> 32) as u32);
        let view = View::Placed(unordered, *resource, desc);
        let addressed = host::address_words(Some(&view), crate::shader_cache::descriptor_as_data());
        let named = host::buffer_range(&view).map_or(0, |(at, _)| at.wrapping_sub(AT));
        let (offset, size) = buffer_range(&words, unordered, u64::from(resource[4]) | u64::from(resource[5]) << 32);
        let mut shape = BufferShape {
            offset,
            size,
            named,
            records: addressed[2],
            stride: host::view_stride(&view) | host::view_kind(&view),
            stand: stand_in(words[0]).unwrap_or(0),
            kind: ShapeKind::Buffer,
        };
        // A typed view has a format, and is neither raw nor structured ([`buffer_view`]).
        let layout = if unordered { 2 } else { 4 };
        let typed = words[0] != 0 && words[8] & 1 == 0 && words[layout + 3] == 0;
        if words[1] != 1 || typed || shape.words(AT) != addressed {
            shape.kind = ShapeKind::Typed;
        }
        shape
    }

    /// The view address words of a view of it placed at `address` ([`super::super::host::address_words`]).
    #[inline]
    fn words(&self, address: u64) -> [u32; 4] {
        let named = address.wrapping_add(self.named);
        [named as u32, (named >> 32) as u32 & 0xFFFF, self.records, 0]
    }

    /// Shape `id`'s, worked out the first time it is asked for; `None` for a number no shape has.
    #[inline]
    fn get(id: usize) -> Option<&'static BufferShape> {
        use super::super::inline::{SHAPES, shape_get};
        const SLAB: usize = 1 << 10;
        type Slab = Box<[OnceLock<BufferShape>]>;
        static SLABS: [OnceLock<Slab>; SHAPES / SLAB] = [const { OnceLock::new() }; SHAPES / SLAB];
        let slab = SLABS.get(id / SLAB)?;
        if let Some(shape) = slab.get().and_then(|s| s[id % SLAB].get()) {
            return Some(shape);
        }
        let shape = shape_get(id)?;
        let slab = slab.get_or_init(|| (0..SLAB).map(|_| OnceLock::new()).collect());
        Some(slab[id % SLAB].get_or_init(|| BufferShape::of(shape)))
    }
}

/// Where title memory is, kept by one of its 64 KiB pages.
#[derive(Clone, Copy)]
#[repr(C, align(64))]
struct PagePlace {
    /// The page and the epoch it was found in ([`page_key`]); 0 for none.
    key: u64,
    start: u64,
    end: u64,
    /// The GPU address less the title's.
    delta: u64,
    handle: Handle,
    wrap_id: u64,
    /// The wrap's row in the heap's [`WrapUses`].
    uses: *const AtomicU64,
    /// The pins that hold `handle` ([`crate::metal::memory::pins_serial`]).
    pins: u64,
}

const NO_PLACE: PagePlace =
    PagePlace { key: 0, start: 0, end: 0, delta: 0, handle: 0, wrap_id: 0, uses: std::ptr::null(), pins: 0 };

/// Page `page` in epoch `epoch`: title addresses have 47 bits, so a page's number has 31.
#[inline]
fn page_key(page: u64, epoch: u64) -> u64 {
    page | epoch << 31
}

/// The places a thread keeps for a heap.
struct Places {
    /// The heap whose [`WrapUses`] they name.
    heap: usize,
    /// Wraps (and spans, where they stand for their wraps): any range inside one is there.
    wraps: Box<[PagePlace]>,
    /// Ranges over several wraps: that range only, as each wrap it lies in is itself a place.
    runs: Box<[PagePlace]>,
}

const WRAPS: usize = 1024;
const RUNS: usize = 256;
/// How many heaps a thread keeps places for.
const HEAPS: usize = 4;

impl Places {
    fn new(heap: usize) -> Places {
        Places { heap, wraps: vec![NO_PLACE; WRAPS].into(), runs: vec![NO_PLACE; RUNS].into() }
    }

    /// The place of `[at, at + size)`, as [`crate::metal::memory::translate`] has it; `None` where no one buffer holds
    /// all of it, or its wrap has no row in `uses`.
    #[inline]
    fn of(&mut self, at: u64, size: u64, epoch: u64, uses: &WrapUses, pins: u64, found: &mut u64) -> Option<&mut PagePlace> {
        let page = at >> 16;
        let end = at.checked_add(size.max(1))?;
        let key = page_key(page, epoch);
        let hash = (page ^ page >> 10) as usize;
        let (wrap, run) = (hash & (WRAPS - 1), hash & (RUNS - 1));
        let p = &self.wraps[wrap];
        if p.key == key && at >= p.start && end <= p.end {
            return Some(&mut self.wraps[wrap]);
        }
        let p = &self.runs[run];
        if p.key == key && at == p.start && end == p.end {
            return Some(&mut self.runs[run]);
        }
        *found += 1;
        self.find(at, size, key, (wrap, run), uses, pins)
    }

    #[cold]
    #[inline(never)]
    fn find(&mut self, at: u64, size: u64, key: u64, (wrap, run): (usize, usize), uses: &WrapUses, pins: u64) -> Option<&mut PagePlace> {
        // Pins what it finds.
        let (p, whole) = crate::metal::memory::place_of(at, size)?;
        let row = uses.claim(p.wrap_id)?;
        let (start, end) = if whole { (at - p.wrap_offset, at + p.left as u64) } else { (at, at + size.max(1)) };
        let into = if whole { &mut self.wraps[wrap] } else { &mut self.runs[run] };
        *into = PagePlace { key, start, end, delta: p.gpu.wrapping_sub(at), handle: p.handle, wrap_id: p.wrap_id, uses: row.as_ptr(), pins };
        Some(into)
    }
}

/// The entry of a texture view as a thread keeps it ([`CachedMetalView`]).
struct KeptTexture {
    /// Its record (0: none).
    record: u64,
    /// [`super::super::views_forgot`] when it was last found among the shared ones: a table view may go, and its number to
    /// another.
    forgot: u64,
    entry: Entry,
    words: [u32; 4],
    null_view: u64,
    stride: u32,
    level: u8,
    /// Slots show `texture`: all but render targets are.
    shown: bool,
    /// None: a null view.
    texture: Option<Weak<crate::metal::texture::MetalTexture>>,
}

/// Texture entries a thread keeps, each at the one place its record has.
const KEPT: usize = 2048;

struct KeptTextures(Box<[Option<KeptTexture>]>);

impl KeptTextures {
    fn new() -> KeptTextures {
        KeptTextures((0..KEPT).map(|_| None).collect())
    }

    /// Where the entry of the texture view that `record` names is, if it is kept and slots may be written from it here.
    #[inline]
    fn of(&mut self, record: u64, forgot: u64, found: &mut u64) -> &mut Option<KeptTexture> {
        let at = (record ^ record >> 32).wrapping_mul(0x9e37_79b9_7f4a_7c15) as usize >> (64 - KEPT.trailing_zeros());
        let kept = &self.0[at];
        // A placed view's record says all of the view: it is good for as long as its texture is.
        let placed = super::super::inline::kind((record >> 32) as u32) != 0;
        if !kept.as_ref().is_some_and(|k| k.record == record && (placed || k.forgot == forgot)) {
            *found += 1;
            self.0[at] = Self::find(record, forgot);
        }
        &mut self.0[at]
    }

    #[cold]
    #[inline(never)]
    fn find(record: u64, forgot: u64) -> Option<KeptTexture> {
        with_kept_view(record as u32, (record >> 32) as u32, |c| {
            // As [`MetalHeap::write_cached_in_stripe`] would hang more on the slot for these.
            if c.sampler || c.depth.is_some() || c.wrap.is_some() || c.typed_view.is_some() {
                return None;
            }
            Some(KeptTexture {
                record,
                forgot,
                entry: c.entry,
                words: c.words,
                null_view: c.null_view,
                stride: c.stride_val,
                level: c.level,
                shown: c.texture.is_some(),
                texture: c.owner.clone(),
            })
        })
    }
}

/// Why a slot was left to the other way, for the log.
#[derive(Clone, Copy)]
enum Left {
    Table,
    Typed,
    Texture,
    Mip,
    Attached,
    NoPlace,
}
const LEFT_NAMES: [&str; 6] = [
    "table views not kept",
    "typed buffer views",
    "placed textures not kept",
    "views of mip handles",
    "slots with something attached",
    "ranges in no one buffer",
];

#[derive(Default)]
struct Counts {
    slots: u64,
    constants: u64,
    views: u64,
    cleared: u64,
    /// Slots of these that showed a texture.
    textures: u64,
    found: u64,
    /// Slots given a texture view from a thread's kept entry, and entries looked for among the shared ones.
    kept: u64,
    kept_found: u64,
    left: [u64; LEFT_NAMES.len()],
}

/// [`Counts`] of all threads since the last line, in its order.
static TOTALS: [AtomicU64; 7 + LEFT_NAMES.len()] = [const { AtomicU64::new(0) }; 7 + LEFT_NAMES.len()];

impl Counts {
    fn flush(&mut self) {
        let Counts { slots: _, constants, views, cleared, textures, found, kept, kept_found, left } = std::mem::take(self);
        VIEW_CACHE_HITS.fetch_add(kept, Ordering::Relaxed);
        for (total, n) in TOTALS.iter().zip([constants, views, cleared, textures, found, kept, kept_found].into_iter().chain(left)) {
            if n != 0 {
                total.fetch_add(n, Ordering::Relaxed);
            }
        }
    }
}

/// The line with the frame summary.
pub(crate) fn log(frames: f64) {
    if !on() {
        return;
    }
    let n: Vec<f64> = TOTALS.iter().map(|n| n.swap(0, Ordering::Relaxed) as f64 / frames.max(1.0)).collect();
    let left: Vec<String> = LEFT_NAMES.iter().zip(&n[7..]).map(|(name, n)| format!("{name} {n:.0}")).collect();
    tracing::info!(
        "metal fast slots, a frame: {:.0} constant and {:.0} buffer views written from their records, {:.0} slots cleared ({:.0} of all these showed a texture), {:.0} places looked up; {:.0} texture views written from a thread's kept entry, {:.0} entries looked up; left to the other way: {}",
        n[0],
        n[1],
        n[2],
        n[3],
        n[4],
        n[5],
        n[6],
        left.join(", ")
    );
}

type Textures = Vec<Arc<crate::metal::texture::MetalTexture>>;

#[derive(Default)]
struct Thread {
    places: Vec<Places>,
    /// The one of `places` used last, and the one replaced next.
    last: usize,
    next: usize,
    kept: Option<KeptTextures>,
    counts: Counts,
    /// Textures slots stopped showing: let go once no lock is held.
    drops: Textures,
}

thread_local! {
    static THREAD: RefCell<Thread> = RefCell::default();
}

impl Thread {
    fn places(&mut self, heap: usize) -> usize {
        if self.places.get(self.last).is_none_or(|p| p.heap != heap) {
            self.last = self.places.iter().position(|p| p.heap == heap).unwrap_or_else(|| {
                if self.places.len() < HEAPS {
                    self.places.push(Places::new(heap));
                    return self.places.len() - 1;
                }
                let at = self.next;
                self.next = (at + 1) % HEAPS;
                self.places[at] = Places::new(heap);
                at
            });
        }
        self.last
    }
}

/// Writes a slot's entry, address words and stride: [`MetalHeap::set_slot`] for a slot the GPU has no write to do for.
struct Out {
    entries: *mut Entry,
    addresses: *mut [u32; 4],
    strides: *mut u32,
}

impl Out {
    /// # Safety
    /// `i` is a slot of the heap, and its stripe's lock is held.
    #[inline]
    unsafe fn write(&self, i: usize, entry: Entry, words: [u32; 4], stride: u32) {
        // SAFETY: inside the heap's entries, addresses (16 bytes a slot) and strides (a dword a slot).
        unsafe {
            write_entry(self.entries.add(i), entry);
            if !self.addresses.is_null() {
                self.addresses.add(i).write(words);
            }
            if !self.strides.is_null() {
                self.strides.add(i).write_volatile(stride);
            }
        }
    }
}

/// What a record has its slot take, but for where its memory is.
struct Made {
    address: u64,
    size: u64,
    words: [u32; 4],
    stride: u32,
    stand: u64,
}

impl MetalHeap {
    /// Writes the slots of `slots` (each with its record's address) it can, and moves those it leaves to the front, in
    /// their order: how many they are. The caller has them written the other way.
    #[inline]
    pub(super) fn fast_slots(&self, slots: &mut [(u32, u64)]) -> usize {
        if !self.fast || slots.is_empty() {
            return slots.len();
        }
        let (left, mut drops) = THREAD.with(|t| match t.try_borrow_mut() {
            Ok(mut t) => (self.fast_slots_of(&mut t, slots), std::mem::take(&mut t.drops)),
            Err(_) => (slots.len(), Textures::new()),
        });
        if drops.capacity() != 0 {
            recycle(&mut drops);
            THREAD.with(|t| {
                if let Ok(mut t) = t.try_borrow_mut() {
                    t.drops = drops;
                }
            });
        }
        left
    }

    /// Slot `index` takes the texture of `kept`, a view's entry, in place of the one it shows (`had`): what
    /// [`MetalHeap::write_cached_in_stripe`] does for one, with the slot's entry left to the caller. Whether it did: not
    /// where the texture is gone or evicted. The slot's stripe is locked.
    #[inline]
    fn show_kept(&self, kept: &KeptTexture, index: u32, had: bool, frame: u64, drops: &mut Textures) -> bool {
        use crate::metal::texture::{add_slot, note_slot_level, remove_slot};
        let level = &self.slot_levels[index as usize];
        let old = if had { self.slot_textures.get(index) } else { None };
        if let Some(old) = &old
            && kept.shown
            && kept.texture.as_ref().is_some_and(|t| t.as_ptr() == Arc::as_ptr(old))
        {
            // The slot's own reference keeps it.
            if old.is_evicted() {
                return false;
            }
            old.touch(frame);
            let was = level.load(Ordering::Relaxed);
            if was != kept.level {
                note_slot_level(old, was, false);
                note_slot_level(old, kept.level, true);
                level.store(kept.level, Ordering::Relaxed);
            }
            return true;
        }
        let new = match &kept.texture {
            Some(t) => {
                let Some(t) = t.upgrade().filter(|t| !t.is_evicted()) else { return false };
                t.touch(frame);
                Some(t)
            }
            None => None,
        };
        if let Some(old) = &old {
            note_slot_level(old, level.load(Ordering::Relaxed), false);
        }
        match new {
            Some(t) if kept.shown => {
                note_slot_level(&t, kept.level, true);
                level.store(kept.level, Ordering::Relaxed);
                add_slot(&t);
                self.slot_textures.set(index, Some(t))
            }
            new => {
                // A render target's reference may be the last: let go with the rest.
                drops.extend(new);
                if had { self.slot_textures.set(index, None) } else { None }
            }
        }
        .into_iter()
        .for_each(|old| {
            remove_slot(&old);
            drops.push(old);
        });
        true
    }

    fn fast_slots_of(&self, t: &mut Thread, slots: &mut [(u32, u64)]) -> usize {
        use super::super::inline;
        let places = t.places(self as *const MetalHeap as usize);
        let Thread { places: all, kept, counts, drops, .. } = t;
        let places = &mut all[places];
        // `WINMAC_METAL_LATE_ENTRIES`: a slot that newly shows a texture may have to wait for its upload.
        let mut kept = (!late_entries()).then(|| kept.get_or_insert_with(KeptTextures::new));
        let (forgot, frame) = (super::super::views_forgot(), crate::frame::current());
        // Held to the end: a wrap that goes waits, and then finds every slot made from it noted.
        let _building = crate::metal::memory::BUILDING.read().unwrap_or_else(|e| e.into_inner());
        let epoch = crate::metal::memory::move_epoch().wrapping_add(ROWS_EPOCH.load(Ordering::Acquire));
        let pins = crate::metal::memory::pins_serial();
        let out = Out {
            entries: self.entries,
            addresses: self.memory.as_ref().map_or(std::ptr::null_mut(), |(_, a, _)| a.at.cast()),
            strides: self.strides.as_ref().map_or(std::ptr::null_mut(), |s| s.at.cast()),
        };
        let stand = stand_in(0).unwrap_or(0);
        counts.slots += slots.len() as u64;
        let (mut left, mut at) = (0usize, 0usize);
        while at < slots.len() {
            let sid = (slots[at].0 as usize >> 8) & (SLOT_LOCKS - 1);
            let _stripe = self.slot_locks[sid].lock().unwrap_or_else(|e| e.into_inner());
            // The slots of the 64 from `group * 64` that show a texture, and those left alone for what else is there:
            // set and cleared under this lock, but for the GPU's writes, which are only taken away.
            let (mut group, mut textures, mut attached) = (usize::MAX, 0u64, 0u64);
            while at < slots.len() {
                let (index, handle) = slots[at];
                let i = index as usize;
                if (i >> 8) & (SLOT_LOCKS - 1) != sid {
                    break;
                }
                at += 1;
                if i >= self.count as usize {
                    continue;
                }
                // Read under the stripe's lock, so that a slower thread cannot write an older record over a newer one.
                // SAFETY: the caller verified the memory holding the record is mapped.
                let [tag, lo, generation] = unsafe { (handle as *const [u32; 3]).read_unaligned() };
                let record = u64::from(generation) << 32 | u64::from(lo);
                let slot_key = &self.keys[i];
                let current = slot_key.load(Ordering::Acquire);
                let viewed = tag == VIEW_TAG && record != 0;
                if current == if viewed { record } else { 0 } {
                    continue;
                }
                if i >> 6 != group {
                    group = i >> 6;
                    textures = self.tex_bits[group].load(Ordering::Acquire);
                    let others = [
                        &self.depth_bits,
                        &self.texback_bits,
                        &self.typed_bits,
                        &self.structure_bits,
                        &self.late_bits,
                        &self.deferred_forget_bits,
                    ];
                    attached = others.iter().fold(0, |all, bits| all | bits[group].load(Ordering::Acquire));
                }
                let bit = 1u64 << (i & 63);
                let made = if attached & bit != 0 || self.slot_shadows.get(i).is_some_and(|s| s.load(Ordering::Relaxed) != 0) {
                    Err(Left::Attached)
                } else if !viewed {
                    Ok(None)
                } else {
                    match inline::kind(generation) {
                        inline::CONSTANT => {
                            let (address, size) = inline::constant_parts(lo, generation);
                            Ok(Some(Made { address, size: u64::from(size), words: [0; 4], stride: 4, stand }))
                        }
                        inline::PLACED => {
                            let (address, shape) = inline::placed_parts(lo, generation);
                            match BufferShape::get(shape) {
                                Some(s) if s.kind == ShapeKind::Buffer => Ok(Some(Made {
                                    address: address.wrapping_add(s.offset),
                                    size: s.size,
                                    words: s.words(address),
                                    stride: s.stride,
                                    stand: s.stand,
                                })),
                                Some(s) if s.kind == ShapeKind::Typed => Err(Left::Typed),
                                _ => Err(Left::Texture),
                            }
                        }
                        inline::MIP => Err(Left::Mip),
                        _ => Err(Left::Table),
                    }
                };
                let written = made.and_then(|made| {
                    let Some(m) = made else {
                        return Ok((unwritten(false), 0, 0, [0; 4], 0));
                    };
                    let p = places.of(m.address, m.size, epoch, &self.uses, pins, &mut counts.found).ok_or(Left::NoPlace)?;
                    if pins != p.pins {
                        crate::metal::memory::pin(p.handle);
                        p.pins = pins;
                    }
                    // Shaders may reach it at computed addresses too.
                    pages::name_holding(m.address, m.size);
                    // SAFETY: the row of the wrap ([`Places::find`]), good in this epoch; it has a bit for every chunk.
                    note_bit(unsafe { &*p.uses.add(i >> (WRAP_CHUNK_SHIFT + 6)) }, (i >> WRAP_CHUNK_SHIFT) as u32);
                    let entry = Entry { gpu: m.address.wrapping_add(p.delta), view: m.stand, metadata: m.size.min(u64::from(u32::MAX)) };
                    Ok((entry, m.stand, p.wrap_id, m.words, m.stride))
                });
                let shown = match (&written, &mut kept) {
                    (Err(Left::Table | Left::Texture), Some(kept)) => {
                        let kept = kept.of(record, forgot, &mut counts.kept_found);
                        if kept.as_ref().is_some_and(|k| !self.show_kept(k, index, textures & bit != 0, frame, drops)) {
                            // Its texture is gone: the other way makes another entry.
                            *kept = None;
                        }
                        kept.as_ref()
                    }
                    _ => None,
                };
                let (entry, null_view, wrap_id, words, stride) = match (written, &shown) {
                    (_, Some(k)) => (k.entry, k.null_view, 0, k.words, k.stride),
                    (Ok(written), _) => written,
                    (Err(why), _) => {
                        counts.left[why as usize] += 1;
                        slots.swap(left, at - 1);
                        left += 1;
                        continue;
                    }
                };
                if let Some(k) = shown {
                    counts.kept += 1;
                    // The bits of 64 slots are written under one stripe's lock, held.
                    let now = if k.shown { textures | bit } else { textures & !bit };
                    if now != textures {
                        textures = now;
                        self.tex_bits[group].store(now, Ordering::Release);
                    }
                } else {
                    match (viewed, inline::kind(generation)) {
                        (false, _) => counts.cleared += 1,
                        (_, inline::CONSTANT) => counts.constants += 1,
                        _ => counts.views += 1,
                    }
                    if textures & bit != 0 {
                        counts.textures += 1;
                        textures &= !bit;
                        self.tex_bits[group].store(textures, Ordering::Release);
                        if let Some(old) = self.slot_textures.set(index, None) {
                            crate::metal::texture::note_slot_level(&old, self.slot_levels[i].load(Ordering::Relaxed), false);
                            crate::metal::texture::remove_slot(&old);
                            drops.push(old);
                        }
                    }
                }
                self.slot_nulls[i].store(null_view, Ordering::Relaxed);
                self.slot_wraps[i].store(wrap_id, Ordering::Relaxed);
                if let Some(ident) = self.slot_mip_idents.get(i) {
                    ident.store(0, Ordering::Relaxed);
                }
                // SAFETY: a slot of ours, its stripe's lock held.
                unsafe { out.write(i, entry, words, stride) };
                slot_key.store(if viewed { record } else { 0 }, Ordering::Release);
            }
        }
        if counts.slots >= 4096 {
            counts.flush();
        }
        left
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metal::memory;

    const PAGE: u64 = 1 << 16;

    /// Memory of ours in place of the title's, let go at the end. The page before it and the four after are ours too and
    /// never wrapped: a view may start or end there. All of it is one title buffer, so that no page is named for the run
    /// ([`pages::name_holding`]) and other tests find none of theirs named.
    struct Memory(u64, u64);

    impl Memory {
        fn new(bytes: u64) -> Memory {
            let bytes = bytes + 5 * PAGE;
            // SAFETY: a fresh allocation of ours.
            let at = unsafe { VirtualAlloc(std::ptr::null(), bytes as usize, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as u64;
            assert_ne!(at, 0);
            pages::name_buffer(at, bytes);
            Memory(at + PAGE, bytes)
        }

        fn wrap(&self, first: u64, pages: u64) {
            memory::wrap((self.0 + first * PAGE) as usize, (pages * PAGE) as usize);
        }

        fn unwrap(&self, first: u64, pages: u64) {
            memory::unwrap((self.0 + first * PAGE) as usize, (pages * PAGE) as usize);
        }
    }

    impl Drop for Memory {
        fn drop(&mut self) {
            pages::buffer_released(self.0 - PAGE, self.1);
            // SAFETY: ours, no longer wrapped or used.
            unsafe { VirtualFree((self.0 - PAGE) as *mut _, 0, MEM_RELEASE) };
        }
    }

    struct Random(u64);

    impl Random {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) % n
        }
    }

    type Record = [u32; 8];
    const STEP: u64 = size_of::<Record>() as u64;

    /// A record of a view the title may write, of `pages` pages at `base`.
    fn record(r: &mut Random, base: u64, pages: u64) -> Record {
        let mut out = [0u32; 8];
        let bytes = pages * PAGE;
        let address = base + r.below(bytes / 256) * 256;
        let view = match r.below(24) {
            // Never written, or no record of ours.
            0 => return out,
            1 => return [7, r.below(100) as u32, 1, 0, 0, 0, 0, 0],
            // A view no longer there.
            2 => return [VIEW_TAG, 0x00ff_0000 + r.below(50) as u32, 9, 0, 0, 0, 0, 0],
            3 => View::Constant([0, base - PAGE, base + bytes + 512][r.below(3) as usize], 256),
            // A ray tracing structure's, or none at all.
            4 => {
                let (mut desc, place) = ([0u32; 10], if r.below(4) == 0 { 0 } else { address });
                (desc[1], desc[2], desc[4], desc[5]) = (11, 0x1688, place as u32, (place >> 32) as u32);
                View::Shader(0, Some(desc))
            }
            5..=9 => View::Constant(address, [0u32, 16, 256, 4096, 65536, 0x20000][r.below(6) as usize]),
            20.. => {
                // A texture of 64 by 64 texels, or its second level: a render target on every fourth page, or none at all.
                let mut resource = [0u32; 14];
                (resource[0], resource[4], resource[6], resource[7], resource[8], resource[9]) = (3, 64, 64, 1 | 2 << 16, 28, 1);
                let page = r.below(pages);
                resource[12] = u32::from(page % 4 == 3);
                let place = if r.below(9) == 0 { 0 } else { base + page * PAGE };
                let mut desc = [0u32; 16];
                desc[..6].copy_from_slice(&[28, 4, 0x1688, 0, r.below(2) as u32, 1]);
                (desc[10], desc[11]) = (place as u32, (place >> 32) as u32);
                let view = View::Placed(false, resource, desc);
                // Some as a table's, of the title's texture there.
                if r.below(3) == 0
                    && let Some(view) = super::super::super::host::placed_texture(&view)
                {
                    super::super::super::record_entry(out.as_mut_ptr() as u64, view);
                    return out;
                }
                view
            }
            k => {
                let unordered = r.below(3) == 0;
                let mut resource = [0u32; 14];
                (resource[0], resource[4]) = (1, [4096u32, 65536, 3 << 16][r.below(3) as usize]);
                let stride = [4u32, 12, 16, 64][r.below(4) as usize];
                // Raw, structured (one with a format, as the console keeps them), typed (float, integers, none).
                let (format, stride, flags) = match k {
                    10..=12 => (39, 0, 1),
                    13..=16 => ([0u32, 28][r.below(2) as usize], stride, 0),
                    _ => ([41u32, 42, 43, 0, 6][r.below(5) as usize], 0, 0),
                };
                let (first, count) = (r.below(40) as u32 * 4, [16u32, 1024, 70000][r.below(3) as usize]);
                let mut desc = [0u32; 16];
                desc[..10].copy_from_slice(&if unordered {
                    [format, 1, first, 0, count, stride, 0, 0, flags, 0]
                } else {
                    [format, 1, 0x1688, 0, first, 0, count, stride, flags, 0]
                });
                (desc[10], desc[11]) = (address as u32, (address >> 32) as u32);
                View::Placed(unordered, resource, desc)
            }
        };
        match super::super::super::inline::words(&view, true) {
            Some([i, generation]) => out[..3].copy_from_slice(&[VIEW_TAG, i, generation]),
            None => super::super::super::record_entry(out.as_mut_ptr() as u64, view),
        }
        out
    }

    /// What slot `i` holds, all of it but for its wrap.
    #[derive(Debug, PartialEq)]
    struct Held {
        key: u64,
        entry: Entry,
        words: [u32; 4],
        stride: u32,
        null: u64,
        /// Its texture's address, and the level it shows.
        texture: Option<(usize, u8)>,
        /// The title's address of the ray tracing structure it shows: such a slot is written again when that is built.
        structure: Option<u64>,
    }

    fn held(h: &MetalHeap, i: usize) -> Held {
        let _stripe = h.slot_locks[(i >> 8) & (SLOT_LOCKS - 1)].lock().unwrap();
        let texture = h.slot_textures.get(i as u32).map(|t| Arc::as_ptr(&t) as usize);
        assert_eq!(texture.is_some(), h.tex_bits[i >> 6].load(Ordering::Relaxed) >> (i & 63) & 1 != 0);
        // SAFETY: a slot of the heap's, and nothing writes it meanwhile.
        unsafe {
            Held {
                key: h.keys[i].load(Ordering::Acquire),
                entry: h.entries.add(i).read(),
                words: h.memory.as_ref().map_or([0; 4], |(_, a, _)| a.at.cast::<[u32; 4]>().add(i).read()),
                stride: h.strides.as_ref().map_or(0, |s| s.at.cast::<u32>().add(i).read()),
                null: h.slot_nulls[i].load(Ordering::Relaxed),
                texture: texture.map(|t| (t, h.slot_levels[i].load(Ordering::Relaxed))),
                structure: h.structure_slots.read().unwrap().get(&(i as u32)).map(|s| s.0),
            }
        }
    }

    /// Whether slot `i`'s chunk is noted for wrap `wrap`: its slots are found when it goes.
    fn noted(h: &MetalHeap, i: usize, wrap: u64) -> bool {
        let chunk = (i >> WRAP_CHUNK_SHIFT) as u32;
        let uses = use_shard(wrap).lock().unwrap();
        let used = uses.as_ref().and_then(|u| u.get(&wrap)).is_some_and(|u| u.contains(&(h as *const MetalHeap as usize, chunk)));
        used || h.uses.has(wrap, chunk)
    }

    /// Every texture the heaps' slots show counts them all, and no others.
    fn textures_count_their_slots(heaps: &[&MetalHeap]) -> usize {
        let mut shown: HashMap<usize, (Arc<crate::metal::texture::MetalTexture>, usize, [u32; 4])> = HashMap::new();
        for h in heaps {
            for i in 0..h.count {
                let _stripe = h.slot_locks[(i as usize >> 8) & (SLOT_LOCKS - 1)].lock().unwrap();
                if let Some(t) = h.slot_textures.get(i) {
                    let n = shown.entry(Arc::as_ptr(&t) as usize).or_insert_with(|| (Arc::clone(&t), 0, [0; 4]));
                    n.1 += 1;
                    n.2[usize::from(h.slot_levels[i as usize].load(Ordering::Relaxed).min(3))] += 1;
                }
            }
        }
        for (t, slots, levels) in shown.values() {
            assert_eq!(t.slots_showing(), (*slots, *levels));
        }
        shown.len()
    }

    /// Each slot's key, and whether something hangs on the slot: the way of every view writes it next.
    fn state(h: &MetalHeap) -> Vec<(u64, bool)> {
        let bits = [&h.depth_bits, &h.texback_bits, &h.typed_bits, &h.structure_bits, &h.late_bits, &h.deferred_forget_bits];
        let attached = |i: usize| bits.iter().any(|b| b[i >> 6].load(Ordering::Relaxed) >> (i & 63) & 1 != 0);
        let shadow = |i: usize| h.slot_shadows.get(i).is_some_and(|s| s.load(Ordering::Relaxed) != 0);
        (0..h.count as usize).map(|i| (h.keys[i].load(Ordering::Relaxed), attached(i) || shadow(i))).collect()
    }

    /// Whether the view of slot key `key` is not one written the fast way.
    fn left(key: u64) -> bool {
        use super::super::super::inline;
        let (lo, generation) = (key as u32, (key >> 32) as u32);
        match inline::kind(generation) {
            inline::PLACED => {
                BufferShape::get(inline::placed_parts(lo, generation).1).is_none_or(|s| s.kind != ShapeKind::Buffer)
            }
            kind => key != 0 && kind != inline::CONSTANT,
        }
    }

    /// Takes in which slots of `h` the way of every view wrote since `was`.
    fn note_other(other: &mut [bool], was: &[(u64, bool)], h: &MetalHeap) {
        for (other, (was, now)) in other.iter_mut().zip(was.iter().zip(state(h))) {
            if was.0 != now.0 {
                *other = was.1 || left(now.0);
            }
        }
    }

    /// Slots both ways wrote one by one, of the same memory at different GPU addresses. None unless other tests ran.
    static OTHER_SPANS: AtomicU64 = AtomicU64::new(0);

    /// The slots both heaps hold are the same. Slots of `other` were written by a batch of the way of every view, which
    /// may give a view a span's address where its wrap's would do (after a view that needed the span): the same memory
    /// all the same.
    fn same(slow: &MetalHeap, fast: &MetalHeap, records: &[Record], other: &[bool], when: &str) {
        for i in 0..records.len() {
            let (mut a, mut b) = (held(slow, i), held(fast, i));
            let mut wraps = [slow, fast].map(|h| h.slot_wraps[i].load(Ordering::Relaxed));
            if wraps[1] != 0 {
                assert!(noted(fast, i, wraps[1]), "{when}: the wrap of slot {i} is noted");
            }
            if other[i] && (a.key == FORGOTTEN_KEY) != (b.key == FORGOTTEN_KEY) {
                // The span went with another of its wraps, or the wrap alone did.
                continue;
            }
            // Which of the spans over a range over several wraps a view gets is a matter of which there were: other
            // tests' memory coming and going can change that between the two heaps.
            let spans = a.entry.gpu != b.entry.gpu;
            if (other[i] || spans) && wraps[0] != 0 && wraps[1] != 0 {
                if !other[i] {
                    OTHER_SPANS.fetch_add(1, Ordering::Relaxed);
                }
                let title = |gpu| memory::title_address_of(gpu, &(0..u64::MAX)).expect("in a wrap");
                (a.entry.gpu, b.entry.gpu) = (title(a.entry.gpu), title(b.entry.gpu));
                if left(b.key) {
                    // Typed views, each of the buffer it is in.
                    assert_eq!(a.entry.view == 0, b.entry.view == 0);
                    (a.entry.view, b.entry.view) = (0, 0);
                }
                wraps[0] = wraps[1];
            }
            assert_eq!(a, b, "{when}: slot {i} of record {:x?}", records[i]);
            assert_eq!(wraps[0], wraps[1], "{when}: the wrap of slot {i}");
        }
    }

    /// Whatever the title writes and however its memory comes and goes, the slots are what the way of every view makes.
    #[test]
    fn every_slot_is_as_the_other_way_writes_it() {
        const SLOTS: u32 = 3000;
        const PAGES: u64 = 24;
        let Some(slow) = MetalHeap::with(false, SLOTS, false) else {
            println!("SKIPPED every_slot_is_as_the_other_way_writes_it: no Metal bridge");
            return;
        };
        let _alone = SHADOW_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let fast = MetalHeap::with(false, SLOTS, true).unwrap();
        let ahead = MetalHeap::with(false, SLOTS, false).unwrap();
        assert!(fast.fast && !slow.fast);
        // Made once in a run, by whichever test needs it first: what views of no structure show from then on.
        crate::metal::rt::empty_header();
        let memory = Memory::new((PAGES + 2) * PAGE);
        // Pages wrapped alone, a longer wrap, a gap, and a wrap beyond it.
        let wraps = [(0u64, 1u64), (1, 1), (2, 3), (5, 8), (16, 8)];
        wraps.iter().for_each(|&(first, pages)| memory.wrap(first, pages));
        // A wrap moves, of a page no view waits for: what threads keep is no longer good.
        let moved = || (memory.wrap(PAGES + 1, 1), memory.unwrap(PAGES + 1, 1)).1;
        let mut r = Random(0x1234_5678_9abc_def1);
        let mut records = vec![[0u32; 8]; SLOTS as usize];
        let start = records.as_ptr() as u64;
        let at = |i: u32| start + u64::from(i) * STEP;
        let before = TOTALS.each_ref().map(|n| n.load(Ordering::Relaxed));
        let mut other = vec![false; SLOTS as usize];
        let (mut textures, mut gone) = (0, 0);
        for round in 0..60u32 {
            for _ in 0..[40, 900][round as usize % 2] {
                let i = r.below(u64::from(SLOTS)) as usize;
                // Some are copies of one written before, of a view that may be gone.
                records[i] = match r.below(5) {
                    0 => records[r.below(u64::from(SLOTS)) as usize],
                    _ => record(&mut r, memory.0, PAGES),
                };
                // Titles copy descriptors in runs.
                if r.below(4) == 0 {
                    let n = r.below(20) as usize;
                    let copied = records[i];
                    records[i..(i + n).min(SLOTS as usize)].fill(copied);
                }
            }
            // Every span the views need is made first: which of several a view finds depends on those there are.
            moved();
            (0..SLOTS).for_each(|i| ahead.mirror(i, at(i)));
            moved();
            let was = state(&fast);
            let (_, pins) = memory::collecting(|| match round % 3 {
                0 => fast.sync_ranges(&[(0, 700), (700, 1500), (1501, SLOTS + 9)], start, STEP),
                1 => {
                    let mut slots: Vec<(u32, u64)> = (0..SLOTS).map(|i| (i, at(i))).collect();
                    (0..slots.len()).for_each(|i| slots.swap(i, r.below(u64::from(SLOTS)) as usize));
                    slots.extend_from_within(..100);
                    slots.chunks_mut(37).for_each(|s| {
                        let mut named: Vec<u32> = s.iter().map(|s| s.0).collect();
                        fast.sync_indices(s);
                        // The recorder looks at the slots it named afterwards.
                        let mut left: Vec<u32> = s.iter().map(|s| s.0).collect();
                        for list in [&mut named, &mut left] {
                            list.sort_unstable();
                            list.dedup();
                        }
                        assert_eq!(named, left);
                    });
                }
                _ => (0..SLOTS).for_each(|i| fast.mirror(i, at(i))),
            });
            if round % 3 == 0 {
                (1500..1501).for_each(|i| fast.mirror(i, at(i)));
            }
            // One by one: a batch may answer from a span it met before, `translate` alone does not.
            moved();
            let (_, theirs) = memory::collecting(|| (0..SLOTS).for_each(|i| slow.mirror(i, at(i))));
            note_other(&mut other, &was, &fast);
            same(&slow, &fast, &records, &other, &format!("round {round}"));
            textures += textures_count_their_slots(&[&slow, &fast, &ahead]);
            assert!(round % 3 == 0 || pins.hold_all_of(&theirs), "round {round}: what the slots name is pinned");
            assert_eq!(pins.had_miss, theirs.had_miss, "round {round}: a view of memory not wrapped is noted");
            drop((pins, theirs));
            if round % 4 == 1 {
                // Textures go, and the title's table views of some: what was kept of them is not shown again.
                (0..PAGES / 3).for_each(|_| crate::metal::texture::forget_at(memory.0 + r.below(PAGES) * PAGE));
                for _ in 0..200 {
                    let [tag, i, generation, ..] = records[r.below(u64::from(SLOTS)) as usize];
                    let table = tag == VIEW_TAG && super::super::super::inline::kind(generation) == 0;
                    if let Some(view) = table.then(|| view_at(i, generation)).flatten() {
                        for resource in view.resources().into_iter().filter(|&r| r != 0) {
                            super::super::super::forget(resource);
                            gone += 1;
                        }
                    }
                }
            }
            if round % 5 == 4 {
                // Memory goes: the same slots are forgotten, and made again once it is back.
                let (first, pages) = wraps[r.below(wraps.len() as u64) as usize];
                memory.unwrap(first, pages);
                same(&slow, &fast, &records, &other, &format!("round {round}, memory gone"));
                let was = state(&fast);
                memory.wrap(first, pages);
                (0..SLOTS).for_each(|i| ahead.mirror(i, at(i)));
                moved();
                fast.sync_forgotten(start, STEP);
                (0..SLOTS).for_each(|i| fast.mirror(i, at(i)));
                moved();
                (0..SLOTS).for_each(|i| slow.mirror(i, at(i)));
                note_other(&mut other, &was, &fast);
                same(&slow, &fast, &records, &other, &format!("round {round}, memory back"));
            }
        }
        THREAD.with(|t| t.borrow_mut().counts.flush());
        let counts: Vec<u64> = TOTALS.iter().zip(before).map(|(n, was)| n.load(Ordering::Relaxed) - was).collect();
        let spans = OTHER_SPANS.load(Ordering::Relaxed);
        println!("constants, views, cleared, of textures, places found, kept textures, found, left {counts:?}; {textures} textures; {gone} table views gone; {spans} in other spans");
        assert!(spans < 100, "each view gets the buffer the other way gives it");
        assert!(counts[..6].iter().all(|&n| n > 1000), "all kinds were written the fast way");
        assert!(gone > 50);
        records.fill([0; 8]);
        fast.sync_ranges(&[(0, SLOTS)], start, STEP);
        (0..SLOTS).for_each(|i| slow.mirror(i, at(i)));
        same(&slow, &fast, &records, &other, "cleared");
        wraps.iter().for_each(|&(first, pages)| memory.unwrap(first, pages));
    }

    /// While threads write slots, wraps go and come: in the end no slot names memory that went, and each names its own.
    #[test]
    fn no_slot_keeps_a_wrap_that_went_while_threads_write() {
        const SLOTS: u32 = 4096;
        const PAGES: u64 = 16;
        const THREADS: u64 = 6;
        let _alone = SHADOW_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        crate::metal::rt::empty_header();
        for on in [true, false] {
            let Some(h) = MetalHeap::with(false, SLOTS, on) else {
                println!("SKIPPED no_slot_keeps_a_wrap_that_went_while_threads_write: no Metal bridge");
                return;
            };
            let memory = Memory::new(PAGES * PAGE);
            (0..PAGES).for_each(|page| memory.wrap(page, 1));
            let mut r = Random(0x0dd_ba11);
            // Several records for each slot, each thread giving them to it in turn.
            let records: Vec<Vec<Record>> =
                (0..4).map(|_| (0..SLOTS).map(|_| record(&mut r, memory.0, PAGES)).collect()).collect();
            let (stop, written) = (std::sync::atomic::AtomicBool::new(false), AtomicU64::new(0));
            let at = |k: usize, i: u32| records[k][i as usize].as_ptr() as u64;
            std::thread::scope(|s| {
                for thread in 0..THREADS {
                    let (h, stop, written, at) = (&h, &stop, &written, &at);
                    s.spawn(move || {
                        let mut r = Random(0xfeed + thread);
                        while !stop.load(Ordering::Relaxed) {
                            let k = r.below(4) as usize;
                            let first = r.below(u64::from(SLOTS) - 64) as u32;
                            let mut slots: Vec<(u32, u64)> = (first..first + 1 + r.below(40) as u32).map(|i| (i, at(k, i))).collect();
                            let ((), _pins) = memory::collecting(|| h.sync_indices(&mut slots));
                            written.fetch_add(1, Ordering::Relaxed);
                        }
                    });
                }
                let mut gone = [false; PAGES as usize];
                for _ in 0..400 {
                    let page = r.below(PAGES);
                    let gone = &mut gone[page as usize];
                    if std::mem::replace(gone, !*gone) { memory.wrap(page, 1) } else { memory.unwrap(page, 1) }
                    // As many writes for each change, however busy the machine is.
                    let until = written.load(Ordering::Relaxed) + 2 * THREADS;
                    while written.load(Ordering::Relaxed) < until {
                        std::thread::yield_now();
                    }
                }
                stop.store(true, Ordering::Relaxed);
            });
            // Entries of slots the GPU could still have been reading are its to write.
            let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while h.late_bits.iter().any(|b| b.load(Ordering::Acquire) != 0) {
                let (m, mut stream) = (crate::metal::metal().unwrap(), crate::metal::Stream::default());
                if let Some(staging) = take_late(&mut stream) {
                    let serial = m.submit(&mut stream).expect("submitted");
                    assert!(m.wait(serial, std::time::Duration::from_secs(5)) >= serial, "the GPU did not finish");
                    drop(staging);
                }
                assert!(std::time::Instant::now() < until, "the GPU wrote the late entries");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let (mut named, mut checked) = (0, 0);
            for i in 0..SLOTS as usize {
                let (slot, wrap) = (held(&h, i), h.slot_wraps[i].load(Ordering::Relaxed));
                let of = records.iter().map(|k| k[i]).find(|k| u64::from(k[2]) << 32 | u64::from(k[1]) == slot.key);
                if wrap == 0 {
                    assert!(slot.entry.gpu == 0 || slot.structure.is_some(), "slot {i} names a buffer and no wrap: {slot:x?}");
                    continue;
                }
                named += 1;
                let title = memory::title_address_of(slot.entry.gpu, &(memory.0..memory.0 + PAGES * PAGE));
                let title = title.unwrap_or_else(|| panic!("slot {i} names memory that went (fast: {on}): {slot:x?}, wrap {wrap}, {}", memory::wrap_named(wrap)));
                assert!(noted(&h, i, wrap), "the wrap of slot {i} is noted (fast: {on})");
                if slot.key == FORGOTTEN_KEY {
                    // Memory an earlier view of the slot waited for came: it is made again, whatever it shows now.
                    continue;
                }
                assert!(of.is_some(), "slot {i} shows none of its records: {slot:x?}");
                if !left(slot.key) {
                    let view = view_at(slot.key as u32, (slot.key >> 32) as u32).expect("its view");
                    let from = match *view {
                        View::Constant(address, _) => address,
                        View::Placed(unordered, resource, desc) => {
                            let at = u64::from(desc[10]) | u64::from(desc[11]) << 32;
                            at + buffer_range(&desc[..10].try_into().unwrap(), unordered, u64::from(resource[4])).0
                        }
                        _ => unreachable!(),
                    };
                    assert_eq!(title, from, "slot {i} is of its view's memory: {slot:x?} {view:x?}");
                    checked += 1;
                }
            }
            assert!(named > 100 && checked > 100, "{named} slots name wraps, {checked} of them of a constant, raw or structured view");
            textures_count_their_slots(&[&h]);
            (0..PAGES).for_each(|page| memory.unwrap(page, 1));
            assert!((0..SLOTS as usize).all(|i| h.slot_wraps[i].load(Ordering::Relaxed) == 0), "all forgotten");
        }
    }

    /// A wrap whose slots were forgotten while it lives (as one taken into a span) is noted anew for the slots made from
    /// it afterwards, which are forgotten in their turn.
    #[test]
    fn a_wrap_forgotten_twice_leaves_no_slot() {
        let Some(h) = MetalHeap::with(false, 64, true) else {
            println!("SKIPPED a_wrap_forgotten_twice_leaves_no_slot: no Metal bridge");
            return;
        };
        let memory = Memory::new(PAGE);
        memory.wrap(0, 1);
        let mut rec: Record = [0; 8];
        let [i, generation] = super::super::super::inline::words(&View::Constant(memory.0, 256), false).unwrap();
        rec[..3].copy_from_slice(&[VIEW_TAG, i, generation]);
        for _ in 0..3 {
            h.sync_indices(&mut [(5, rec.as_ptr() as u64)]);
            let wrap = h.slot_wraps[5].load(Ordering::Relaxed);
            assert_ne!(wrap, 0);
            let _building = memory::BUILDING.write().unwrap_or_else(|e| e.into_inner());
            let (any, _) = forget_uses_batch(&[wrap], ForgetMode::KeepLive);
            assert!(any, "the slot is found");
            assert_eq!((held(&h, 5).key, h.slot_wraps[5].load(Ordering::Relaxed)), (FORGOTTEN_KEY, 0));
        }
        memory.unwrap(0, 1);
    }

    /// A place a thread kept is pinned by every segment that uses it, not only by the one that looked it up.
    #[test]
    fn a_kept_place_is_pinned_by_each_segment() {
        let Some(h) = MetalHeap::with(false, 64, true) else {
            println!("SKIPPED a_kept_place_is_pinned_by_each_segment: no Metal bridge");
            return;
        };
        let memory = Memory::new(PAGE);
        memory.wrap(0, 1);
        let records: Vec<Record> = (0..3)
            .map(|k| {
                let mut rec: Record = [0; 8];
                let words = super::super::super::inline::words(&View::Constant(memory.0 + k * 256, 256), false).unwrap();
                rec[..3].copy_from_slice(&[VIEW_TAG, words[0], words[1]]);
                rec
            })
            .collect();
        let pins: Vec<memory::Pins> =
            (0..3).map(|k| memory::collecting(|| h.sync_indices(&mut [(k, records[k as usize].as_ptr() as u64)])).1).collect();
        let (_, looked_up) = memory::collecting(|| memory::translate(memory.0, 256).expect("wrapped"));
        assert!(!memory::Pins::default().hold_all_of(&looked_up));
        assert!(pins.iter().all(|p| p.hold_all_of(&looked_up)), "each segment holds the wrap");
        drop((pins, looked_up));
        memory.unwrap(0, 1);
    }

    #[test]
    fn a_wrap_s_chunks_are_taken_once_and_its_rows_come_free() {
        let uses = WrapUses::new(true, 200);
        let rows: Vec<usize> = rows_of(77).collect();
        assert_eq!(rows[0], 77);
        // Wraps whose first row is taken find another; one that finds all taken has none.
        let wraps: Vec<u64> = (0..).map(|k| 77 + k * USE_ROWS as u64).take(3).collect();
        for &w in &wraps {
            assert!(!uses.any(w) && !uses.has(w, 130));
            assert!(uses.note(w, 130) && uses.note(w, 3) && uses.note(w, 130));
            assert!(uses.any(w) && uses.has(w, 130) && uses.has(w, 3) && !uses.has(w, 4));
        }
        let epoch = ROWS_EPOCH.load(Ordering::Relaxed);
        let mut chunks = Vec::new();
        assert!(uses.take(wraps[1], &mut chunks));
        assert_eq!(chunks, [3, 130]);
        assert!(ROWS_EPOCH.load(Ordering::Relaxed) > epoch, "places that name the row are no longer good");
        assert!(!uses.take(wraps[1], &mut chunks) && chunks.len() == 2);
        assert!(!uses.any(wraps[1]) && uses.has(wraps[0], 3) && uses.has(wraps[2], 130));
        for row in rows_of(5) {
            uses.owners[row].store(9, Ordering::Relaxed);
        }
        assert!(!uses.note(5, 1) && !uses.has(5, 1));
        // Never a row for no wrap, nor in a heap without them.
        assert!(!uses.note(0, 1) && !WrapUses::new(false, 200).note(77, 1));
    }
}
