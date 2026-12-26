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

use super::dscache::FileId;

const SHARDS: usize = 16;
const INDEX_MAGIC: &[u8; 8] = b"WMDS0001";
const RECORD_BYTES: usize = 56;
const WRITE_QUEUE_CAP: usize = 128;
/// Bytes that may wait for the writer: past this a payload is not kept (it is
/// offered again the next time it is unpacked). 128 payloads of the title's
/// larger reads would be hundreds of MiB.
const WRITE_QUEUE_BYTES: u64 = 64 << 20;
/// Handles on `data.bin` for reading. Windows runs the reads of one handle
/// one after another, and the storage workers read side by side.
const READERS: usize = 8;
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

#[derive(Clone, Copy, Debug)]
struct Entry {
    offset: u64,
    len: u32,
    crc32: u32,
    kind: Kind,
}

struct WriteJob {
    key: [u8; 32],
    kind: Kind,
    payload: Vec<u8>,
}

struct Shared {
    shards: [RwLock<HashMap<[u8; 32], Entry>>; SHARDS],
    readers: Vec<File>,
    /// Bytes waiting for the writer.
    waiting: AtomicU64,
    /// Nothing more is written this session (a write failed, or the disk is
    /// nearly full).
    closed: AtomicBool,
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
    fn open(dir: &Path, bcpack_cap: u64, zlib_cap: u64) -> io::Result<Self> {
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
        if let Some(body) = raw.strip_prefix(INDEX_MAGIC) {
            for chunk in body.chunks_exact(RECORD_BYTES) {
                let mut key = [0u8; 32];
                key.copy_from_slice(&chunk[0..32]);
                let offset = u64::from_le_bytes(chunk[32..40].try_into().unwrap());
                let len = u32::from_le_bytes(chunk[40..44].try_into().unwrap());
                let crc32 = u32::from_le_bytes(chunk[44..48].try_into().unwrap());
                let Some(kind) = Kind::from_u8(chunk[48]) else {
                    continue;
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
                    .insert(key, Entry { offset, len, crc32, kind });
                let (now, before) = (u64::from(len), old.map_or(0, |e| u64::from(e.len)));
                match kind {
                    Kind::BcPack => bcpack_bytes = (bcpack_bytes + now).saturating_sub(before),
                    Kind::Zlib => zlib_bytes = (zlib_bytes + now).saturating_sub(before),
                }
            }
            index_end = (INDEX_MAGIC.len() + body.len() / RECORD_BYTES * RECORD_BYTES) as u64;
        }
        if index_end == 0 {
            // New, or not an index of ours: start over.
            write_all_at(&index_file, 0, INDEX_MAGIC)?;
            index_end = INDEX_MAGIC.len() as u64;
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
        self.shared.contains(key)
    }

    pub(crate) fn read_into(&self, key: &[u8; 32], out: &mut [u8]) -> Option<usize> {
        let shard = Shared::shard_of(key);
        let entry = {
            let guard = self.shared.shards[shard]
                .read()
                .unwrap_or_else(|e| e.into_inner());
            *guard.get(key)?
        };
        let len = entry.len as usize;
        if len > out.len() {
            return None;
        }
        if read_exact_at(self.shared.reader(), entry.offset, &mut out[..len]).is_err() {
            self.shared.misses.fetch_add(1, Relaxed);
            return None;
        }
        if crc32(&out[..len]) != entry.crc32 {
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
        Some(len)
    }

    pub(crate) fn put(&self, key: [u8; 32], kind: Kind, payload: &[u8]) {
        let Ok(len) = u32::try_from(payload.len()) else {
            return;
        };
        if len == 0 || self.shared.over_cap(kind, u64::from(len)) {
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
        let job = WriteJob {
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
    let mut batch: Vec<WriteJob> = Vec::with_capacity(WRITE_BATCH_MAX);
    let mut index_buf: Vec<u8> = Vec::with_capacity(WRITE_BATCH_MAX * RECORD_BYTES);
    loop {
        let Ok(first) = rx.recv() else {
            return;
        };
        batch.clear();
        let mut batch_bytes = first.payload.len();
        batch.push(first);
        while batch.len() < WRITE_BATCH_MAX && batch_bytes < WRITE_BATCH_BYTES {
            match rx.try_recv() {
                Ok(job) => {
                    batch_bytes += job.payload.len();
                    batch.push(job);
                }
                Err(_) => break,
            }
        }
        index_buf.clear();
        let mut published: Vec<([u8; 32], Kind, Entry)> = Vec::with_capacity(batch.len());
        let taken: u64 = batch.iter().map(|j| j.payload.len() as u64).sum();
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
        // The enqueue check can race earlier jobs. Only this writer publishes
        // entries, and the shared byte counts exclude the current batch.
        let (mut bcpack, mut zlib) = (0u64, 0u64);
        for job in batch.drain(..) {
            let len = job.payload.len() as u64;
            let pending = match job.kind {
                Kind::BcPack => &mut bcpack,
                Kind::Zlib => &mut zlib,
            };
            if shared.over_cap(job.kind, *pending + len)
                || published.iter().any(|(key, _, _)| *key == job.key)
                || shared.contains(&job.key)
            {
                continue;
            }
            *pending += len;
            let offset = data_offset;
            if write_all_at(&data_file, offset, &job.payload).is_err() {
                io_failed = true;
                break;
            }
            data_offset = data_offset.saturating_add(len);
            let mut rec = [0u8; RECORD_BYTES];
            rec[0..32].copy_from_slice(&job.key);
            rec[32..40].copy_from_slice(&offset.to_le_bytes());
            rec[40..44].copy_from_slice(&(job.payload.len() as u32).to_le_bytes());
            let crc32 = crc32(&job.payload);
            rec[44..48].copy_from_slice(&crc32.to_le_bytes());
            rec[48] = job.kind as u8;
            index_buf.extend_from_slice(&rec);
            published.push((
                job.key,
                job.kind,
                Entry {
                    offset,
                    len: job.payload.len() as u32,
                    crc32,
                    kind: job.kind,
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
    }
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

/// `WINMAC_DSTORAGE_STORE=1` (off by default): persistent on-disk decode store
/// for BCPack and plain-ZLIB DirectStorage payloads.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WINMAC_DSTORAGE_STORE").is_some_and(|v| v == "1"))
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
            match Store::open(&dir, bcpack_cap, zlib_cap) {
                Ok(store) => {
                    tracing::info!(
                        dir = %dir.display(),
                        bcpack_mb = bcpack_cap >> 20,
                        zlib_mb = zlib_cap >> 20,
                        "WINMAC_DSTORAGE_STORE=1: persistent DirectStorage decode store enabled"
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
    use std::time::{Duration, Instant};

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
            let store = Store::open(dir.path(), 1 << 20, 1 << 20).unwrap();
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
            std::fs::write(dir.path().join("data.bin"), raw).unwrap();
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

    /// Opens a store once the one before it has let go of its files.
    fn open_after(dir: &Path, cap: u64) -> Store {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match Store::open(dir, cap, cap) {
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
            let path = dir.path().join(name);
            let mut raw = std::fs::read(&path).unwrap();
            raw.extend(more);
            std::fs::write(&path, raw).unwrap();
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
        std::fs::write(dir.path().join("index.bin"), b"").unwrap();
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
        std::fs::write(dir.path().join("data.bin"), raw).unwrap();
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
        let mut store = Store::open(dir.path(), 1 << 30, 1 << 30).unwrap();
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

    #[cfg(windows)]
    #[test]
    fn a_second_process_goes_without() {
        let dir = tempfile::tempdir().unwrap();
        let _first = Store::open(dir.path(), 8, 8).unwrap();
        assert!(Store::open(dir.path(), 8, 8).is_err());
    }

    // Fill the queue before running the writer so the batch boundaries don't
    // depend on the scheduler. The original worker exits with an empty queue.
    fn write_batch(dir: &Path, jobs: &[(u8, Kind, usize)]) {
        let mut store = Store::open(dir, 8, 8).unwrap();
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
        let store = Store::open(dir.path(), 8, 8).unwrap();
        let file_id = FileId::new("G:\\data\\big.rpf", 999, 1);
        let key = make_key(Kind::BcPack, &file_id, 0, [16, 0, 16], 2);
        store.put(key, Kind::BcPack, &[0x55u8; 16]);
        thread::sleep(Duration::from_millis(30));
        let mut buf = [0u8; 16];
        assert_eq!(store.read_into(&key, &mut buf), None);
    }
}
