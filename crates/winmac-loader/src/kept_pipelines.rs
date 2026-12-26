//! `WINMAC_KEPT_PIPELINES=1` (off unless set; the supported build only): each thread keeps the pipeline objects that the
//! title's lookup gave it. Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! For every draw the title turns a descriptor of 32 bytes into a pipeline object (+0xb5a5d0): it hashes the program's
//! hash, the hashes of the blend, depth and raster states the descriptor names and its last eleven bytes, and looks the
//! hash up in a table under a lock that all recording threads share. Most draws ask for what was asked just before. Here
//! a thread finds such an object by the inputs themselves (all of them, not their hash) and takes no lock.
//!
//! Why a kept object is the one the title would give:
//! - The title makes one object per hash and takes them away only all together, in its teardown (+0x2482c70). An epoch
//!   moves on as the teardown begins and as it ends, and when the table is seen gone; an object is given only in the
//!   epoch it was kept in.
//! - An object is kept only if the table was there before and after the lookup, the epoch stood still and the
//!   descriptor still reads the same.
//! - A lookup that must compile at once, a descriptor with a vertex layout of its own and a state slot past the end of
//!   its table go to the title.
//!
//! `WINMAC_KEPT_PIPELINES=verify` asks the title every time, gives its answer, and logs how many kept objects differed.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::detour::{DetourError, detour};

const SWITCH: &str = "WINMAC_KEPT_PIPELINES";

/// The lookup's code up to its last read of the descriptor and the state tables; the detour moves the first three
/// pushes. [`Tables::key`] reads what this reads.
const LOOKUP_AT: usize = 0xb5_a5d0;
const LOOKUP: [u8; 196] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x58,
    0x48, 0x8b, 0x01, 0x48, 0x89, 0xce, 0x48, 0x8b, 0x49, 0x08, 0x49, 0xbf, 0xb1, 0xbf, 0x6f, 0xd0,
    0xc4, 0x95, 0x1e, 0x65, 0x88, 0x54, 0x24, 0x2f, 0x4c, 0x8b, 0x70, 0x68, 0x48, 0x85, 0xc9, 0x0f,
    0x85, 0xf0, 0x06, 0x00, 0x00, 0x31, 0xff, 0x80, 0x7e, 0x1f, 0x00, 0x48, 0x8d, 0x56, 0x12, 0x4c,
    0x8d, 0x05, 0x2a, 0xc9, 0x27, 0x09, 0x0f, 0xb7, 0x46, 0x10, 0x48, 0x8d, 0x0d, 0xaf, 0xd8, 0xa4,
    0x06, 0x4c, 0x8d, 0x0d, 0x48, 0xaa, 0xa4, 0x06, 0x49, 0xbd, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff,
    0xff, 0xff, 0x48, 0x8b, 0x44, 0xc1, 0x10, 0x48, 0x8d, 0x4e, 0x17, 0x4c, 0x0f, 0x45, 0xc2, 0x41,
    0x0f, 0xb7, 0x10, 0x4c, 0x8d, 0x05, 0x76, 0xb2, 0xa4, 0x06, 0x4c, 0x8b, 0x60, 0x08, 0x49, 0x8b,
    0x54, 0xd0, 0x10, 0x44, 0x0f, 0xb6, 0x46, 0x14, 0x4d, 0x01, 0xfc, 0x4f, 0x8b, 0x44, 0xc1, 0x10,
    0x48, 0x8b, 0x6a, 0x08, 0xba, 0x09, 0x00, 0x00, 0x00, 0x49, 0x8b, 0x58, 0x08, 0x4c, 0x01, 0xfd,
    0x4c, 0x01, 0xfb, 0xe8, 0xe8, 0x82, 0x6d, 0x04, 0x0f, 0xb6, 0x4e, 0x16, 0x48, 0x8d, 0x15, 0xed,
    0xa1, 0xa4, 0x06, 0x4c, 0x01, 0xf8, 0x4d, 0x01, 0xfe, 0x4c, 0x8b, 0x04, 0xca, 0x0f, 0xb6, 0x4e,
    0x15, 0x83, 0xe1, 0x7f,
];
/// The teardown: `push r14; push rsi; push rdi; push rbp; push rbx; sub rsp, 20h`; the detour moves all but the last.
const TEARDOWN_AT: usize = 0x248_2c70;
const TEARDOWN: [u8; 10] = [0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x20];
const MOVED: usize = 6;

/// The table's size (u32) and its address.
const TABLE_SIZE: usize = 0x75d_5ad8;
const TABLE: usize = 0x75d_5ae0;
/// Pointers to the states by the descriptor's slot, and how many there are.
const BLEND: (usize, usize) = (0x75a_7ee0, 512);
const DEPTH: (usize, usize) = (0x75a_58d0, 270);
const RASTER: (usize, usize) = (0x75a_5080, 78);
/// The depth slot (u16) for a descriptor without a depth format.
const NO_DEPTH: usize = 0x9dd_6f40;

/// How often `verify` writes its counts.
const REPORT_EVERY_MS: u64 = 30_000;

/// Where the title's tables lie.
struct Tables {
    size: usize,
    table: usize,
    blend: (usize, usize),
    depth: (usize, usize),
    raster: (usize, usize),
    no_depth: usize,
}

/// All that the lookup hashes for a descriptor without a vertex layout of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Key {
    program: u64,
    blend: u64,
    depth: u64,
    raster: u64,
    /// The descriptor's bytes 18h to 1Fh, the depth format last.
    formats: u64,
    /// Its bytes 15h (without the top bit), 16h and 17h.
    small: u32,
}

/// # Safety
/// `at` can be read.
unsafe fn read<T: Copy>(at: usize) -> T {
    // SAFETY: by contract. Volatile: other threads of the title's may write it.
    unsafe { (at as *const T).read_volatile() }
}

impl Tables {
    fn of(base: usize) -> Self {
        let table = |(at, len): (usize, usize)| (base + at, len);
        Self {
            size: base + TABLE_SIZE,
            table: base + TABLE,
            blend: table(BLEND),
            depth: table(DEPTH),
            raster: table(RASTER),
            no_depth: base + NO_DEPTH,
        }
    }

    /// Whether the title has its table of pipelines.
    ///
    /// # Safety
    /// The tables are mapped.
    unsafe fn there(&self) -> bool {
        // SAFETY: by contract.
        unsafe { read::<u32>(self.size) != 0 && read::<usize>(self.table) != 0 }
    }

    /// What the lookup would hash for `desc`; `None` for a descriptor that is the title's to look up.
    ///
    /// # Safety
    /// The tables are mapped and `desc` is a descriptor the title gives its lookup.
    unsafe fn key(&self, desc: usize) -> Option<Key> {
        // SAFETY: by contract: these are the lookup's own reads, and no slot is read past its table.
        unsafe {
            let program = read::<usize>(desc);
            if program == 0 {
                return None;
            }
            if read::<usize>(desc + 8) != 0 {
                // A layout is given: it counts unless the vertex program says that it reads none.
                let vertex = read::<usize>(program + 8);
                if vertex != 0 && read::<u8>(vertex + 0x56) & 0x10 == 0 {
                    return None;
                }
            }
            let formats = read::<u64>(desc + 0x18);
            let state = |(at, len): (usize, usize), slot: usize| {
                let state = if slot < len { read::<usize>(at + slot * 8) } else { 0 };
                (state != 0).then(|| read::<u64>(state + 8))
            };
            let depth_slot: u16 = if formats >> 56 == 0 { read(self.no_depth) } else { read(desc + 0x12) };
            let [low, middle, high] = read::<[u8; 3]>(desc + 0x15);
            Some(Key {
                blend: state(self.blend, read::<u16>(desc + 0x10).into())?,
                depth: state(self.depth, depth_slot.into())?,
                raster: state(self.raster, read::<u8>(desc + 0x14).into())?,
                program: read(program + 0x68),
                formats,
                small: u32::from_le_bytes([low & 0x7f, middle, high, 0]),
            })
        }
    }
}

/// One kept object. An epoch of 0 means none.
#[repr(align(64))]
#[derive(Clone, Copy, Default)]
struct Kept {
    key: Key,
    epoch: u64,
    object: usize,
}

const SETS: usize = 128;

/// A thread's kept objects: two for each of [`SETS`] sums of the inputs; a third takes the place of the older.
struct Cache {
    sets: [[Kept; 2]; SETS],
    older: [u8; SETS],
}

impl Cache {
    fn new() -> Box<Self> {
        Box::new(Self { sets: [[Kept::default(); 2]; SETS], older: [0; SETS] })
    }

    fn set_of(key: &Key) -> usize {
        // Any spread will do: a key is compared whole.
        let mut sum = key.program;
        for (part, turn) in [(key.blend, 17), (key.depth, 31), (key.raster, 47)] {
            sum ^= part.rotate_left(turn);
        }
        sum ^= key.formats.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ u64::from(key.small) << 20;
        (sum.wrapping_mul(0xbf58_476d_1ce4_e5b9) >> 57) as usize % SETS
    }

    fn find(&mut self, key: &Key, epoch: u64) -> Option<usize> {
        let set = Self::set_of(key);
        let way = self.sets[set].iter().position(|k| k.epoch == epoch && k.key == *key)?;
        self.older[set] = 1 - way as u8;
        Some(self.sets[set][way].object)
    }

    fn keep(&mut self, key: Key, epoch: u64, object: usize) {
        let set = Self::set_of(&key);
        let way = self.sets[set].iter().position(|k| k.key == key).unwrap_or(self.older[set].into());
        self.sets[set][way] = Kept { key, epoch, object };
        self.older[set] = 1 - way as u8;
    }
}

thread_local! {
    /// This thread's, made at its first lookup.
    static CACHE: RefCell<Option<Box<Cache>>> = const { RefCell::new(None) };
}

/// Does `f` with this thread's kept objects, or nothing while the thread ends.
fn with_cache<R>(f: impl FnOnce(&mut Cache) -> R) -> Option<R> {
    CACHE.try_with(|c| c.try_borrow_mut().ok().map(|mut c| f(c.get_or_insert_with(Cache::new)))).ok().flatten()
}

struct State {
    epoch: AtomicU64,
    /// The table was there at the last look.
    there: AtomicBool,
    verify: AtomicBool,
    checked: AtomicU64,
    differed: AtomicU64,
    reported_ms: AtomicU64,
}

impl State {
    const fn new() -> Self {
        Self {
            epoch: AtomicU64::new(1),
            there: AtomicBool::new(false),
            verify: AtomicBool::new(false),
            checked: AtomicU64::new(0),
            differed: AtomicU64::new(0),
            reported_ms: AtomicU64::new(0),
        }
    }

    fn next_epoch(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// A kept object beside the title's answer.
    fn compare(&self, kept: usize, given: usize) {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        let checked = self.checked.fetch_add(1, Ordering::Relaxed) + 1;
        if kept != given {
            let n = self.differed.fetch_add(1, Ordering::Relaxed) + 1;
            if n <= 16 {
                tracing::warn!("kept pipelines: {kept:#x} was kept and the title gives {given:#x} ({n} so far; {SWITCH}=verify)");
            }
        }
        let now = START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64;
        let last = self.reported_ms.load(Ordering::Relaxed);
        if now >= last + REPORT_EVERY_MS
            && self.reported_ms.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_ok()
        {
            let differed = self.differed.load(Ordering::Relaxed);
            tracing::info!(checked, differed, "kept pipelines: kept objects compared with the title's ({SWITCH}=verify)");
        }
    }

    /// The object for `desc`; `title` is the title's lookup of it.
    ///
    /// # Safety
    /// As [`Tables::key`].
    unsafe fn look_up(&self, tables: &Tables, desc: usize, at_once: bool, title: impl Fn() -> usize) -> usize {
        if at_once {
            return title();
        }
        // SAFETY: by contract, here and below.
        if !unsafe { tables.there() } {
            if self.there.swap(false, Ordering::AcqRel) {
                self.next_epoch();
            }
            return title();
        }
        if !self.there.load(Ordering::Relaxed) {
            self.there.store(true, Ordering::Release);
        }
        let epoch = self.epoch.load(Ordering::Acquire);
        // SAFETY: as above.
        let Some(key) = (unsafe { tables.key(desc) }) else {
            return title();
        };
        if let Some(kept) = with_cache(|c| c.find(&key, epoch)).flatten() {
            if !self.verify.load(Ordering::Relaxed) {
                return kept;
            }
            let given = title();
            // A teardown in between explains any difference.
            if self.epoch.load(Ordering::Acquire) == epoch {
                self.compare(kept, given);
            }
            return given;
        }
        let object = title();
        // SAFETY: as above.
        let same = unsafe { tables.there() && tables.key(desc) == Some(key) };
        if object != 0 && same && self.epoch.load(Ordering::Acquire) == epoch {
            with_cache(|c| c.keep(key, epoch, object));
        }
        object
    }
}

static STATE: State = State::new();
static BASE: AtomicUsize = AtomicUsize::new(0);
static TITLE_LOOKUP: AtomicUsize = AtomicUsize::new(0);
static TITLE_TEARDOWN: AtomicUsize = AtomicUsize::new(0);

type Function = extern "system" fn(usize, usize, usize, usize) -> usize;

/// In place of the title's lookup `(descriptor, at once)`; the other two registers are passed on.
extern "system" fn looked_up(desc: usize, at_once: usize, c: usize, d: usize) -> usize {
    // SAFETY: the detour stored the title's function before the first call came here.
    let title: Function = unsafe { std::mem::transmute(TITLE_LOOKUP.load(Ordering::Acquire)) };
    let tables = Tables::of(BASE.load(Ordering::Relaxed));
    // SAFETY: the title's descriptor and tables. The switch is the register's low byte.
    unsafe { STATE.look_up(&tables, desc, at_once as u8 != 0, || title(desc, at_once, c, d)) }
}

/// In place of the title's teardown.
extern "system" fn torn_down(a: usize, b: usize, c: usize, d: usize) -> usize {
    STATE.next_epoch();
    // SAFETY: as in `looked_up`.
    let title: Function = unsafe { std::mem::transmute(TITLE_TEARDOWN.load(Ordering::Acquire)) };
    let answer = title(a, b, c, d);
    STATE.next_epoch();
    answer
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Off,
    On,
    Verify,
}

fn mode(value: Option<&str>) -> Mode {
    match value.map(str::trim) {
        Some("1" | "on" | "true" | "yes") => Mode::On,
        Some("verify") => Mode::Verify,
        _ => Mode::Off,
    }
}

/// Places the lookup if [`SWITCH`] asks for it and the title's code is the code known; `size` is the image's.
///
/// # Safety
/// The title's image is mapped at `base` for `size` bytes and stays mapped; no thread runs its code yet.
pub unsafe fn install(base: usize, size: usize) {
    let mode = mode(std::env::var(SWITCH).ok().as_deref());
    if mode == Mode::Off {
        return;
    }
    if size < NO_DEPTH + 2 {
        tracing::warn!(size, "kept pipelines: the image is too small to be the known build");
        return;
    }
    for (at, code) in [(LOOKUP_AT, &LOOKUP[..]), (TEARDOWN_AT, &TEARDOWN[..])] {
        // SAFETY: inside the image, by contract.
        if unsafe { std::slice::from_raw_parts((base + at) as *const u8, code.len()) } != code {
            tracing::warn!("kept pipelines: nothing placed: {}", DetourError::OtherCode(base + at));
            return;
        }
    }
    BASE.store(base, Ordering::Relaxed);
    STATE.verify.store(mode == Mode::Verify, Ordering::Relaxed);
    // The teardown first: nothing is kept before its epoch can move.
    // SAFETY: whole pushes at the entries of two functions, hooks of their signatures, no title thread yet.
    let placed = unsafe {
        detour(base + TEARDOWN_AT, &TEARDOWN[..MOVED], &[], torn_down as *const () as usize, &TITLE_TEARDOWN)
            .and_then(|()| detour(base + LOOKUP_AT, &LOOKUP[..MOVED], &[], looked_up as *const () as usize, &TITLE_LOOKUP))
    };
    match placed {
        Ok(()) => tracing::info!(?mode, "kept pipelines: each thread keeps the pipeline objects it asked for ({SWITCH})"),
        Err(e) => tracing::warn!("kept pipelines: not placed: {e}"),
    }
}

#[cfg(test)]
mod tests;
