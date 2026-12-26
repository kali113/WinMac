//! `WINMAC_WAKE_FOR_WORK=1` (off unless set; the supported build only): the title's job workers are not woken when no
//! job is waiting. The idea is from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! After it has put jobs in, the title asks for a number of workers (+0x4da4240) and wakes as many sleeping ones as
//! are missing. By then the workers that are awake have often taken the jobs, and each one woken looks, finds nothing
//! and sleeps again. Here the queues are read first. If all are empty, somebody has every job already and the call ends
//! there; in every other case it goes to the title's function as it was.
//!
//! Only for the title's main pool, only while it runs, and only while one worker at least is awake. A job that comes
//! in later brings a call of its own.

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering, fence};

use crate::detour::{DetourError, detour};

const SWITCH: &str = "WINMAC_WAKE_FOR_WORK";

const WAKE_AT: usize = 0x4da_4240;
/// Five registers saved, the frame, the number of workers read and compared.
const WAKE_ENTRY: [u8; 16] =
    [0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x20, 0x8b, 0x71, 0x14, 0x48, 0x85, 0xf6];
/// Whole instructions of [`WAKE_ENTRY`] that move for the jump.
const MOVED: usize = 10;

/// The title's pool of workers.
const POOL_WORKERS: usize = 0x00;
const POOL_QUEUES: usize = 0x08;
const POOL_ID: usize = 0x10;
const POOL_WORKER_COUNT: usize = 0x14;
/// The highest priority; there is a queue for each from 0 on.
const POOL_TOP_PRIORITY: usize = 0x18;
const POOL_RUNNING: usize = 0x20;
/// A second pool whose jobs these workers take too, or 0.
const POOL_LINKED: usize = 0x30;

const WORKER_STRIDE: usize = 0x40;
/// 1 while the worker is awake.
const WORKER_AWAKE: usize = 0x10;

/// A queue: where the next job goes in, where the next comes out, then its places.
const QUEUE_STRIDE: usize = 0x6008;
const QUEUE_IN: usize = 0x00;
const QUEUE_OUT: usize = 0x04;

/// More than these are not the pool this was written for.
const MOST_WORKERS: u32 = 64;
const MOST_PRIORITIES: i32 = 64;

/// A line in the log after so many calls that would have woken somebody.
const LOG_EVERY: u64 = 1 << 20;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);
static WANTED: AtomicU64 = AtomicU64::new(0);

type Wake = unsafe extern "system" fn(usize, i32);

fn on(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// Puts the look at the queues in front of the title's function if `WINMAC_WAKE_FOR_WORK=1`; `size` is the image's.
///
/// # Safety
/// The title's image is mapped at `base` for `size` bytes and stays mapped; no thread runs its code yet.
pub unsafe fn install(base: usize, size: usize) {
    if !on(std::env::var(SWITCH).ok().as_deref()) {
        return;
    }
    // SAFETY: the caller's promise.
    match unsafe { place(base, size) } {
        Ok(()) => tracing::info!("job workers: woken only while a job waits ({SWITCH})"),
        Err(why) => tracing::warn!("job workers: woken as the title does it: {why}"),
    }
}

unsafe fn place(base: usize, size: usize) -> Result<(), DetourError> {
    let at = base + WAKE_AT;
    // SAFETY: inside the image, by the size.
    let entry = || unsafe { std::slice::from_raw_parts(at as *const u8, WAKE_ENTRY.len()) };
    if size < WAKE_AT + WAKE_ENTRY.len() || entry() != WAKE_ENTRY {
        return Err(DetourError::OtherCode(at));
    }
    // SAFETY: five saved registers and the frame, which nothing jumps into; the hook has the same signature.
    unsafe { detour(at, &WAKE_ENTRY[..MOVED], &[], wake as *const () as usize, &ORIGINAL) }
}

unsafe extern "system" fn wake(pool: usize, count: i32) {
    // SAFETY: the title's pool.
    let call = if pool == 0 { None } else { unsafe { needless(pool, count) } };
    if let Some(needless) = call {
        SKIPPED.fetch_add(needless.into(), Ordering::Relaxed);
        let wanted = WANTED.fetch_add(1, Ordering::Relaxed) + 1;
        if wanted.is_multiple_of(LOG_EVERY) {
            tracing::info!(wanted, skipped = SKIPPED.load(Ordering::Relaxed), "job workers: calls that would wake one");
        }
        if needless {
            return;
        }
    }
    // SAFETY: stored before the first call could come here; the title's function with its own arguments.
    unsafe { std::mem::transmute::<usize, Wake>(ORIGINAL.load(Ordering::Acquire))(pool, count) }
}

unsafe fn word<'a>(at: usize) -> &'a AtomicU32 {
    // SAFETY: the callers' addresses are 32-bit numbers of the title's, which it changes atomically itself.
    unsafe { &*(at as *const AtomicU32) }
}

/// Whether nobody needs waking though the call would wake somebody; `None` where it would wake nobody anyway or the
/// pool isn't one to look at.
unsafe fn needless(pool: usize, count: i32) -> Option<bool> {
    // The caller's jobs are in before anything is read here.
    fence(Ordering::SeqCst);
    // SAFETY: the title's pool and its workers.
    unsafe {
        let workers = word(pool + POOL_WORKER_COUNT).load(Ordering::Relaxed);
        let first = (*((pool + POOL_WORKERS) as *const AtomicUsize)).load(Ordering::Relaxed);
        if word(pool + POOL_ID).load(Ordering::Relaxed) != 0
            || word(pool + POOL_RUNNING).load(Ordering::Acquire) == 0
            || !(1..=MOST_WORKERS).contains(&workers)
            || first == 0
        {
            return None;
        }
        let is_awake = |i: &u32| word(first + *i as usize * WORKER_STRIDE + WORKER_AWAKE).load(Ordering::SeqCst) != 0;
        let awake = (0..workers).filter(is_awake).count() as u32;
        if u32::try_from(count).unwrap_or(0).min(workers) <= awake {
            return None;
        }
        let linked = (*((pool + POOL_LINKED) as *const AtomicUsize)).load(Ordering::Acquire);
        Some(awake != 0 && is_empty(pool) && (linked == 0 || is_empty(linked)))
    }
}

/// Whether every job put into the pool's queues has been taken out.
unsafe fn is_empty(pool: usize) -> bool {
    // SAFETY: the title's pool and its queues.
    unsafe {
        let top = word(pool + POOL_TOP_PRIORITY).load(Ordering::Relaxed) as i32;
        let queues = (*((pool + POOL_QUEUES) as *const AtomicUsize)).load(Ordering::Relaxed);
        if !(0..MOST_PRIORITIES).contains(&top) || queues == 0 {
            return false;
        }
        (0..=top as usize).all(|level| {
            let queue = queues + level * QUEUE_STRIDE;
            // Out before in: a job taken in between makes the queue look fuller, never emptier.
            let taken = word(queue + QUEUE_OUT).load(Ordering::Acquire);
            let put = word(queue + QUEUE_IN).load(Ordering::Acquire);
            put == taken
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
    };

    /// A pool as the title lays it out; the numbers stay where they are while it lives.
    struct Pool {
        head: Vec<usize>,
        workers: Vec<u32>,
        queues: Vec<u32>,
    }

    impl Pool {
        fn new(workers: usize, awake: usize, top: usize) -> Self {
            let mut new = Self {
                head: vec![0; 8],
                workers: vec![0; workers * WORKER_STRIDE / 4],
                queues: vec![0; (top + 1) * QUEUE_STRIDE / 4],
            };
            for i in 0..awake {
                new.workers[(i * WORKER_STRIDE + WORKER_AWAKE) / 4] = 1;
            }
            new.head[0] = new.workers.as_ptr() as usize;
            new.head[1] = new.queues.as_ptr() as usize;
            new.head[2] = workers << 32;
            new.head[3] = top;
            new.head[4] = 1;
            new
        }

        fn queue(mut self, level: usize, put: u32, taken: u32) -> Self {
            self.queues[level * QUEUE_STRIDE / 4] = put;
            self.queues[level * QUEUE_STRIDE / 4 + 1] = taken;
            self
        }

        fn at(&self) -> usize {
            self.head.as_ptr() as usize
        }

        fn needless(&self, count: i32) -> Option<bool> {
            // SAFETY: laid out as the title's.
            unsafe { needless(self.at(), count) }
        }
    }

    #[test]
    fn empty_queues_wake_nobody_and_one_job_anywhere_does() {
        assert_eq!(Pool::new(8, 2, 3).needless(4), Some(true));
        // The counters run on and wrap.
        assert_eq!(Pool::new(8, 2, 3).queue(1, 3, 3).queue(3, u32::MAX, u32::MAX).needless(4), Some(true));
        for level in 0..4 {
            assert_eq!(Pool::new(8, 2, 3).queue(level, 8, 7).needless(4), Some(false), "level {level}");
        }
        assert_eq!(Pool::new(8, 2, 3).queue(2, 0, u32::MAX).needless(4), Some(false));
        let mut pool = Pool::new(8, 2, 3);
        let linked = Pool::new(1, 0, 5);
        pool.head[POOL_LINKED / 8] = linked.at();
        assert_eq!(pool.needless(4), Some(true));
        let linked = linked.queue(5, 1, 0);
        assert_eq!(pool.needless(4), Some(false));
        drop(linked);
    }

    #[test]
    fn a_pool_that_stops_sleeps_or_is_another_goes_to_the_title() {
        assert_eq!(Pool::new(8, 0, 3).needless(4), Some(false));
        // Enough are awake: the title wakes nobody.
        for count in [i32::MIN, -1, 0, 1, 2] {
            assert_eq!(Pool::new(8, 2, 3).needless(count), None, "{count}");
        }
        assert_eq!(Pool::new(8, 8, 3).needless(100), None);
        assert_eq!(Pool::new(0, 0, 3).needless(1), None);
        let mut stopping = Pool::new(8, 2, 3);
        stopping.head[POOL_RUNNING / 8] = 0;
        assert_eq!(stopping.needless(4), None);
        let mut other = Pool::new(8, 2, 3);
        other.head[POOL_ID / 8] |= 1;
        assert_eq!(other.needless(4), None);
        let mut strange = Pool::new(8, 2, 3);
        strange.head[POOL_TOP_PRIORITY / 8] = 64;
        assert_eq!(strange.needless(4), Some(false));
    }

    static CALLS: Mutex<Vec<(usize, i32)>> = Mutex::new(Vec::new());

    unsafe extern "system" fn record(pool: usize, count: i32) {
        CALLS.lock().unwrap().push((pool, count));
    }

    #[test]
    fn the_title_s_function_runs_unless_the_queues_are_empty() {
        let size = WAKE_AT + 0x1000;
        // SAFETY: memory of our own, laid out as the title's image is at the place used, and only that runs.
        unsafe {
            let memory = VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
            assert!(!memory.is_null());
            let (base, at) = (memory as usize, memory.cast::<u8>().add(WAKE_AT));
            assert!(place(base, size).is_err());
            // The entry, then: undo it and jump to `record`.
            let mut code = WAKE_ENTRY[..MOVED].to_vec();
            code.extend([0x8b, 0x71, 0x14, 0x48, 0x85, 0xf6]);
            code.extend([0x48, 0x83, 0xc4, 0x20, 0x5b, 0x5d, 0x5f, 0x5e, 0x41, 0x5e, 0xff, 0x25, 0, 0, 0, 0]);
            code.extend((record as *const () as usize).to_le_bytes());
            std::ptr::copy_nonoverlapping(code.as_ptr(), at, code.len());
            assert!(place(base, WAKE_AT).is_err());
            place(base, size).unwrap();
            let wake = std::mem::transmute::<*mut u8, Wake>(at);
            let (busy, empty) = (Pool::new(8, 2, 3).queue(0, 1, 0), Pool::new(8, 2, 3));
            wake(busy.at(), 5);
            wake(empty.at(), 5);
            wake(empty.at(), 2);
            assert_eq!(*CALLS.lock().unwrap(), [(busy.at(), 5), (empty.at(), 2)]);
            assert_eq!((WANTED.load(Ordering::Relaxed), SKIPPED.load(Ordering::Relaxed)), (2, 1));
            VirtualFree(memory, 0, MEM_RELEASE);
        }
    }

    #[test]
    fn the_switch_is_off_unless_it_says_1() {
        assert!([None, Some(""), Some("0"), Some("on"), Some("11")].iter().all(|v| !on(*v)));
        assert!(on(Some("1")) && on(Some(" 1 ")));
    }
}
