//! Persistent on-disk DirectStorage decode store (`WINMAC_DSTORAGE_STORE=1`,
//! off by default).
//!
//! Caches decoded BCPack (including zlib+BCPack) and plain-ZLIB file-backed
//! payloads in `<cache_dir>/dstorage-store/` (`data.bin` + `index.bin`) so
//! repeat runs skip Rosetta 2 CPU decompression. Uses a 16-shard `RwLock`
//! in-memory index, BLAKE3 keys, CRC32 payload verification, batched background
//! writes (`WRITE_BATCH_MAX = 32` or `16 MiB`), and per-kind byte caps (default
//! 4 GiB each, configurable via `WINMAC_DSTORAGE_STORE_BCPACK_MB` and
//! `WINMAC_DSTORAGE_STORE_ZLIB_MB`).
//!
//! `WINMAC_DSTORAGE_STORE=bcpack` keeps the BCPack kind alone, which takes by
//! far the longest to unpack (on native ARM64 its decoder has no vector form),
//! and packs an entry again with LZ4 where that saves an eighth or more. The
//! store fills while the title is played, from what it reads; the title's own
//! files are only read. When the store is full it stays as it is, so that the
//! disk is written at most once over; only one whose content is of little use
//! any more ([`Shared::of_little_use`]: the title's files were updated) is
//! emptied and filled again, once a session at most. What an entry was unpacked
//! from is in its key, so an entry of an older file is never found.
//!
//! **What may go wrong, and what is done.** `data.bin` is only appended to and
//! `index.bin` names what is good in it. A session that ended in the middle of
//! a write leaves bytes in `data.bin` no record names (cut off at the next
//! start), a torn record at the end of `index.bin` (cut off too), or records
//! whose bytes never reached the disk (their checksum differs: unpacked from
//! the title's files as ever). A write that fails ends the writing for the
//! session, as what follows would no longer lie where the index says. One
//! process writes: a second one started beside it goes without the store.
//! Writing also stops while the disk has less than [`DISK_LEFT`] free.
#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, OnceLock, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use super::dscache::FileId;

const SHARDS: usize = 16;
/// With the packing of an entry in its record ([`Codec`], and the length it
/// unpacks to). A WinMac from before resets a store that says so.
const INDEX_MAGIC: &[u8; 8] = b"WMDS0002";
/// Before it: every entry as it is. Taken over.
const INDEX_MAGIC_RAW: &[u8; 8] = b"WMDS0001";
const RECORD_BYTES: usize = 56;
const WRITE_QUEUE_CAP: usize = 128;
/// Bytes that may wait for the writer: past this a payload is not kept (it is
/// offered again the next time it is unpacked). 128 payloads of the title's
/// larger reads would be hundreds of MiB.
const WRITE_QUEUE_BYTES: u64 = 64 << 20;
/// Handles on `data.bin` for reading. Windows runs the reads of one handle
/// one after another, and the storage workers read side by side.
const READERS: usize = 8;
/// Look-ups before the store may be judged ([`Shared::of_little_use`]).
const FAIR_TRIAL: u64 = 4096;
/// Free space the store leaves on its disk.
const DISK_LEFT: u64 = 10 << 30;
const WRITE_BATCH_MAX: usize = 32;
const WRITE_BATCH_BYTES: usize = 16 << 20;
const DEFAULT_CAP_MB: u64 = 4096;
const MIN_CAP_MB: u64 = 64;
const MAX_CAP_MB: u64 = 32768;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Kind {
    BcPack = 1,
    Zlib = 2,
}

impl Kind {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::BcPack),
            2 => Some(Self::Zlib),
            _ => None,
        }
    }
}

/// How an entry lies in `data.bin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Codec {
    Raw = 0,
    /// One LZ4 block.
    Lz4 = 1,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    offset: u64,
    /// Its bytes in `data.bin`, which `crc32` is of.
    len: u32,
    /// Its bytes unpacked.
    full: u32,
    codec: Codec,
    crc32: u32,
    kind: Kind,
}

enum WriteJob {
    Put { key: [u8; 32], kind: Kind, payload: Vec<u8> },
    /// Empty the store and start over.
    StartOver,
}

impl WriteJob {
    fn len(&self) -> usize {
        match self {
            WriteJob::Put { payload, .. } => payload.len(),
            WriteJob::StartOver => 0,
        }
    }
}

struct Shared {
    shards: [RwLock<HashMap<[u8; 32], Entry>>; SHARDS],
    readers: Vec<File>,
    /// Bytes waiting for the writer.
    waiting: AtomicU64,
    /// Nothing more is written this session (a write failed, or the disk is
    /// nearly full).
    closed: AtomicBool,
    /// Entries are packed with LZ4 (`WINMAC_DSTORAGE_STORE=bcpack`).
    pack: bool,
    /// Reads looked up this session, and whether it has started over.
    asked: AtomicU64,
    started_over: AtomicBool,
    bcpack_bytes: AtomicU64,
    zlib_bytes: AtomicU64,
    bcpack_cap: u64,
    zlib_cap: u64,
    hits: AtomicU64,
    misses: AtomicU64,
    corrupt: AtomicU64,
}

impl Shared {
    fn shard_of(key: &[u8; 32]) -> usize {
        usize::from(key[0]) & (SHARDS - 1)
    }

    fn contains(&self, key: &[u8; 32]) -> bool {
        let shard = Shared::shard_of(key);
        self.shards[shard]
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(key)
    }

    fn over_cap(&self, kind: Kind, extra: u64) -> bool {
        match kind {
            Kind::BcPack => self.bcpack_bytes.load(Relaxed).saturating_add(extra) > self.bcpack_cap,
            Kind::Zlib => self.zlib_bytes.load(Relaxed).saturating_add(extra) > self.zlib_cap,
        }
    }

    /// After [`FAIR_TRIAL`] look-ups this session fewer than one in ten was
    /// answered.
    fn of_little_use(&self) -> bool {
        let asked = self.asked.load(Relaxed);
        asked >= FAIR_TRIAL && self.hits.load(Relaxed) * 10 < asked
    }

    /// This thread's handle on `data.bin`.
    fn reader(&self) -> &File {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        thread_local! {
            static MINE: usize = NEXT.fetch_add(1, Relaxed);
        }
        &self.readers[MINE.with(|&i| i) % self.readers.len()]
    }

    fn note_dropped(&self, kind: Kind, bytes: u64) {
        let count = match kind {
            Kind::BcPack => &self.bcpack_bytes,
            Kind::Zlib => &self.zlib_bytes,
        };
        let _ = count.fetch_update(Relaxed, Relaxed, |b| Some(b.saturating_sub(bytes)));
    }

    fn note_stored(&self, kind: Kind, bytes: u64) {
        match kind {
            Kind::BcPack => {
                self.bcpack_bytes.fetch_add(bytes, Relaxed);
            }
            Kind::Zlib => {
                self.zlib_bytes.fetch_add(bytes, Relaxed);
            }
        }
    }
}

pub(crate) struct Store {
    shared: Arc<Shared>,
    tx: SyncSender<WriteJob>,
}

impl Store {
    fn open(dir: &Path, bcpack_cap: u64, zlib_cap: u64, pack: bool) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let data_path = dir.join("data.bin");
        let index_path = dir.join("index.bin");

        // Denied to every other writer first: two processes appending to one
        // file would each overwrite what the other's index names.
        let data_file = open_writer(&data_path)?;
        let mut index_file = open_writer(&index_path)?;
        let data_len = data_file.metadata()?.len();
        let readers = (0..READERS)
            .map(|_| OpenOptions::new().read(true).open(&data_path))
            .collect::<io::Result<Vec<_>>>()?;

        let shards: [RwLock<HashMap<[u8; 32], Entry>>; SHARDS] =
            std::array::from_fn(|_| RwLock::new(HashMap::new()));
        let mut bcpack_bytes = 0u64;
        let mut zlib_bytes = 0u64;

        let mut raw = Vec::new();
        index_file.read_to_end(&mut raw)?;
        // Where the records, and the bytes they name, end.
        let mut index_end = 0u64;
        let mut data_end = 0u64;
        let packed = raw.strip_prefix(INDEX_MAGIC);
        if let Some(body) = packed.or_else(|| raw.strip_prefix(INDEX_MAGIC_RAW)) {
            for chunk in body.chunks_exact(RECORD_BYTES) {
                let mut key = [0u8; 32];
                key.copy_from_slice(&chunk[0..32]);
                let offset = u64::from_le_bytes(chunk[32..40].try_into().unwrap());
                let len = u32::from_le_bytes(chunk[40..44].try_into().unwrap());
                let crc32 = u32::from_le_bytes(chunk[44..48].try_into().unwrap());
                let Some(kind) = Kind::from_u8(chunk[48]) else {
                    continue;
                };
                let (codec, full) = match chunk[49] {
                    _ if packed.is_none() => (Codec::Raw, len),
                    0 => (Codec::Raw, len),
                    1 => (Codec::Lz4, u32::from_le_bytes(chunk[52..56].try_into().unwrap())),
                    _ => continue,
                };
                let end = offset.saturating_add(u64::from(len));
                if end > data_len {
                    continue;
                }
                data_end = data_end.max(end);
                // A key told twice: the later record is the good one.
                let old = shards[Shared::shard_of(&key)]
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key, Entry { offset, len, full, codec, crc32, kind });
                let (now, before) = (u64::from(len), old.map_or(0, |e| u64::from(e.len)));
                match kind {
                    Kind::BcPack => bcpack_bytes = (bcpack_bytes + now).saturating_sub(before),
                    Kind::Zlib => zlib_bytes = (zlib_bytes + now).saturating_sub(before),
                }
            }
            index_end = (INDEX_MAGIC.len() + body.len() / RECORD_BYTES * RECORD_BYTES) as u64;
        }
        if packed.is_none() {
            // New, not an index of ours (start over), or the form before.
            write_all_at(&index_file, 0, INDEX_MAGIC)?;
            index_end = index_end.max(INDEX_MAGIC.len() as u64);
        }
        // Cuts off a torn record, and data no record names, which would
        // otherwise take up the disk for good without counting to the cap.
        if (raw.len() as u64) > index_end {
            index_file.set_len(index_end)?;
        }
        if data_len > data_end {
            data_file.set_len(data_end)?;
        }

        let shared = Arc::new(Shared {
            shards,
            readers,
            waiting: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            pack,
            asked: AtomicU64::new(0),
            started_over: AtomicBool::new(false),
            bcpack_bytes: AtomicU64::new(bcpack_bytes),
            zlib_bytes: AtomicU64::new(zlib_bytes),
            bcpack_cap,
            zlib_cap,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            corrupt: AtomicU64::new(0),
        });

        let (tx, rx) = mpsc::sync_channel(WRITE_QUEUE_CAP);
        let worker_shared = shared.clone();
        let dir = dir.to_path_buf();
        let _ = thread::Builder::new()
            .name("winmac-dsstore".into())
            .spawn(move || {
                writer_priority();
                let left = move || disk_free(&dir);
                writer_loop(rx, worker_shared, (data_file, data_end), (index_file, index_end), left);
            });

        Ok(Self { shared, tx })
    }

    pub(crate) fn contains(&self, key: &[u8; 32]) -> bool {
        self.shared.asked.fetch_add(1, Relaxed);
        self.shared.contains(key)
    }

    fn entries(&self) -> usize {
        self.shared.shards.iter().map(|s| s.read().unwrap_or_else(|e| e.into_inner()).len()).sum()
    }

    /// The store's line, once a minute while reads are asked of it.
    pub(crate) fn maybe_log(&self) {
        static LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
        {
            let Ok(mut last) = LAST.try_lock() else { return };
            if last.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(60) {
                return;
            }
            *last = Some(Instant::now());
        }
        let load = |n: &AtomicU64| n.load(Relaxed);
        let decoded = TIMES.decoded.each_ref().map(|d| d.each_ref().map(load));
        let answered = TIMES.answered.each_ref().map(load);
        let (spared_ms, unknown) = would_have_taken(&decoded, &answered);
        let unpack_ms = load(&TIMES.unpack_ns) as f64 / 1e6;
        let mb = |b: u64| b as f64 / 1048576.0;
        tracing::info!(
            asked = load(&self.shared.asked),
            hits = load(&self.shared.hits),
            damaged = load(&self.shared.corrupt),
            hit_mb = format_args!("{:.1}", mb(answered.iter().sum())),
            unpacked_from_the_title_mb = format_args!("{:.1}", mb(decoded.iter().map(|d| d[0]).sum())),
            on_disk_mb = format_args!("{:.1}", mb(load(&self.shared.bcpack_bytes) + load(&self.shared.zlib_bytes))),
            entries = self.entries(),
            read_ms = format_args!("{:.0}", load(&TIMES.read_ns) as f64 / 1e6),
            unpack_ms = format_args!("{unpack_ms:.0}"),
            spared_ms = format_args!("{:.0}", spared_ms - unpack_ms),
            not_reckoned_mb = format_args!("{:.1}", mb(unknown)),
            "dstorage store: since the start (spared_ms: worker time, at this session's own unpacking speeds)"
        );
    }

    pub(crate) fn read_into(&self, key: &[u8; 32], out: &mut [u8]) -> Option<usize> {
        let shard = Shared::shard_of(key);
        let entry = {
            let guard = self.shared.shards[shard]
                .read()
                .unwrap_or_else(|e| e.into_inner());
            *guard.get(key)?
        };
        let (len, full) = (entry.len as usize, entry.full as usize);
        if full > out.len() {
            return None;
        }
        thread_local! {
            static PACKED: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        let started = Instant::now();
        let mut read = Duration::ZERO;
        let mut good = |bytes: &mut [u8]| {
            let ok = read_exact_at(self.shared.reader(), entry.offset, bytes).is_ok();
            read = started.elapsed();
            ok.then(|| crc32(bytes) == entry.crc32)
        };
        // The checksum is of the packed bytes, so nothing of a damaged packed
        // entry reaches the destination.
        let good = match entry.codec {
            Codec::Raw => good(&mut out[..len]),
            Codec::Lz4 => PACKED.with_borrow_mut(|packed| {
                packed.resize(len, 0);
                let good = good(packed).map(|same| {
                    same && lz4_flex::block::decompress_into(packed, &mut out[..full]).is_ok_and(|n| n == full)
                });
                if packed.capacity() > 1 << 20 {
                    *packed = Vec::new();
                }
                good
            }),
        };
        let Some(good) = good else {
            self.shared.misses.fetch_add(1, Relaxed);
            return None;
        };
        if !good {
            self.shared.corrupt.fetch_add(1, Relaxed);
            let gone = self.shared.shards[shard]
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove(key);
            if let Some(gone) = gone {
                self.shared.note_dropped(gone.kind, u64::from(gone.len));
            }
            return None;
        }
        self.shared.hits.fetch_add(1, Relaxed);
        TIMES.read_ns.fetch_add(read.as_nanos() as u64, Relaxed);
        TIMES.unpack_ns.fetch_add((started.elapsed() - read).as_nanos() as u64, Relaxed);
        Some(full)
    }

    pub(crate) fn put(&self, key: [u8; 32], kind: Kind, payload: &[u8]) {
        let Ok(len) = u32::try_from(payload.len()) else {
            return;
        };
        // One that is packed again may still fit; the writer knows.
        let least = if self.shared.pack { u64::from(len / 4) } else { u64::from(len) };
        if len == 0 {
            return;
        }
        if self.shared.over_cap(kind, least) {
            if self.shared.pack
                && self.shared.of_little_use()
                && !self.shared.started_over.swap(true, Relaxed)
            {
                let _ = self.tx.try_send(WriteJob::StartOver);
            }
            return;
        }
        if self.shared.closed.load(Relaxed) || self.shared.contains(&key) {
            return;
        }
        let bytes = u64::from(len);
        if self.shared.waiting.fetch_add(bytes, Relaxed) + bytes > WRITE_QUEUE_BYTES {
            self.shared.waiting.fetch_sub(bytes, Relaxed);
            return;
        }
        let job = WriteJob::Put {
            key,
            kind,
            payload: payload.to_vec(),
        };
        if self.tx.try_send(job).is_err() {
            self.shared.waiting.fetch_sub(bytes, Relaxed);
        }
    }
}

fn writer_loop(
    rx: Receiver<WriteJob>,
    shared: Arc<Shared>,
    (data_file, mut data_offset): (File, u64),
    (index_file, mut index_offset): (File, u64),
    left: impl Fn() -> Option<u64>,
) {
    // The first look at the disk comes with the first batch.
    let mut until_look = 0u64;
    let mut packed = Vec::new();
    let mut batch: Vec<WriteJob> = Vec::with_capacity(WRITE_BATCH_MAX);
    let mut index_buf: Vec<u8> = Vec::with_capacity(WRITE_BATCH_MAX * RECORD_BYTES);
    loop {
        let Ok(first) = rx.recv() else {
            return;
        };
        batch.clear();
        let mut batch_bytes = first.len();
        batch.push(first);
        while batch.len() < WRITE_BATCH_MAX && batch_bytes < WRITE_BATCH_BYTES {
            match rx.try_recv() {
                Ok(job) => {
                    batch_bytes += job.len();
                    batch.push(job);
                }
                Err(_) => break,
            }
        }
        index_buf.clear();
        let mut published: Vec<([u8; 32], Kind, Entry)> = Vec::with_capacity(batch.len());
        let taken: u64 = batch.iter().map(|j| j.len() as u64).sum();
        shared.waiting.fetch_sub(taken, Relaxed);
        if shared.closed.load(Relaxed) {
            continue;
        }
        if until_look < taken {
            if left().is_some_and(|free| free < DISK_LEFT) {
                tracing::warn!("dstorage store: the disk is nearly full; nothing more is stored this session");
                shared.closed.store(true, Relaxed);
                continue;
            }
            until_look = 256 << 20;
        }
        until_look = until_look.saturating_sub(taken);
        let mut io_failed = false;
        let mut start_over = false;
        // The enqueue check can race earlier jobs. Only this writer publishes
        // entries, and the shared byte counts exclude the current batch.
        let (mut bcpack, mut zlib) = (0u64, 0u64);
        for job in batch.drain(..) {
            let (job_key, job_kind, payload) = match job {
                WriteJob::Put { key, kind, payload } => (key, kind, payload),
                WriteJob::StartOver => {
                    start_over = true;
                    continue;
                }
            };
            if start_over
                || published.iter().any(|(key, _, _)| *key == job_key)
                || shared.contains(&job_key)
            {
                continue;
            }
            let (codec, bytes) = match shared.pack.then(|| pack(&payload, &mut packed)).flatten() {
                Some(bytes) => (Codec::Lz4, bytes),
                None => (Codec::Raw, &payload[..]),
            };
            let len = bytes.len() as u64;
            let pending = match job_kind {
                Kind::BcPack => &mut bcpack,
                Kind::Zlib => &mut zlib,
            };
            if shared.over_cap(job_kind, *pending + len) {
                continue;
            }
            *pending += len;
            let offset = data_offset;
            if write_all_at(&data_file, offset, bytes).is_err() {
                io_failed = true;
                break;
            }
            data_offset = data_offset.saturating_add(len);
            let mut rec = [0u8; RECORD_BYTES];
            rec[0..32].copy_from_slice(&job_key);
            rec[32..40].copy_from_slice(&offset.to_le_bytes());
            rec[40..44].copy_from_slice(&(len as u32).to_le_bytes());
            let crc32 = crc32(bytes);
            rec[44..48].copy_from_slice(&crc32.to_le_bytes());
            rec[48] = job_kind as u8;
            rec[49] = codec as u8;
            rec[52..56].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            index_buf.extend_from_slice(&rec);
            published.push((
                job_key,
                job_kind,
                Entry {
                    offset,
                    len: len as u32,
                    full: payload.len() as u32,
                    codec,
                    crc32,
                    kind: job_kind,
                },
            ));
        }
        if !io_failed && !published.is_empty() {
            io_failed = write_all_at(&index_file, index_offset, &index_buf).is_err();
            index_offset += index_buf.len() as u64;
        }
        if io_failed {
            tracing::warn!("dstorage store: a write failed; nothing more is stored this session");
            shared.closed.store(true, Relaxed);
            continue;
        }
        for (key, kind, entry) in published {
            let shard = Shared::shard_of(&key);
            let inserted = shared.shards[shard]
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, entry)
                .is_none();
            if inserted {
                shared.note_stored(kind, u64::from(entry.len));
            }
        }
        if start_over {
            // No entry first, so that no new read begins; one under way finds
            // other bytes than its checksum and unpacks the title's instead.
            for shard in &shared.shards {
                shard.write().unwrap_or_else(|e| e.into_inner()).clear();
            }
            (index_offset, data_offset) = (INDEX_MAGIC.len() as u64, 0);
            if index_file.set_len(index_offset).is_err() || data_file.set_len(0).is_err() {
                shared.closed.store(true, Relaxed);
            }
            shared.bcpack_bytes.store(0, Relaxed);
            shared.zlib_bytes.store(0, Relaxed);
            tracing::info!("dstorage store: full of what is not read any more; emptied to start over");
        }
    }
}

/// `payload` as one LZ4 block in `into`, if that saves an eighth or more.
fn pack<'a>(payload: &[u8], into: &'a mut Vec<u8>) -> Option<&'a [u8]> {
    into.resize(lz4_flex::block::get_maximum_output_size(payload.len()), 0);
    let n = lz4_flex::block::compress_into(payload, into).ok()?;
    (n <= payload.len() - payload.len() / 8).then(|| &into[..n])
}

/// What this session measured: by BCPack format, bytes unpacked from the
/// title's packing with the time that took, and bytes the store answered; and
/// what the answers took, reading and unpacking.
struct Times {
    decoded: [[AtomicU64; 2]; 8],
    answered: [AtomicU64; 8],
    read_ns: AtomicU64,
    unpack_ns: AtomicU64,
}

static TIMES: Times = Times {
    decoded: [const { [const { AtomicU64::new(0) }; 2] }; 8],
    answered: [const { AtomicU64::new(0) }; 8],
    read_ns: AtomicU64::new(0),
    unpack_ns: AtomicU64::new(0),
};

/// `bytes` of format `bc` (0: zlib alone) were unpacked from the title's
/// packing in `took`, reading the file left out.
pub(crate) fn note_decoded(bc: u8, bytes: usize, took: Duration) {
    let [n, ns] = &TIMES.decoded[usize::from(bc & 7)];
    n.fetch_add(bytes as u64, Relaxed);
    ns.fetch_add(took.as_nanos() as u64, Relaxed);
}

/// The store answered `bytes` of format `bc`.
pub(crate) fn note_answered(bc: u8, bytes: usize) {
    TIMES.answered[usize::from(bc & 7)].fetch_add(bytes as u64, Relaxed);
}

/// The milliseconds the answered bytes would have taken at the speeds this
/// session unpacked their formats at, and the bytes of formats it unpacked too
/// little of (under 1 MiB) to say.
fn would_have_taken(decoded: &[[u64; 2]; 8], answered: &[u64; 8]) -> (f64, u64) {
    let (mut ms, mut unknown) = (0.0, 0);
    for (&[bytes, ns], &hit) in decoded.iter().zip(answered) {
        if bytes >= 1 << 20 {
            ms += hit as f64 * (ns as f64 / bytes as f64) / 1e6;
        } else {
            unknown += hit;
        }
    }
    (ms, unknown)
}

/// A file to append to that no other process may write while it is open.
fn open_writer(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        options.share_mode(FILE_SHARE_READ);
    }
    options.open(path)
}

/// The storage writer runs behind the title's threads.
fn writer_priority() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        // SAFETY: the pseudo-handle is this thread.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
    }
}

/// Bytes free on the disk `dir` lies on; none if it cannot be told.
fn disk_free(dir: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let path: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut free = 0u64;
        // SAFETY: a NUL-terminated path, and a place for the one answer asked for.
        let ok = unsafe {
            GetDiskFreeSpaceExW(path.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut())
        };
        (ok != 0).then_some(free)
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        None
    }
}

/// At its place, not at the handle's position: a write that failed half way
/// moves no later one.
fn write_all_at(file: &File, mut offset: u64, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_write(file, bytes, offset)?;
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::write_at(file, bytes, offset)?;
        if n == 0 {
            return Err(io::Error::from(io::ErrorKind::WriteZero));
        }
        offset += n as u64;
        bytes = &bytes[n..];
    }
    Ok(())
}

#[cfg(windows)]
fn read_exact_at(file: &File, mut offset: u64, mut buf: &mut [u8]) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = file.seek_read(buf, offset)?;
        if n == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
        offset += n as u64;
        buf = &mut buf[n..];
    }
    Ok(())
}

#[cfg(unix)]
fn read_exact_at(file: &File, mut offset: u64, mut buf: &mut [u8]) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    while !buf.is_empty() {
        let n = file.read_at(buf, offset)?;
        if n == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
        offset += n as u64;
        buf = &mut buf[n..];
    }
    Ok(())
}

/// The usual CRC-32, sixteen bytes a step: a byte a step takes nine
/// times as long (2.2 ms a MiB against 0.24 on a Xeon).
fn crc32(bytes: &[u8]) -> u32 {
    const fn tables() -> [[u32; 256]; 16] {
        let mut t = [[0u32; 256]; 16];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut bit = 0;
            while bit < 8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                bit += 1;
            }
            t[0][i] = c;
            i += 1;
        }
        let mut n = 1;
        while n < 16 {
            let mut i = 0;
            while i < 256 {
                let c = t[n - 1][i];
                t[n][i] = t[0][(c & 0xFF) as usize] ^ (c >> 8);
                i += 1;
            }
            n += 1;
        }
        t
    }
    static TABLES: [[u32; 256]; 16] = tables();
    let mut c = 0xFFFF_FFFFu32;
    let (steps, rest) = bytes.as_chunks::<16>();
    for step in steps {
        let mut x = *step;
        for (b, k) in x.iter_mut().zip(c.to_le_bytes()) {
            *b ^= k;
        }
        c = 0;
        for (i, &b) in x.iter().enumerate() {
            c ^= TABLES[15 - i][usize::from(b)];
        }
    }
    for &b in rest {
        c = TABLES[0][((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8);
    }
    !c
}

pub(crate) fn make_key(
    kind: Kind,
    file: &FileId,
    offset: u64,
    sizes: [u32; 3],
    flags: u64,
) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(&[kind as u8]);
    file.hash_into(&mut h);
    h.update(&offset.to_le_bytes());
    for s in sizes {
        h.update(&s.to_le_bytes());
    }
    h.update(&flags.to_le_bytes());
    *h.finalize().as_bytes()
}

fn parse_cap(var: &str) -> u64 {
    std::env::var(var)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_CAP_MB)
        .clamp(MIN_CAP_MB, MAX_CAP_MB)
        << 20
}

fn store_dir() -> Option<PathBuf> {
    winmac_core::Config::load()
        .ok()?
        .cache_subdir("dstorage-store")
        .ok()
}

/// What the store keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Off,
    /// `1`: BCPack and plain zlib payloads, as they are.
    Both,
    /// `bcpack`: BCPack payloads alone, packed with LZ4.
    BcPack,
}

fn mode_of(value: Option<&str>) -> Mode {
    match value {
        Some("1") => Mode::Both,
        Some("bcpack") => Mode::BcPack,
        _ => Mode::Off,
    }
}

/// `WINMAC_DSTORAGE_STORE=1` or `bcpack` (off by default): persistent on-disk
/// decode store for DirectStorage payloads.
fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| mode_of(std::env::var("WINMAC_DSTORAGE_STORE").ok().as_deref()))
}

pub(crate) fn on() -> bool {
    mode() != Mode::Off
}

/// Whether payloads of `kind` go through the store.
pub(crate) fn keeps(kind: Kind) -> bool {
    match mode() {
        Mode::Off => false,
        Mode::Both => true,
        Mode::BcPack => kind == Kind::BcPack,
    }
}

pub(crate) fn global() -> Option<&'static Store> {
    if !on() {
        return None;
    }
    static STORE: OnceLock<Option<Store>> = OnceLock::new();
    STORE
        .get_or_init(|| {
            let dir = store_dir()?;
            let bcpack_cap = parse_cap("WINMAC_DSTORAGE_STORE_BCPACK_MB");
            let zlib_cap = parse_cap("WINMAC_DSTORAGE_STORE_ZLIB_MB");
            match Store::open(&dir, bcpack_cap, zlib_cap, mode() == Mode::BcPack) {
                Ok(store) => {
                    tracing::info!(
                        dir = %dir.display(),
                        bcpack_mb = bcpack_cap >> 20,
                        zlib_mb = zlib_cap >> 20,
                        keeps = ?mode(),
                        entries = store.entries(),
                        "WINMAC_DSTORAGE_STORE: persistent DirectStorage decode store enabled"
                    );
                    Some(store)
                }
                Err(error) => {
                    tracing::warn!(%error, "dstorage store: failed to open; continuing without disk cache");
                    None
                }
            }
        })
        .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_for_key(store: &Store, key: &[u8; 32], out: &mut [u8]) -> Option<usize> {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Some(n) = store.read_into(key, out) {
                return Some(n);
            }
            thread::sleep(Duration::from_millis(5));
        }
        None
    }

    #[test]
    fn round_trip_persists_across_reopen_and_detects_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let file_id = FileId::new("G:\\data\\chunk.rpf", 12345, 99);
        let key = make_key(Kind::Zlib, &file_id, 4096, [100, 0, 12], 1);
        let payload = b"hello world!";
        {
            let store = Store::open(dir.path(), 1 << 20, 1 << 20, false).unwrap();
            store.put(key, Kind::Zlib, payload);
            let mut buf = vec![0u8; payload.len()];
            assert_eq!(wait_for_key(&store, &key, &mut buf), Some(payload.len()));
            assert_eq!(&buf, payload);
        }
        // Reopen and verify persistence from index.bin + data.bin.
        {
            let store = open_after(dir.path(), 1 << 20);
            let mut buf = vec![0u8; payload.len()];
            assert_eq!(store.read_into(&key, &mut buf), Some(payload.len()));
            assert_eq!(&buf, payload);
        }
        // Corrupt a byte in data.bin and verify CRC32 rejection.
        {
            let mut raw = std::fs::read(dir.path().join("data.bin")).unwrap();
            raw[0] ^= 0xFF;
            rewrite(dir.path(), "data.bin", &raw);
            let store = open_after(dir.path(), 1 << 20);
            let mut buf = vec![0u8; payload.len()];
            assert_eq!(store.read_into(&key, &mut buf), None);
        }
    }

    /// A writer's handle once the store's own writer has let go of the file.
    fn reopen(dir: &Path, name: &str) -> File {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match open_writer(&dir.join(name)) {
                Ok(file) => return file,
                Err(e) if Instant::now() > deadline => panic!("{name}: {e}"),
                Err(_) => thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    /// Replaces a file of the store's once its writer has let go of it.
    fn rewrite(dir: &Path, name: &str, bytes: &[u8]) {
        let file = reopen(dir, name);
        file.set_len(bytes.len() as u64).unwrap();
        write_all_at(&file, 0, bytes).unwrap();
    }

    /// Opens a store once the one before it has let go of its files.
    fn open_after(dir: &Path, cap: u64) -> Store {
        open_as(dir, cap, false)
    }

    fn open_as(dir: &Path, cap: u64, pack: bool) -> Store {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match Store::open(dir, cap, cap, pack) {
                Ok(store) => return store,
                Err(e) if Instant::now() > deadline => panic!("{e}"),
                Err(_) => thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    #[test]
    fn the_checksum_is_crc32_at_every_length() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let bytes: Vec<u8> = (0..200u32).map(|i| (i * 37 + 11) as u8).collect();
        for len in 0..bytes.len() {
            let mut c = !0u32;
            for &b in &bytes[..len] {
                c ^= u32::from(b);
                for _ in 0..8 {
                    c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                }
            }
            assert_eq!(crc32(&bytes[..len]), !c, "{len}");
        }
    }

    #[test]
    fn a_torn_session_leaves_the_good_entries_and_no_dead_bytes() {
        let dir = tempfile::tempdir().unwrap();
        write_batch(dir.path(), &[(1, Kind::Zlib, 4), (2, Kind::BcPack, 5)]);
        // The next session wrote data and half a record, and ended.
        for (name, more) in [("data.bin", vec![9u8; 1000]), ("index.bin", vec![7u8; RECORD_BYTES / 2])] {
            let mut raw = std::fs::read(dir.path().join(name)).unwrap();
            raw.extend(more);
            rewrite(dir.path(), name, &raw);
        }
        let len = |name: &str| std::fs::metadata(dir.path().join(name)).unwrap().len();
        {
            let store = open_after(dir.path(), 1 << 20);
            assert_eq!((len("data.bin"), len("index.bin")), (9, (8 + 2 * RECORD_BYTES) as u64));
            let mut buf = [0u8; 8];
            assert_eq!(store.read_into(&[1; 32], &mut buf), Some(4));
            store.put([3; 32], Kind::Zlib, b"after");
            assert_eq!(wait_for_key(&store, &[3; 32], &mut buf), Some(5));
        }
        // What was written after the repair lies where its record says.
        let store = open_after(dir.path(), 1 << 20);
        let mut buf = [0u8; 8];
        for (key, want) in [([1; 32], &[1u8; 4][..]), ([2; 32], &[2; 5]), ([3; 32], b"after")] {
            assert_eq!(store.read_into(&key, &mut buf), Some(want.len()));
            assert_eq!(&buf[..want.len()], want);
        }
        assert_eq!(store.shared.zlib_bytes.load(Relaxed), 9);
        assert_eq!(store.shared.bcpack_bytes.load(Relaxed), 5);
    }

    #[test]
    fn a_lost_index_gives_the_disk_back() {
        let dir = tempfile::tempdir().unwrap();
        write_batch(dir.path(), &[(1, Kind::Zlib, 8)]);
        rewrite(dir.path(), "index.bin", b"");
        let store = open_after(dir.path(), 1 << 20);
        assert!(!store.contains(&[1; 32]));
        assert_eq!(std::fs::metadata(dir.path().join("data.bin")).unwrap().len(), 0);
    }

    #[test]
    fn a_bad_entry_stops_counting_and_is_stored_again() {
        let dir = tempfile::tempdir().unwrap();
        write_batch(dir.path(), &[(1, Kind::Zlib, 8)]);
        let mut raw = std::fs::read(dir.path().join("data.bin")).unwrap();
        raw[3] ^= 1;
        rewrite(dir.path(), "data.bin", &raw);
        // A cap of the one entry: the good copy only fits once the bad one is off the count.
        let store = open_after(dir.path(), 8);
        let mut buf = [0u8; 8];
        assert_eq!(store.read_into(&[1; 32], &mut buf), None);
        store.put([1; 32], Kind::Zlib, &[1; 8]);
        assert_eq!(wait_for_key(&store, &[1; 32], &mut buf), Some(8));
        drop(store);
        let store = open_after(dir.path(), 8);
        assert_eq!(store.read_into(&[1; 32], &mut buf), Some(8), "the later record counts");
        assert_eq!(store.shared.zlib_bytes.load(Relaxed), 8);
    }

    #[test]
    fn a_full_disk_and_a_full_queue_store_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), 1 << 30, 1 << 30, false).unwrap();
        let (tx, rx) = mpsc::sync_channel(WRITE_QUEUE_CAP);
        store.tx = tx;
        let big = vec![5u8; 24 << 20];
        for key in 1..=4 {
            store.put([key; 32], Kind::Zlib, &big);
        }
        assert_eq!(store.shared.waiting.load(Relaxed), 48 << 20, "two wait, the rest is not taken");
        let shared = store.shared.clone();
        drop(store.tx);
        let (data, index) = (reopen(dir.path(), "data.bin"), reopen(dir.path(), "index.bin"));
        writer_loop(rx, shared.clone(), (data, 0), (index, 8), || Some(DISK_LEFT - 1));
        assert!(shared.closed.load(Relaxed) && !shared.contains(&[1; 32]));
        assert_eq!(shared.waiting.load(Relaxed), 0);
        assert_eq!(std::fs::metadata(dir.path().join("data.bin")).unwrap().len(), 0);
    }

    /// Runs the writer over `store`'s queue in this thread, from the ends of its files.
    fn drain(dir: &Path, mut store: Store, fill: impl FnOnce(&Store)) -> Arc<Shared> {
        let (tx, rx) = mpsc::sync_channel(WRITE_QUEUE_CAP);
        store.tx = tx;
        fill(&store);
        let shared = store.shared.clone();
        drop(store.tx);
        let (data, index) = (reopen(dir, "data.bin"), reopen(dir, "index.bin"));
        let ends = (data.metadata().unwrap().len(), index.metadata().unwrap().len());
        writer_loop(rx, shared.clone(), (data, ends.0), (index, ends.1), || None);
        shared
    }

    /// Blocks as a texture's: a few colours, then bits that do not repeat.
    fn blocks(n: usize, seed: u32) -> Vec<u8> {
        let mut x = seed | 1;
        (0..n)
            .flat_map(|i| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let mut b = [0u8; 8];
                b[..4].copy_from_slice(&[(i / 64) as u8, 0x5a, (i / 64) as u8, 0x31]);
                b[4..].copy_from_slice(&x.to_le_bytes());
                b
            })
            .collect()
    }

    #[test]
    fn packed_entries_come_back_the_same_and_damage_never_reaches_the_reader() {
        let dir = tempfile::tempdir().unwrap();
        let (soft, hard) = (vec![[1u8, 2, 3, 4]; 4096].concat(), blocks(2048, 7)[4..].to_vec());
        let noise: Vec<u8> = blocks(4096, 9).chunks(8).flat_map(|b| b[4..].to_vec()).collect();
        drain(dir.path(), Store::open(dir.path(), 1 << 20, 0, true).unwrap(), |store| {
            store.put([1; 32], Kind::BcPack, &soft);
            store.put([2; 32], Kind::BcPack, &hard);
            store.put([3; 32], Kind::BcPack, &noise);
        });
        let store = open_as(dir.path(), 1 << 20, true);
        let entry = |key: u8| store.shared.shards[usize::from(key)].read().unwrap()[&[key; 32]];
        assert_eq!(entry(1).codec, Codec::Lz4);
        assert!(entry(1).len < 200, "{}", entry(1).len);
        assert_eq!((entry(3).codec, entry(3).len as usize), (Codec::Raw, noise.len()));
        for (key, want) in [(1, &soft), (2, &hard), (3, &noise)] {
            // A longer destination keeps what lies past the entry; a shorter one gets nothing.
            let mut out = vec![0xEE; want.len() + 5];
            assert_eq!(store.read_into(&[key; 32], &mut out), Some(want.len()));
            assert!(out[..want.len()] == want[..] && out[want.len()..] == [0xEE; 5]);
            assert_eq!(store.read_into(&[key; 32], &mut out[..want.len() - 1]), None);
        }
        let at = entry(1).offset as usize + 9;
        drop(store);
        let mut raw = std::fs::read(dir.path().join("data.bin")).unwrap();
        raw[at] ^= 0x40;
        rewrite(dir.path(), "data.bin", &raw);
        let store = open_as(dir.path(), 1 << 20, true);
        let mut out = vec![0xEE; soft.len()];
        assert_eq!(store.read_into(&[1; 32], &mut out), None);
        assert!(out.iter().all(|&b| b == 0xEE));
    }

    #[test]
    fn a_store_of_the_form_before_is_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        write_batch(dir.path(), &[(1, Kind::BcPack, 6), (2, Kind::Zlib, 7)]);
        let path = dir.path().join("index.bin");
        let mut raw = std::fs::read(&path).unwrap();
        raw[..8].copy_from_slice(INDEX_MAGIC_RAW);
        for rec in raw[8..].chunks_exact_mut(RECORD_BYTES) {
            rec[49..].fill(0);
        }
        rewrite(dir.path(), "index.bin", &raw);
        for _ in 0..2 {
            let store = open_after(dir.path(), 8);
            let mut out = [0; 8];
            assert_eq!(store.read_into(&[1; 32], &mut out), Some(6));
            assert_eq!(store.read_into(&[2; 32], &mut out), Some(7));
            assert_eq!(out[..7], [2; 7]);
        }
        assert_eq!(&std::fs::read(&path).unwrap()[..8], INDEX_MAGIC);
    }

    #[test]
    fn a_full_store_stays_unless_it_is_of_no_use_and_then_starts_over_once() {
        let dir = tempfile::tempdir().unwrap();
        let noise = |key: u8| blocks(512, u32::from(key)).chunks(8).flat_map(|b| b[4..].to_vec()).collect::<Vec<u8>>();
        let open = || open_as(dir.path(), 5000, true);
        drain(dir.path(), open(), |store| {
            for key in 1..=4 {
                store.put([key; 32], Kind::BcPack, &noise(key));
            }
        });
        // Two of 2,048 bytes fit. In use it stays, however often others are offered.
        let shared = drain(dir.path(), open(), |store| {
            assert!(store.contains(&[1; 32]) && store.contains(&[2; 32]) && !store.contains(&[3; 32]));
            let mut out = vec![0; 2048];
            for _ in 0..FAIR_TRIAL {
                assert!(store.contains(&[1; 32]));
                assert_eq!(store.read_into(&[1; 32], &mut out), Some(2048));
            }
            store.shared.bcpack_bytes.store(5000, Relaxed);
            store.put([3; 32], Kind::BcPack, &noise(3));
        });
        assert!(shared.contains(&[1; 32]) && !shared.started_over.load(Relaxed));
        // With files that changed nothing is found any more.
        let shared = drain(dir.path(), open(), |store| {
            for _ in 0..FAIR_TRIAL {
                assert!(!store.contains(&[9; 32]));
            }
            store.shared.bcpack_bytes.store(5000, Relaxed);
            store.put([3; 32], Kind::BcPack, &noise(3));
            store.put([4; 32], Kind::BcPack, &noise(4));
        });
        assert!(shared.started_over.load(Relaxed) && !shared.contains(&[1; 32]));
        assert_eq!(std::fs::metadata(dir.path().join("data.bin")).unwrap().len(), 0);
        let mut out = vec![0; 2048];
        let store = open();
        store.put([4; 32], Kind::BcPack, &noise(4));
        assert_eq!(wait_for_key(&store, &[4; 32], &mut out), Some(2048));
        assert!(out == noise(4));
    }

    #[test]
    fn only_formats_unpacked_this_session_are_reckoned() {
        let mut decoded = [[0; 2]; 8];
        let mut answered = [0; 8];
        decoded[7] = [2 << 20, 60_000_000];
        decoded[1] = [1000, 60_000_000];
        answered[7] = 4 << 20;
        answered[1] = 500;
        assert_eq!(would_have_taken(&decoded, &answered), (120.0, 500));
    }

    #[test]
    fn the_switch_names_what_is_kept() {
        assert_eq!(mode_of(None), Mode::Off);
        assert_eq!(mode_of(Some("0")), Mode::Off);
        assert_eq!(mode_of(Some("1")), Mode::Both);
        assert_eq!(mode_of(Some("bcpack")), Mode::BcPack);
    }

    #[cfg(windows)]
    #[test]
    fn a_second_process_goes_without() {
        let dir = tempfile::tempdir().unwrap();
        let _first = Store::open(dir.path(), 8, 8, false).unwrap();
        assert!(Store::open(dir.path(), 8, 8, false).is_err());
    }

    // Fill the queue before running the writer so the batch boundaries don't
    // depend on the scheduler. The original worker exits with an empty queue.
    fn write_batch(dir: &Path, jobs: &[(u8, Kind, usize)]) {
        let mut store = Store::open(dir, 8, 8, false).unwrap();
        let (tx, rx) = mpsc::sync_channel(WRITE_QUEUE_CAP);
        store.tx = tx;
        for &(key, kind, len) in jobs {
            store.put([key; 32], kind, &vec![key; len]);
        }
        drop(store.tx);
        let (data, index) = (reopen(dir, "data.bin"), reopen(dir, "index.bin"));
        writer_loop(rx, store.shared, (data, 0), (index, INDEX_MAGIC.len() as u64), || None);
    }

    #[test]
    fn batch_respects_each_cap_and_keeps_smaller_jobs_that_fit() {
        use Kind::{BcPack, Zlib};
        let dir = tempfile::tempdir().unwrap();
        write_batch(
            dir.path(),
            &[
                (1, BcPack, 5),
                (2, Zlib, 4),
                (3, BcPack, 4),
                (4, Zlib, 5),
                (5, BcPack, 3),
                (6, Zlib, 4),
            ],
        );
        assert_eq!(
            std::fs::metadata(dir.path().join("data.bin"))
                .unwrap()
                .len(),
            16
        );
        let store = open_after(dir.path(), 8);
        for (key, len) in [(1, 5), (2, 4), (5, 3), (6, 4)] {
            let mut buf = [0; 8];
            assert_eq!(store.read_into(&[key; 32], &mut buf), Some(len));
            assert_eq!(buf[..len], [key; 8][..len]);
        }
        assert!(!store.contains(&[3; 32]));
        assert!(!store.contains(&[4; 32]));
    }

    #[test]
    fn duplicate_jobs_write_once_even_across_batches() {
        let dir = tempfile::tempdir().unwrap();
        write_batch(dir.path(), &[(1, Kind::Zlib, 1); WRITE_BATCH_MAX + 1]);
        assert_eq!(
            std::fs::metadata(dir.path().join("data.bin"))
                .unwrap()
                .len(),
            1
        );
        let index = std::fs::metadata(dir.path().join("index.bin")).unwrap();
        assert_eq!(index.len(), (INDEX_MAGIC.len() + RECORD_BYTES) as u64);
    }

    #[test]
    fn over_cap_skips_storage() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), 8, 8, false).unwrap();
        let file_id = FileId::new("G:\\data\\big.rpf", 999, 1);
        let key = make_key(Kind::BcPack, &file_id, 0, [16, 0, 16], 2);
        store.put(key, Kind::BcPack, &[0x55u8; 16]);
        thread::sleep(Duration::from_millis(30));
        let mut buf = [0u8; 16];
        assert_eq!(store.read_into(&key, &mut buf), None);
    }
}
