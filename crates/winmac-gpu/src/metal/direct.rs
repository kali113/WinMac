//! mac, `WINMAC_DIRECT_TEXTURES=1` (off unless set): loaded textures read by
//! the GPU straight from the game's memory, with no copy of their own.
//!
//! Today a block-format texture stands twice: its bytes in the title's
//! memory, in the console's order, and a private Metal texture made from
//! them. With the switch the steps of the streaming allocator's GPU half
//! (`crate::pager`) are shared placement heaps with one buffer over each
//! (`Metal::direct_heap`), and a loaded texture that qualifies is turned
//! where it lies: its bytes, whole there when the title places it
//! (`tex_init_loaded_q`, the front end's `mips.rs`), are written back in the
//! order Apple's GPUs keep such a texture in (`winmac_formats::apple`), and
//! the Metal texture made for it lies over those very bytes. The title sees
//! the same address as ever.
//!
//! **Which qualify** ([`plan`], [`stand`]): BC1 to BC7, 2D, one slice, one
//! sample, not written by the GPU, a console order whose addresses are known;
//! wholly in one such step; Apple's order fits the texture's own console
//! bytes, so no neighbour's byte is touched (most power-of-two sizes; many
//! others pad to whole tiles and do not); no storage read on its way there;
//! the device gives the size and alignment reckoned here. Any other goes the
//! way it went, and is counted by its reason.
//!
//! **The order is not documented**, so it is checked on the device at the
//! start, for each block size, both ways ([`check`]): what the GPU writes
//! through a placed texture must lie where the formula says, and what the
//! processor lays there must be read back by the GPU. A block size that fails
//! is off for the run, said once.
//!
//! **Who else reads such bytes** gets them in the console's order: the
//! title's processor readers of loaded texels through the front end's
//! replacements ([`level`], [`prefix`]), and this backend's reader of title
//! memory for a texture of another shape or use at the same address
//! ([`patch`]).
//!
//! **When it ends** ([`Record`]): the allocator takes the chunk back
//! ([`released`]), or something is about to write the title's bytes in it
//! ([`overwritten`]: a storage read, a texture copied back; the texture's are
//! put back in the console's order first, so that a write that never comes,
//! or covers a part, leaves what the title had). A Metal texture over an
//! ended record is not found again (`super::texture`), and lives while a
//! slot or a list holds it. It holds its step's buffer, so a step is given
//! back only after it; slots the title does not write again are therefore
//! made to let go ([`due`], `crate::descriptor::metal::sweep_ended`).
//!
//! **The GPU writes one** only by a copy into it ([`Placed::gpu_wrote`]).
//! What it wrote is in Apple's order as the rest is, but no checksum of it
//! is known from then on.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

use winmac_formats::apple::{ALIGN, Order};
use winmac_formats::texture::{Desc, Dimension, Layout, Swizzle};

use super::bridge::TextureArgs;
use super::format;
use crate::alias::MetalPhysicalHeap;
use crate::resource::ResourceDesc;

pub(crate) const SWITCH: &str = "WINMAC_DIRECT_TEXTURES";

/// `MTLTextureUsage` shader read, and pixel-format views.
const READ: u64 = 1;
const VIEWS: u64 = 0x10;
/// `MTLTextureType2D`.
const TWO: u64 = 2;

/// Why a loaded texture went the ordinary way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Why {
    /// No block format, or not a plain 2D texture only read.
    Kind,
    /// Its block size failed the start-up check.
    Class,
    /// No console order the layout library knows, or fewer bytes than it takes.
    Unknown,
    /// Apple's order needs more bytes than the texture has.
    Size,
    /// Not wholly in one step of the arena that textures can lie in.
    Place,
    /// Not on the alignment a placed texture needs.
    Alignment,
    /// A storage read has not finished there.
    Read,
    /// The device names another size or alignment, or makes no texture there.
    Device,
}
const WHYS: usize = Why::Device as usize + 1;
const WHY_NAMES: [&str; WHYS] = ["kind", "class", "layout", "size", "place", "alignment", "read in flight", "device"];
static REFUSED: [AtomicU64; WHYS] = [const { AtomicU64::new(0) }; WHYS];

// Counts since the last line.
const TURNED: usize = 0;
const TURNED_BYTES: usize = 1;
const TURN_NS: usize = 2;
const FOUND: usize = 3;
const ENDED: usize = 4;
const PUT_BACK: usize = 5;
const REBUILT: usize = 6;
/// Since the start: chunks given back whose bytes were not what was laid there (expected 0).
const CHANGED: usize = 7;
/// Heap slots made to let go of a texture that had ended.
const SWEPT: usize = 8;
const COUNTS: usize = 9;
static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
/// Metal textures over title memory alive now, and their bytes: what private copies would take.
static PLACED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn add(i: usize, n: u64) {
    COUNT[i].fetch_add(n, Relaxed);
}

/// The block sizes (8, 16 bytes) that are on: none without the switch, and
/// each only after the device passed the check.
fn classes() -> [bool; 2] {
    if OFF.load(Relaxed) {
        return [false; 2];
    }
    static ON: OnceLock<[bool; 2]> = OnceLock::new();
    *ON.get_or_init(|| {
        if !crate::switch::on(SWITCH) {
            return [false; 2];
        }
        let started = std::time::Instant::now();
        let on = [8u32, 16].map(|element| match check(element) {
            Ok(()) => true,
            Err(why) => {
                tracing::warn!("{SWITCH}: off for block formats of {element} bytes a block: {why}");
                false
            }
        });
        if on != [false; 2] {
            tracing::info!(
                "{SWITCH}: loaded block-format textures lie in the game's memory (8 bytes a block: {}, 16: {}); the \
                 device's order was checked in {:.1} ms",
                on[0],
                on[1],
                started.elapsed().as_secs_f64() * 1e3
            );
        }
        on
    })
}

/// The front end could not put the title's readers in place ([`turn_off`]).
static OFF: AtomicBool = AtomicBool::new(false);

/// None is turned in this run, whatever the switch says: called before the title runs.
pub(crate) fn turn_off() {
    OFF.store(true, Relaxed);
}

/// Whether loaded textures may lie in the game's memory (`WINMAC_DIRECT_TEXTURES`, and the check passed).
pub(crate) fn on() -> bool {
    classes() != [false; 2]
}

fn args(format: u64, width: u32, height: u32, levels: u32, usage: u64) -> TextureArgs {
    TextureArgs {
        kind: TWO,
        format,
        width: width.into(),
        height: height.into(),
        depth: 1,
        layers: 1,
        levels: levels.into(),
        samples: 1,
        usage,
        ..Default::default()
    }
}

/// The device's order against the formula, for blocks of `element` bytes: textures placed in a heap of
/// the check's own, filled by the GPU and read by the processor, and the other way round.
fn check(element: u32) -> Result<(), String> {
    let m = super::metal().ok_or("no Metal device")?;
    let format = if element == 8 { format::mtl::BC1_RGBA } else { format::mtl::BC7_RGBA_UNORM };
    // Whole chains, one level, tiles padded in both ways, one axis longer than the tile's, and one as large as the
    // title's largest common ones (most of the check's time, some tens of milliseconds, said with the line above).
    for (width, height, levels) in [(256, 256, 9), (300, 200, 9), (96, 96, 1), (64, 512, 10), (1024, 128, 11), (2048, 2048, 12)] {
        let what = |s: &str| format!("{width}x{height}, {levels} levels: {s}");
        let order = Order::new(width, height, levels, element).ok_or("no order")?;
        let a = args(format, width, height, levels, READ | VIEWS);
        match m.direct_size(&a) {
            Some((size, align)) if size == order.size && ALIGN.is_multiple_of(align) => {}
            Some((size, align)) => {
                return Err(what(&format!("the device takes {size} bytes on {align}, reckoned {} on {ALIGN}", order.size)));
            }
            None => return Err(what("the device or the bridge places no such texture")),
        }
        checked(&order, |rows, region| m.direct_rows_in(&a, element, rows, region), |own, rows| {
            m.direct_rows_out(&a, element, own, rows)
        })
        .map_err(|e| what(&e))?;
    }
    Ok(())
}

/// The bytes before and behind the check's texture in its heap, which must stay as they were (the
/// bridge's `DIRECT_GUARD`), and what they hold.
const GUARD: usize = 256;
const EMPTY: u8 = 0xEE;

/// The check of one texture: `rows_in` puts plain rows in through the texture and gives the memory
/// with its guards, `rows_out` lays bytes in the memory and gives the texture's rows.
fn checked(
    order: &Order,
    rows_in: impl Fn(&[u8], &mut [u8]) -> bool,
    rows_out: impl Fn(&[u8], &mut [u8]) -> bool,
) -> Result<(), String> {
    let element = order.element as usize;
    let len = order.levels.iter().map(|l| l.width as usize * l.height as usize * element).sum::<usize>();
    // Every block its own number, twice different.
    let rows: Vec<u8> = (0..len as u32 / 4).flat_map(|i| (i ^ 0x5A00_0000).to_le_bytes()).collect();
    let mut region = vec![0u8; order.size as usize + 2 * GUARD];
    if !rows_in(&rows, &mut region) {
        return Err("the GPU's copy into it failed".into());
    }
    let own = &region[GUARD..GUARD + order.size as usize];
    let read: Vec<u8> = (0..order.levels.len() as u32).flat_map(|l| order.level_rows(own, l).unwrap_or_default()).collect();
    if let Some(at) = read.chunks(element).zip(rows.chunks(element)).position(|(a, b)| a != b) {
        return Err(format!("block {at} does not lie where it was reckoned"));
    }
    if region[..GUARD].iter().chain(&region[GUARD + order.size as usize..]).any(|&b| b != EMPTY) {
        return Err("bytes beside it were written".into());
    }
    // Laid by the processor, other bytes than the GPU put there.
    let laid: Vec<u8> = own.iter().map(|b| b ^ 0xA5).collect();
    let mut back = vec![0u8; len];
    if !rows_out(&laid, &mut back) {
        return Err("the GPU's copy out of it failed".into());
    }
    if back.iter().zip(&rows).any(|(a, b)| *a != b ^ 0xA5) {
        return Err("the GPU read other bytes than the processor laid".into());
    }
    Ok(())
}

/// Where a texture's bytes lie: a step's buffer and the offset in it.
#[derive(Clone)]
pub(crate) struct Place {
    /// The address the title knows (in the arena, whichever window it named).
    pub(crate) at: usize,
    pub(crate) heap: Arc<MetalPhysicalHeap>,
    pub(crate) offset: usize,
}

/// A texture whose bytes in title memory are in Apple's order.
pub(crate) struct Record {
    place: Place,
    width: u32,
    height: u32,
    levels: u32,
    order: Order,
    layout: Layout,
    /// The bytes the title counts for it.
    size: usize,
    /// A checksum of some of the bytes as they were laid.
    sum: u64,
    /// The GPU copied into it: `sum` says nothing any more.
    written: AtomicBool,
    ended: AtomicBool,
    /// It ended because the title gave the memory back.
    freed: AtomicBool,
    /// The heap slots that show a Metal texture over it.
    shown: AtomicU32,
}

impl Record {
    pub(crate) fn ended(&self) -> bool {
        self.ended.load(SeqCst)
    }

    /// Whether its bytes are still Apple's order's, as laid or as the GPU left them. One the GPU wrote is
    /// taken to be: the title's own writes there are told ([`released`], [`overwritten`]).
    fn intact(&self) -> bool {
        self.written.load(Acquire) || self.sum_now() == self.sum
    }

    fn end(&self) -> usize {
        self.place.at + self.layout.size as usize
    }

    /// The first `len` of its bytes, through the buffer's own address: no page guard is met.
    ///
    /// # Safety
    /// `len` is within the console layout's size; nothing writes them meanwhile.
    unsafe fn bytes(&self, len: usize) -> &[u8] {
        // SAFETY: the place holds the layout's bytes, and the buffer lives as the record does.
        unsafe { std::slice::from_raw_parts((self.place.heap.cpu_address() + self.place.offset) as *const u8, len) }
    }

    /// Its bytes in the console's order. Padding of that order under Apple's bytes is not known any
    /// more: zeros.
    fn console(&self) -> Vec<u8> {
        let (own, all) = (self.order.size as usize, self.layout.size as usize);
        let mut to = vec![0u8; all];
        // SAFETY: inside the layout's bytes.
        let from = unsafe { self.bytes(all) };
        // Behind Apple's bytes the console's own still stand.
        to[own..].copy_from_slice(&from[own..]);
        let _ = self.order.to_console(&self.layout, &from[..own], &mut to);
        to
    }

    fn sum_now(&self) -> u64 {
        // SAFETY: as in `console`.
        sampled(unsafe { self.bytes(self.order.size as usize) })
    }

    /// Puts the console's order back over Apple's bytes; where the GPU wrote, over the console's bytes behind
    /// them too, whose blocks may be among those it wrote.
    fn put_back(&self) {
        let bytes = self.console();
        let len = if self.written.load(Acquire) { bytes.len() } else { self.order.size as usize };
        // SAFETY: the texture's own bytes, by the place.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), (self.place.heap.cpu_address() + self.place.offset) as *mut u8, len);
        }
        add(PUT_BACK, 1);
    }
}

/// A checksum of at most 65 words spread over `bytes`.
fn sampled(bytes: &[u8]) -> u64 {
    let step = (bytes.len() / 64).max(8) & !7;
    let words = bytes.chunks(step).map(|c| c.get(..8).map_or(0, |w| u64::from_le_bytes(w.try_into().unwrap())));
    words.fold(0x9e37_79b9_7f4a_7c15u64, |s, w| (s ^ w).wrapping_mul(0x100_0000_01b3).rotate_left(5))
}

/// The records standing, by the arena's address; no two share a byte.
static RECORDS: RwLock<BTreeMap<usize, Arc<Record>>> = RwLock::new(BTreeMap::new());
/// How many: with none nothing is locked.
static STANDING: AtomicUsize = AtomicUsize::new(0);
/// A record ended since [`take_ended`] last looked.
static ENDED_SINCE: AtomicBool = AtomicBool::new(false);
/// The last record read back whole in the console's order, for a reader that comes page by page.
static LAST: Mutex<Option<(Arc<Record>, Arc<Vec<u8>>)>> = Mutex::new(None);

type Records = BTreeMap<usize, Arc<Record>>;

fn read() -> std::sync::RwLockReadGuard<'static, Records> {
    RECORDS.read().unwrap_or_else(|e| e.into_inner())
}

/// The records that share a byte with `[at, at + len)`.
fn meeting(r: &Records, at: usize, len: usize) -> Vec<Arc<Record>> {
    r.range(..at.saturating_add(len)).rev().take_while(|(_, r)| r.end() > at).map(|(_, r)| r.clone()).collect()
}

/// Takes `r` out of the standing ones. `freed`: the title gave its memory back.
fn drop_record(all: &mut Records, r: &Arc<Record>, freed: bool) {
    r.freed.store(freed, Release);
    r.ended.store(true, SeqCst);
    if r.shown.load(SeqCst) != 0 {
        still_shown(r);
    }
    ENDED_SINCE.store(true, Release);
    all.remove(&r.place.at);
    STANDING.store(all.len(), Release);
    add(ENDED, 1);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.as_ref().is_some_and(|(l, _)| l.place.at == r.place.at) {
        *last = None;
    }
}

/// Ended records heap slots still show, each with the submissions made by then, and whether what the slots
/// show is to be made anew at once: the memory is the title's still, or again.
static SHOWN: Mutex<Vec<(Weak<Record>, u64, bool)>> = Mutex::new(Vec::new());
/// How many, and whether one is to be made anew: with none nothing is locked.
static SHOWN_NOW: AtomicUsize = AtomicUsize::new(0);
static ANEW: AtomicBool = AtomicBool::new(false);

fn shown() -> std::sync::MutexGuard<'static, Vec<(Weak<Record>, u64, bool)>> {
    SHOWN.lock().unwrap_or_else(|e| e.into_inner())
}

/// `r` ended while slots show it, or a slot came to show it after.
fn still_shown(r: &Arc<Record>) {
    let mut list = shown();
    if list.iter().any(|(w, ..)| std::ptr::eq(w.as_ptr(), Arc::as_ptr(r))) {
        return;
    }
    let anew = !r.freed.load(Acquire);
    list.push((Arc::downgrade(r), super::queue::pending_token(), anew));
    SHOWN_NOW.store(list.len(), Release);
    if anew {
        ANEW.store(true, Release);
    }
}

/// The title placed a texture at `[at, at + len)`: slots that still show an ended one there may be given
/// the very view they had, which alone would not make them anew.
fn placed_anew(at: usize, len: usize) {
    if SHOWN_NOW.load(Acquire) == 0 {
        return;
    }
    for (r, _, anew) in shown().iter_mut() {
        if r.upgrade().is_some_and(|r| r.place.at < at + len && r.end() > at) {
            *anew = true;
            ANEW.store(true, Release);
        }
    }
}

/// What is to become of the slots that show an ended texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sweep {
    /// Made again from the title's record of the slot, at the next sync.
    Anew,
    /// Made null, and made again when the title next writes or names the slot.
    Null,
}

/// The ended records whose slots are to let go now. `sync`: before a submission's heap sync, those whose
/// memory the title has alone; else those too that the GPU's submissions of their time are done with.
/// `live`: whether the title has the memory at an address (none: not known now, asked again later).
pub(crate) fn due(sync: bool, live: impl Fn(usize) -> Option<bool>) -> Vec<(Arc<Record>, Sweep)> {
    if SHOWN_NOW.load(Acquire) == 0 || (sync && !ANEW.swap(false, AcqRel)) {
        return Vec::new();
    }
    let mut due = Vec::new();
    let mut list = shown();
    list.retain(|(r, token, anew)| {
        let Some(r) = r.upgrade().filter(|r| r.shown.load(SeqCst) != 0) else { return false };
        let sweep = if *anew {
            Sweep::Anew
        } else if sync || !super::queue::token_finished(*token) {
            return true;
        } else {
            match live(r.place.at) {
                Some(true) => Sweep::Anew,
                Some(false) => Sweep::Null,
                None => return true,
            }
        };
        due.push((r, sweep));
        false
    });
    SHOWN_NOW.store(list.len(), Release);
    due
}

/// `n` slots let go of textures that had ended.
pub(crate) fn note_swept(n: u64) {
    add(SWEPT, n);
}

/// What a description asks for, if such a texture can lie in title memory at all.
struct Plan {
    args: TextureArgs,
    layout: Layout,
    order: Order,
}

fn plan(desc: &ResourceDesc, size: u64, on: [bool; 2]) -> Result<Plan, Why> {
    let d = super::texture::described(desc, 0).ok_or(Why::Kind)?;
    if !format::compressed(d.format) || d.kind != TWO || d.samples != 1 || d.layers != 1 || d.target || d.usage & !(READ | VIEWS) != 0 {
        return Err(Why::Kind);
    }
    let layout = crate::resource::texture_layout(desc).ok_or(Why::Unknown)?.planes.first().ok_or(Why::Unknown)?.layout.clone();
    let (width, height) = (desc.width as u32, desc.height.max(1));
    let levels = crate::resource::mip_count(desc);
    let e = layout.desc.element_bytes;
    let plain = layout.desc
        == Desc { dimension: Dimension::Tex2d, width, height, depth: 1, mips: levels, element_bytes: e, block: 4, samples: 1, ..layout.desc };
    if !plain || !layout.addressable() || layout.desc.swizzle == Swizzle::LINEAR || layout.size > size {
        return Err(Why::Unknown);
    }
    if !on[usize::from(e != 8)] {
        return Err(Why::Class);
    }
    let order = Order::new(width, height, levels, e).ok_or(Why::Unknown)?;
    if order.size > layout.size {
        return Err(Why::Size);
    }
    Ok(Plan { args: args(d.format, width, height, levels, d.usage), layout, order })
}

/// Whether a loaded texture of `desc` with `size` bytes can qualify, wherever it lies; counted if not.
pub(crate) fn can_take(desc: &ResourceDesc, size: u64) -> bool {
    on() && plan(desc, size, classes()).map_err(|why| REFUSED[why as usize].fetch_add(1, Relaxed)).is_ok()
}

/// The title placed a loaded texture at `[memory, memory + size)` its own way, in the console's order.
pub(crate) fn placed_plainly(memory: usize, size: usize) {
    placed_anew(crate::pager::arena_address(memory), size);
    // Of a texture that stays in the console's order: none stands there from now on.
    forget(memory, size);
}

/// The bytes of a loaded texture of `desc` at `memory`, `size` of them, whole there in the console's
/// order: turned where they lie if the texture qualifies. Whether they are.
pub(crate) fn hand_out(desc: &ResourceDesc, memory: usize, size: u64) -> bool {
    if !on() {
        return false;
    }
    let done = plan(desc, size, classes()).and_then(|p| {
        let place = crate::pager::placing(memory, p.layout.size as usize).ok_or(Why::Place)?;
        if crate::pager::in_flight(place.at, p.layout.size as usize) {
            return Err(Why::Read);
        }
        let device = super::metal().and_then(|m| m.direct_size(&p.args));
        stand(p, place, size as usize, device)
    });
    match done {
        Ok(()) => {
            // A copy of its own made for what lay here before is not found again.
            for at in crate::pager::names(memory) {
                super::texture::forget_at(at as u64);
            }
            placed_anew(crate::pager::arena_address(memory), size as usize);
            true
        }
        Err(why) => {
            REFUSED[why as usize].fetch_add(1, Relaxed);
            placed_plainly(memory, size as usize);
            false
        }
    }
}

/// The refused texture at `[memory, memory + size)`: a record still standing there is of a texture the
/// title no longer has. Where its bytes are still as they were laid they are put back.
fn forget(memory: usize, size: usize) {
    clear(crate::pager::arena_address(memory), size);
}

/// Whether a record stands in `[at, at + len)`: most of what is asked about has none, and the lock that
/// keeps every reader out is then not taken.
fn any(at: usize, len: usize) -> bool {
    STANDING.load(Acquire) != 0 && !meeting(&read(), at, len).is_empty()
}

fn write() -> std::sync::RwLockWriteGuard<'static, Records> {
    #[cfg(test)]
    tests::before_writing();
    RECORDS.write().unwrap_or_else(|e| e.into_inner())
}

/// Ends the records in `[at, at + len)`, whose bytes the title counts as the console's from now on:
/// put back where nothing wrote over them.
fn clear(at: usize, len: usize) {
    if !any(at, len) {
        return;
    }
    let mut all = write();
    for r in meeting(&all, at, len) {
        if r.intact() {
            r.put_back();
        }
        drop_record(&mut all, &r, false);
    }
}

/// Turns the bytes at `place` and records them. `device`: the size and alignment the device names.
fn stand(p: Plan, place: Place, size: usize, device: Option<(u64, u64)>) -> Result<(), Why> {
    let started = std::time::Instant::now();
    if !(place.offset as u64).is_multiple_of(ALIGN) {
        return Err(Why::Alignment);
    }
    if !device.is_some_and(|(bytes, align)| bytes == p.order.size && align != 0 && ALIGN.is_multiple_of(align)) {
        return Err(Why::Device);
    }
    let Plan { args, layout, order } = p;
    let (own, all_bytes) = (order.size as usize, layout.size as usize);
    // Placed again with nothing read in between: the bytes are as they were laid.
    let standing = read().get(&place.at).cloned();
    if standing.is_some_and(|r| r.layout == layout && r.intact()) {
        add(FOUND, 1);
        return Ok(());
    }
    clear(place.at, all_bytes);
    // No lock is held while the bytes are turned (milliseconds for the largest): they are the caller's, who has
    // not told the title of the texture yet, so nobody asks for it.
    thread_local! {
        static SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let to = (place.heap.cpu_address() + place.offset) as *mut u8;
    let sum = SCRATCH.with(|s| {
        let mut scratch = s.borrow_mut();
        scratch.clear();
        // SAFETY: the texture's bytes in the step's buffer, whole there; nothing else has them yet.
        scratch.extend_from_slice(unsafe { std::slice::from_raw_parts(to, all_bytes) });
        // SAFETY: as above, and no more than its own bytes ([`plan`]).
        let into = unsafe { std::slice::from_raw_parts_mut(to, own) };
        let done = order.from_console(&layout, &scratch, into);
        // The few large ones are not kept.
        if scratch.capacity() > 8 << 20 {
            *scratch = Vec::new();
        }
        done.map(|()| sampled(into))
    });
    let sum = sum.map_err(|_| Why::Unknown)?;
    let record = Record {
        width: args.width as u32,
        height: args.height as u32,
        levels: args.levels as u32,
        place,
        order,
        layout,
        size,
        sum,
        written: AtomicBool::new(false),
        ended: AtomicBool::new(false),
        freed: AtomicBool::new(false),
        shown: AtomicU32::new(0),
    };
    let mut all = write();
    // None but one another thread laid here meanwhile, which the title does not do.
    for r in meeting(&all, record.place.at, all_bytes) {
        drop_record(&mut all, &r, false);
    }
    all.insert(record.place.at, Arc::new(record));
    STANDING.store(all.len(), Release);
    drop(all);
    add(TURNED, 1);
    add(TURNED_BYTES, all_bytes as u64);
    add(TURN_NS, started.elapsed().as_nanos() as u64);
    Ok(())
}

fn find(memory: usize) -> Option<Arc<Record>> {
    if STANDING.load(Acquire) == 0 {
        return None;
    }
    read().get(&crate::pager::arena_address(memory)).cloned()
}

/// Whether the bytes of the texture at `memory` are in Apple's order.
pub(crate) fn stands(memory: usize) -> bool {
    find(memory).is_some()
}

/// Whether textures ended since the last call: `super::texture`'s table may hold Metal textures over them.
pub(crate) fn take_ended() -> bool {
    ENDED_SINCE.load(Relaxed) && ENDED_SINCE.swap(false, AcqRel)
}

/// A Metal texture over title memory: its record, counted while it lives.
pub(crate) struct Placed(Arc<Record>);

impl Placed {
    fn new(r: Arc<Record>) -> Placed {
        PLACED[0].fetch_add(1, Relaxed);
        PLACED[1].fetch_add(r.order.size, Relaxed);
        Placed(r)
    }

    /// The bytes under it are another's, or in the console's order again.
    pub(crate) fn ended(&self) -> bool {
        self.0.ended()
    }

    /// Its record, as [`due`] names it.
    pub(crate) fn record(&self) -> *const Record {
        Arc::as_ptr(&self.0)
    }

    /// A heap slot shows it from now on, or no longer.
    pub(crate) fn slot(&self, shows: bool) {
        if !shows {
            self.0.shown.fetch_sub(1, SeqCst);
        } else {
            self.0.shown.fetch_add(1, SeqCst);
            // Ended since the slot's maker looked it up.
            if self.0.ended() {
                still_shown(&self.0);
            }
        }
    }

    /// A list copies into it: what lies there is no more what was laid.
    pub(crate) fn gpu_wrote(&self) {
        self.0.written.store(true, Release);
    }
}

impl Drop for Placed {
    fn drop(&mut self) {
        PLACED[0].fetch_sub(1, Relaxed);
        PLACED[1].fetch_sub(self.0.order.size, Relaxed);
    }
}

/// The Metal texture `a` over the bytes at `memory`, if they are that texture's in Apple's order.
/// `element`: the bytes of a block of its format.
pub(crate) fn texture(memory: usize, a: &TextureArgs, element: u32) -> Option<(super::Object, Placed)> {
    let r = find(memory)?;
    if !fits(&r, a, element) {
        return None;
    }
    let (buffer, offset, _) = r.place.heap.slice(r.place.offset);
    match super::metal()?.direct_texture(buffer, offset as u64, a) {
        Some(made) => Some((made, Placed::new(r))),
        // Made of its own, from the bytes read back ([`patch`]).
        None => {
            REFUSED[Why::Device as usize].fetch_add(1, Relaxed);
            None
        }
    }
}

fn fits(r: &Record, a: &TextureArgs, element: u32) -> bool {
    a.kind == TWO
        && format::compressed(a.format)
        && (a.width, a.height, a.levels) == (r.width.into(), r.height.into(), r.levels.into())
        && (a.layers, a.samples, element) == (1, 1, r.order.element)
        && a.usage & !(READ | VIEWS) == 0
}

/// `r` in the console's order, the last one asked for kept.
fn read_back(r: &Arc<Record>) -> Arc<Vec<u8>> {
    // The GPU's copies are not told when they run: nothing read before one is kept.
    if r.written.load(Acquire) {
        add(REBUILT, 1);
        return Arc::new(r.console());
    }
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((l, bytes)) = &*last
        && Arc::ptr_eq(l, r)
    {
        return bytes.clone();
    }
    add(REBUILT, 1);
    let bytes = Arc::new(r.console());
    *last = Some((r.clone(), bytes.clone()));
    bytes
}

/// `dst` was read from title memory at `at`: what of it is a texture's in Apple's order is put in the
/// console's.
pub(crate) fn patch(dst: &mut [u8], at: usize) {
    if STANDING.load(Acquire) == 0 || dst.is_empty() {
        return;
    }
    let at = crate::pager::arena_address(at);
    let all = read();
    for r in meeting(&all, at, dst.len()) {
        let bytes = read_back(&r);
        let (from, to) = (r.place.at.max(at), r.end().min(at + dst.len()));
        dst[from - at..to - at].copy_from_slice(&bytes[from - r.place.at..to - r.place.at]);
    }
}

/// The plain image of level `level` of the texture at `memory`: its width and height in texels, a
/// row's bytes, the rows (of blocks), and the bytes.
pub(crate) fn level(memory: usize, level: u32) -> Option<(u32, u32, u32, u32, Vec<u8>)> {
    let r = find(memory)?;
    let l = r.order.levels.get(level as usize)?;
    // SAFETY: inside its bytes.
    let rows = r.order.level_rows(unsafe { r.bytes(r.order.size as usize) }, level)?;
    Some(((r.width >> level).max(1), (r.height >> level).max(1), l.width * r.order.element, l.height, rows))
}

/// The first `len` bytes of the texture at `memory` as the title placed them, or all it has.
pub(crate) fn prefix(memory: usize, len: usize) -> Option<Vec<u8>> {
    let r = find(memory)?;
    let mut bytes = read_back(&r).to_vec();
    if len > bytes.len() && r.size > bytes.len() {
        // Behind the layout's bytes, still the title's own, in the same step ([`Record::size`]).
        let (from, more) = (r.layout.size as usize, len.min(r.size) - bytes.len());
        if r.place.offset + from + more <= r.place.heap.size() {
            // SAFETY: inside the step's buffer.
            bytes.extend_from_slice(&unsafe { r.bytes(from + more) }[from..]);
        }
    }
    bytes.truncate(len);
    Some(bytes)
}

/// The allocator takes back `[at, at + len)` of the GPU's half (`crate::pager`, under its lock; this takes
/// none of the allocator's): the textures there end. Their bytes stay as they are.
pub(crate) fn released(at: usize, len: usize) {
    if !any(at, len) {
        return;
    }
    let gone = {
        let mut all = write();
        let gone = meeting(&all, at, len);
        gone.iter().for_each(|r| drop_record(&mut all, r, true));
        gone
    };
    // The memory is not handed out again before this returns.
    for r in gone.iter().filter(|r| !r.intact()) {
        let n = COUNT[CHANGED].fetch_add(1, Relaxed) + 1;
        if n.is_power_of_two() {
            tracing::warn!(
                n,
                at = format_args!("{:#x}", r.place.at),
                width = r.width,
                height = r.height,
                "{SWITCH}: a texture's bytes in the game's memory were written while it stood there"
            );
        }
    }
}

/// The title's bytes are about to be written somewhere in `[at, at + len)` (a storage read enqueued, a
/// texture copied back): the textures there end, and are put back in the console's order first. Also one
/// written whole: a read that is dropped or fails leaves what the title had.
pub(crate) fn overwritten(at: usize, len: usize) {
    if STANDING.load(Acquire) != 0 {
        clear(crate::pager::arena_address(at), len);
    }
}

/// The line of the frame summary; none with the switch off.
pub(crate) fn line(frames: f64) -> Option<String> {
    if !on() {
        return None;
    }
    // The copy kept for the last reader goes.
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let (standing, bytes) = { let r = read(); (r.len(), r.values().map(|r| r.order.size).sum::<u64>()) };
    Some(said(frames, standing, bytes))
}

fn said(frames: f64, standing: usize, bytes: u64) -> String {
    let mb = |b: u64| b as f64 / (1 << 20) as f64;
    let c: [u64; COUNTS] = std::array::from_fn(|i| if i == CHANGED { COUNT[i].load(Relaxed) } else { COUNT[i].swap(0, Relaxed) });
    let refused: Vec<String> = WHY_NAMES
        .iter()
        .zip(&REFUSED)
        .map(|(name, n)| (name, n.swap(0, Relaxed)))
        .filter(|&(_, n)| n != 0)
        .map(|(name, n)| format!("{name} {n}"))
        .collect();
    format!(
        "textures in the game's memory: {standing} ({:.1} MB), Metal textures over them {} ({:.1} MB not copied), ended ones \
         in heap slots {} (slots let go {}), empty steps they hold {}; since the last line: turned {} ({:.1} MB, {:.2} ms a frame), found turned {}, ended {}, put back {}, read back {}; the \
         ordinary way: {}; written while they stood {} (expected 0)",
        mb(bytes),
        PLACED[0].load(Relaxed),
        mb(PLACED[1].load(Relaxed)),
        SHOWN_NOW.load(Relaxed),
        c[SWEPT],
        crate::pager::held_steps(),
        c[TURNED],
        mb(c[TURNED_BYTES]),
        c[TURN_NS] as f64 / 1e6 / frames.max(1.0),
        c[FOUND],
        c[ENDED],
        c[PUT_BACK],
        c[REBUILT],
        if refused.is_empty() { "none".into() } else { refused.join(", ") },
        c[CHANGED],
    )
}

#[cfg(test)]
#[path = "direct_tests.rs"]
mod tests;
