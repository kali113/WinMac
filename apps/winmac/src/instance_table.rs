// WinMac by sahib453 and the WinMac contributors, https://github.com/sahib453/WinMac. GPL-3.0-or-later, credit required: see NOTICE.
//! The title's instance table is never emptied under a job that reads it, and a lookup in it always ends
//! (`WINMAC_HANDLE_FIX=1`).
//!
//! **The table** maps an instance's handle to its place in the frame's instance data. Every frame one task empties
//! it, another fills it, and a third schedules draw jobs that look instances up in it on many threads. A lookup
//! walks from group to group until it finds the handle: with one that is not there it never ends, and no new frame
//! comes.
//!
//! **The guard word** counts the jobs that still need the table; its top bit says that the emptying task waits. In
//! the title's code:
//!
//! - the scheduling task adds the number of jobs with one locked add, then submits them;
//! - each job takes one off with a locked exchange-add when it is done, and the one that finds "the top bit and one
//!   job" sets an event (which resets itself when a wait ends);
//! - the emptying task reads the word. At 0 it starts at once, without a mark, so jobs counted in from then on
//!   search a table that is being emptied. Else it adds the top bit, waits for the event without a limit, and stores
//!   a plain 0: jobs counted in between the last one's exchange and that store are forgotten, the count later runs
//!   below zero, and the next emptying waits for an event that nobody sets.
//!
//! **Here** the emptying task is replaced and the scheduling task wrapped; the jobs' side stays the title's.
//!
//! - A second bit, [`EMPTYING`], says that the table is being emptied. It is only ever set by one exchange that
//!   expects a count of 0, and it is taken off, with the top bit, by a locked `and` that leaves the count alone.
//! - The scheduling task holds one count of its own while it runs, and to get it waits out [`EMPTYING`] (the time of
//!   one pass over the table). So its jobs are counted in while the count is above 0, when no emptying can start.
//! - The event only says "look again". The emptying task looks at the word after each wait, so an event left over
//!   from before, or jobs counted in after it was set, do it no harm.
//! - A lookup runs inside a counted job, so it needs no mark of its own and costs nothing more.
//!
//! **Lookups** keep the title's search for the first group. Only where that has not got the handle does the title's
//! code come here ([`Table::find`]), where the search ends at a group with a free place, as the title's other
//! searches of this table do, or after every group. A handle that is absent is looked for again for
//! [`SECOND_CHANCE`], then the lookup returns as it does for an instance without geometry: nothing is drawn for it
//! in that view and frame.
//!
//! Every wait has a limit. Past it the work goes on (with the lookups above, an emptied table costs a frame's
//! instances, not a hang), and the log says so.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[cfg_attr(not(windows), allow(unused_imports))]
use crate::code_sites::Site;

/// The emptying task waits for the jobs in the count (the title's bit).
const WAITING: u32 = 1 << 31;
/// The table is being emptied (ours). No count of jobs comes near it.
const EMPTYING: u32 = 1 << 30;
const JOBS: u32 = EMPTYING - 1;

/// How long the emptying task waits for the jobs: many frames, where the title waited for ever.
const JOBS_LIMIT: Duration = Duration::from_secs(2);
/// The same after it once waited in vain, until a wait ends well: a count that stays wrong must not cost every frame
/// two seconds.
const JOBS_LIMIT_AFTER_LATE: Duration = Duration::from_millis(10);
/// The longest single wait for the event before the word is looked at again.
const LOOK_AGAIN: Duration = Duration::from_millis(10);
/// How long the scheduling task waits for a pass over the table.
const PASS_LIMIT: Duration = Duration::from_millis(20);
/// How long a handle that is not in the table is looked for again.
const SECOND_CHANCE: Duration = Duration::from_micros(20);
/// How many handles get that between two emptyings, so that a table without any of a frame's handles costs about a
/// millisecond of processor time and not a tenth of a second.
const SECOND_CHANCES: u32 = 64;

/// What the last job wakes the emptying task with.
trait Bell {
    fn ring(&self);
    /// Returns when the bell rang, or rang since the last wait, or after `at_most`; or for no reason.
    fn wait(&self, at_most: Duration);
}

#[derive(Debug, PartialEq, Eq)]
enum Emptied {
    /// No counted job was left, and none was counted in meanwhile.
    Alone,
    /// The limit passed with this many jobs still counted.
    Late(u32),
}

struct Guard<'a, B> {
    word: &'a AtomicU32,
    bell: &'a B,
}

impl<B: Bell> Guard<'_, B> {
    /// Runs `pass` over the table while no job is counted, or after `limit`.
    fn empty(&self, limit: Duration, pass: impl FnOnce()) -> Emptied {
        let mut since = None;
        let end = loop {
            let seen = self.word.load(Ordering::Acquire);
            let swap = |new| self.word.compare_exchange(seen, new, Ordering::AcqRel, Ordering::Relaxed).is_ok();
            if seen & (JOBS | EMPTYING) == 0 {
                if swap(WAITING | EMPTYING) {
                    break Emptied::Alone;
                }
                continue;
            }
            let left = limit.saturating_sub(since.get_or_insert_with(Instant::now).elapsed());
            if left.is_zero() {
                break Emptied::Late(self.word.fetch_or(WAITING | EMPTYING, Ordering::AcqRel) & JOBS);
            }
            // From this exchange on the job that takes the count to 0 rings; it expected a count above 0.
            if seen & WAITING == 0 && !swap(seen | WAITING) {
                continue;
            }
            self.bell.wait(left.min(LOOK_AGAIN));
        };
        pass();
        // Not a store: jobs may have been counted in or taken off since.
        self.word.fetch_and(JOBS, Ordering::Release);
        end
    }

    /// Counts the caller in, once the table is not being emptied, or after `limit` (false).
    fn enter(&self, limit: Duration) -> bool {
        let mut since = None;
        loop {
            let seen = self.word.load(Ordering::Acquire);
            if seen & EMPTYING == 0 {
                if self.word.compare_exchange_weak(seen, seen + 1, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
                    return true;
                }
                continue;
            }
            if since.get_or_insert_with(Instant::now).elapsed() >= limit {
                self.word.fetch_add(1, Ordering::AcqRel);
                return false;
            }
            for _ in 0..64 {
                std::hint::spin_loop();
            }
            std::thread::yield_now();
        }
    }

    /// Takes one off the count, as the title's jobs do.
    fn leave(&self) {
        if self.word.fetch_sub(1, Ordering::AcqRel) == WAITING | 1 {
            self.bell.ring();
        }
    }
}

const PLACES: usize = 16;
/// The control byte of a free place; a taken one holds seven bits of its handle's hash.
const FREE: u8 = 0x80;
const ALL_FREE: u64 = u64::from_le_bytes([FREE; 8]);

/// Sixteen places of the table: their control bytes, then the entries, each a handle (low half) and what it maps to.
#[repr(C, align(16))]
struct Group {
    control: [AtomicU64; 2],
    entries: [AtomicU64; PLACES],
}

const _: () = assert!(size_of::<Group>() == 144);

impl Group {
    fn control(&self, place: usize) -> u8 {
        self.control[place / 8].load(Ordering::Acquire).to_le_bytes()[place % 8]
    }
}

/// The title's hash of a handle. The low seven bits are the control byte, the rest picks the first group.
fn hash(handle: u32) -> u32 {
    let h = (handle ^ handle >> 16).wrapping_mul(0x85eb_ca6b);
    let h = (h ^ h >> 13).wrapping_mul(0xc2b2_ae35);
    h ^ h >> 16
}

struct Table<'a> {
    /// A power of two of them, or none.
    groups: &'a [Group],
}

impl<'a> Table<'a> {
    /// The groups in the order in which a handle is put in and looked for.
    fn walk(&self, handle: u32) -> impl Iterator<Item = &'a Group> + use<'a> {
        let groups = self.groups;
        let first = (hash(handle) >> 7) as usize;
        (0..groups.len()).map(move |step| &groups[(first + step) & (groups.len() - 1)])
    }

    fn find(&self, handle: u32) -> Option<&'a AtomicU64> {
        let tag = (hash(handle) & 0x7f) as u8;
        for group in self.walk(handle) {
            let mut free = false;
            for place in 0..PLACES {
                let control = group.control(place);
                if control == tag && group.entries[place].load(Ordering::Acquire) as u32 == handle {
                    return Some(&group.entries[place]);
                }
                free |= control & FREE != 0;
            }
            // It would have been put here.
            if free {
                return None;
            }
        }
        None
    }

    /// Frees every place. The entries stay, as in the title's own pass: nothing reads one whose place is free.
    fn clear(&self) {
        for half in self.groups.iter().flat_map(|g| &g.control) {
            if half.load(Ordering::Relaxed) != ALL_FREE {
                half.store(ALL_FREE, Ordering::Release);
            }
        }
    }
}

/// Unusual things since the last line about them.
struct Tally {
    skipped: AtomicU32,
    found_late: AtomicU32,
    late_jobs: AtomicU32,
    late_pass: AtomicU32,
    /// Second chances given since the table was last emptied.
    chances: AtomicU32,
}

impl Tally {
    const fn new() -> Self {
        Self {
            skipped: AtomicU32::new(0),
            found_late: AtomicU32::new(0),
            late_jobs: AtomicU32::new(0),
            late_pass: AtomicU32::new(0),
            chances: AtomicU32::new(0),
        }
    }

    /// Looks for a handle again for a moment, then gives it up. `find` is asked once at least.
    fn look<T>(&self, mut find: impl FnMut() -> Option<T>) -> Option<T> {
        if let Some(found) = find() {
            return Some(found);
        }
        if self.chances.fetch_add(1, Ordering::Relaxed) < SECOND_CHANCES {
            let since = Instant::now();
            // Once at least, also when the thread lost its core meanwhile.
            loop {
                for _ in 0..32 {
                    std::hint::spin_loop();
                }
                if let Some(found) = find() {
                    self.found_late.fetch_add(1, Ordering::Relaxed);
                    return Some(found);
                }
                if since.elapsed() >= SECOND_CHANCE {
                    break;
                }
            }
        }
        self.skipped.fetch_add(1, Ordering::Relaxed);
        None
    }

    /// The line about what happened since the last one, if anything did.
    fn take(&self) -> Option<String> {
        let [skipped, found_late, late_jobs, late_pass] =
            [&self.skipped, &self.found_late, &self.late_jobs, &self.late_pass].map(|n| n.swap(0, Ordering::Relaxed));
        (skipped | found_late | late_jobs | late_pass != 0).then(|| {
            format!(
                "instance table: {skipped} lookups skipped (not in the table), {found_late} found at the second look, \
                 {late_jobs} emptyings that did not wait for every job, {late_pass} schedulings that did not wait for \
                 the emptying"
            )
        })
    }
}

const GROUP_COUNT: usize = 0x876_fc48;
const ENTRY_COUNT: usize = 0x876_fc4c;
const GROUPS: usize = 0x876_fc50;
const GUARD_WORD: usize = 0x8d7_a9b0;
const GUARD_EVENT: usize = 0x8d7_a9b8;

const EMPTY_TASK: usize = 0x55b_fa00;
const SCHEDULE: usize = 0xc6_30b0;
/// In the lookup: the step to the next group, what follows a match, and the return without a draw.
const NEXT_GROUP: usize = 0x50e_b9d1;
const MATCHED: usize = 0x50e_b843;
const NOTHING_TO_DRAW: usize = 0x50e_b910;

/// `sub rsp, 28h; mov eax, [guard]`.
const EMPTY_TASK_ENTRY: [u8; 10] = [0x48, 0x83, 0xec, 0x28, 0x8b, 0x05, 0xa6, 0xaf, 0x7b, 0x03];
/// `push rbp; push r15; push r14`.
const SCHEDULE_ENTRY: [u8; 5] = [0x55, 0x41, 0x57, 0x41, 0x56];
/// `inc eax; jmp` back to the mask of the group's number.
const NEXT_GROUP_CODE: [u8; 7] = [0xff, 0xc0, 0xe9, 0x37, 0xfe, 0xff, 0xff];

const SITES: [Site; 13] = [
    Site { rva: EMPTY_TASK, bytes: &EMPTY_TASK_ENTRY },
    // Its claim and its wait: the guard word and the event.
    Site {
        rva: 0x55b_fc1c,
        bytes: &[
            0xb8, 0x00, 0x00, 0x00, 0x80, 0xf0, 0x0f, 0xc1, 0x05, 0x87, 0xad, 0x7b, 0x03, 0x85, 0xc0, 0x74, 0x0c, 0x48,
            0x8b, 0x0d, 0x84, 0xad, 0x7b, 0x03,
        ],
    },
    // The entry count set to 0.
    Site { rva: 0x55b_fc0d, bytes: &[0xc7, 0x05, 0x35, 0x00, 0x1b, 0x03, 0x00, 0x00, 0x00, 0x00] },
    Site { rva: SCHEDULE, bytes: &SCHEDULE_ENTRY },
    // `lock add [guard], edx`.
    Site { rva: 0xc6_3202, bytes: &[0xf0, 0x01, 0x15, 0xa7, 0x77, 0x11, 0x08] },
    // A job taking itself off, and the event it sets.
    Site {
        rva: 0x3_1823,
        bytes: &[
            0xb8, 0xff, 0xff, 0xff, 0xff, 0xf0, 0x0f, 0xc1, 0x05, 0x80, 0x91, 0xd4, 0x08, 0x3d, 0x01, 0x00, 0x00, 0x80,
            0x74, 0x33,
        ],
    },
    Site { rva: 0x3_186a, bytes: &[0x48, 0x8b, 0x0d, 0x47, 0x91, 0xd4, 0x08] },
    // The lookup: its frame, where it reads the group count and the groups, its search, and the two ways on.
    Site {
        rva: 0x50e_b750,
        bytes: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28],
    },
    Site { rva: 0x50e_b7b1, bytes: &[0x44, 0x8b, 0x15, 0x90, 0x44, 0x68, 0x03] },
    Site { rva: 0x50e_b7f4, bytes: &[0x48, 0x8b, 0x15, 0x55, 0x44, 0x68, 0x03] },
    Site { rva: NEXT_GROUP, bytes: &NEXT_GROUP_CODE },
    Site { rva: MATCHED, bytes: &[0x41, 0x0f, 0xb7, 0xc9, 0x44, 0x8b, 0x8e, 0xa0, 0x00, 0x00, 0x00] },
    Site { rva: NOTHING_TO_DRAW, bytes: &[0x48, 0x83, 0xc4, 0x28, 0x5b, 0x5d, 0x5f, 0x5e] },
];

/// How far behind the start of a group its first entry lies.
const FIRST_ENTRY: usize = PLACES;

/// What runs in place of the step to the next group. The lookup is then between two calls: its stack is aligned with
/// room for a callee's arguments, the handle is in `ecx`, and of the registers a call may change it still needs `r8`
/// and `r9`. `r13` and `r14`, which it has saved, hold nothing yet that is read again.
///
/// `look` gets the handle and returns 0, or the address [`FIRST_ENTRY`] bytes before the entry. At `matched` the title
/// takes `rdx` as the groups, `eax` as the group and `r11` as the place: with both 0, that address reads as a group
/// whose first entry is the one found.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn next_group_stub(look: usize, matched: usize, nothing: usize) -> Vec<u8> {
    let jump = |to: usize| [&[0xff, 0x25, 0, 0, 0, 0][..], &(to as u64).to_le_bytes()].concat();
    let on_match = [
        &[0x48, 0x89, 0xc2][..], // mov rdx, rax
        &[0x31, 0xc0],           // xor eax, eax
        &[0x45, 0x31, 0xdb],     // xor r11d, r11d
        &[0x4d, 0x89, 0xe8],     // mov r8, r13
        &[0x4d, 0x89, 0xf1],     // mov r9, r14
        &jump(matched),
    ]
    .concat();
    [
        &[0x4d, 0x89, 0xc5][..], // mov r13, r8
        &[0x4d, 0x89, 0xce],     // mov r14, r9
        &[0x48, 0xb8],           // mov rax, look
        &(look as u64).to_le_bytes(),
        &[0xff, 0xd0],                   // call rax
        &[0x48, 0x85, 0xc0],             // test rax, rax
        &[0x74, on_match.len() as u8],   // jz: nothing
        &on_match,
        &jump(nothing),
    ]
    .concat()
}

#[cfg(windows)]
pub use title::install;

#[cfg(windows)]
mod title {
    use super::*;
    use crate::code_sites;
    use std::ffi::c_void;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use winmac_loader::detour;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetEvent(event: *mut c_void) -> i32;
        fn WaitForSingleObject(object: *mut c_void, milliseconds: u32) -> u32;
    }

    static BASE: AtomicUsize = AtomicUsize::new(0);
    static ORIGINAL_SCHEDULE: AtomicUsize = AtomicUsize::new(0);
    static TALLY: Tally = Tally::new();
    static LATE: AtomicBool = AtomicBool::new(false);
    static LAST_LINE: Mutex<Option<Instant>> = Mutex::new(None);
    const BETWEEN_LINES: Duration = Duration::from_secs(60);

    fn word(rva: usize) -> &'static AtomicU32 {
        // SAFETY: an aligned word of the title's data, which stays mapped; the title too changes it while others read.
        unsafe { AtomicU32::from_ptr((BASE.load(Ordering::Relaxed) + rva) as *mut u32) }
    }

    fn pointer(rva: usize) -> usize {
        // SAFETY: as `word`, for an aligned pointer.
        unsafe { AtomicUsize::from_ptr((BASE.load(Ordering::Relaxed) + rva) as *mut usize) }.load(Ordering::Acquire)
    }

    /// The title's event, made before its first frame.
    struct Event;

    impl Bell for Event {
        fn ring(&self) {
            // SAFETY: the handle the title's own jobs set.
            unsafe { SetEvent(pointer(GUARD_EVENT) as *mut c_void) };
        }

        fn wait(&self, at_most: Duration) {
            let milliseconds = at_most.as_millis().max(1) as u32;
            // SAFETY: the handle the title's own emptying task waits for.
            if unsafe { WaitForSingleObject(pointer(GUARD_EVENT) as *mut c_void, milliseconds) } == u32::MAX {
                // No event to wait for: the word alone decides.
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    fn guard() -> Guard<'static, Event> {
        Guard { word: word(GUARD_WORD), bell: &Event }
    }

    /// The table as it is now. The title makes it larger only in the task that fills it, between the emptying and the
    /// scheduling, and stores the new groups before the new count, so the count read first never is too large.
    fn table() -> Table<'static> {
        let count = word(GROUP_COUNT).load(Ordering::Acquire) as usize;
        let groups = pointer(GROUPS) as *const Group;
        if groups.is_null() || !count.is_power_of_two() {
            return Table { groups: &[] };
        }
        // SAFETY: the title's groups, as many as it counts, aligned to 16 bytes and changed only through atomics here.
        Table { groups: unsafe { std::slice::from_raw_parts(groups, count) } }
    }

    unsafe extern "system" fn look(handle: u32) -> usize {
        TALLY.look(|| table().find(handle)).map_or(0, |entry| std::ptr::from_ref(entry) as usize - FIRST_ENTRY)
    }

    unsafe extern "system" fn empty_table() {
        let limit = if LATE.load(Ordering::Relaxed) { JOBS_LIMIT_AFTER_LATE } else { JOBS_LIMIT };
        let end = guard().empty(limit, || {
            table().clear();
            word(ENTRY_COUNT).store(0, Ordering::Release);
            TALLY.chances.store(0, Ordering::Relaxed);
        });
        let late = matches!(end, Emptied::Late(_));
        if let Emptied::Late(jobs) = end {
            TALLY.late_jobs.fetch_add(1, Ordering::Relaxed);
            if !LATE.load(Ordering::Relaxed) {
                tracing::warn!("instance table: emptied after {limit:?} with {jobs} jobs still counted");
            }
        }
        LATE.store(late, Ordering::Relaxed);
        // This task runs once a frame, on one thread: the place for the rare line.
        let mut last = LAST_LINE.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_none_or(|at| at.elapsed() >= BETWEEN_LINES)
            && let Some(line) = TALLY.take()
        {
            tracing::warn!("{line}");
            *last = Some(Instant::now());
        }
    }

    unsafe extern "system" fn schedule(list: usize) -> usize {
        let guard = guard();
        if !guard.enter(PASS_LIMIT) {
            TALLY.late_pass.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: the title's function with its own argument; the detour stored it before this could run.
        let result = unsafe {
            let original: unsafe extern "system" fn(usize) -> usize =
                std::mem::transmute(ORIGINAL_SCHEDULE.load(Ordering::Acquire));
            original(list)
        };
        guard.leave();
        result
    }

    /// True when every lookup in the table ends from now on.
    ///
    /// # Safety
    /// `base` is the title's image of `size` bytes, mapped, and none of its threads runs yet.
    pub unsafe fn install(base: usize, size: usize) -> bool {
        if !code_sites::on_if_asked(std::env::var("WINMAC_HANDLE_FIX").ok().as_deref()) {
            return false;
        }
        // SAFETY: the caller's promise.
        if let Err(why) = unsafe { code_sites::compare_mapped(base, size, &SITES) } {
            println!("instance table not guarded: {why}");
            return false;
        }
        BASE.store(base, Ordering::Relaxed);
        let stub = next_group_stub(look as *const () as usize, base + MATCHED, base + NOTHING_TO_DRAW);
        // In this order each step is sound without the next: the wrapped scheduling needs our emptying, whose end
        // leaves its count alone.
        // SAFETY: whole instructions, compared above; the stub leaves by its own jumps (see `next_group_stub`), the
        // replacement does all the task did, and nothing runs any of them yet.
        let placed = unsafe {
            detour::jump_stub(base + NEXT_GROUP, &NEXT_GROUP_CODE, &stub)
                .map_err(|e| ("nothing", e))
                .and_then(|()| {
                    detour::replace(base + EMPTY_TASK, &EMPTY_TASK_ENTRY, empty_table as *const () as usize)
                        .map_err(|e| ("the lookups end", e))
                })
                .and_then(|()| {
                    let hook = schedule as *const () as usize;
                    detour::detour(base + SCHEDULE, &SCHEDULE_ENTRY, &[], hook, &ORIGINAL_SCHEDULE)
                        .map_err(|e| ("the lookups end and the emptying waits", e))
                })
        };
        match placed {
            Ok(()) => {
                println!("instance table guarded (no emptying under a job, every lookup ends; WINMAC_HANDLE_FIX=1)");
                true
            }
            Err((done, why)) => {
                println!("instance table guarded in part ({done}): {why}");
                // The lookups were the first step.
                done != "nothing"
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::super::tests::Made;
        use super::*;
        use std::sync::OnceLock;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn VirtualAlloc(at: *mut c_void, size: usize, kind: u32, protection: u32) -> *mut c_void;
        }

        static MADE: OnceLock<Made> = OnceLock::new();

        unsafe extern "system" fn look_in_made(handle: u32) -> usize {
            let found = MADE.get().unwrap().table().find(handle);
            found.map_or(0, |entry| std::ptr::from_ref(entry) as usize - FIRST_ENTRY)
        }

        /// The stub between a copy of the lookup's frame and of what it does with a match, run by the processor.
        #[test]
        fn the_stub_hands_the_match_to_the_titles_code() {
            let made = MADE.get_or_init(|| {
                let made = Made::new(8);
                for handle in 0..100 {
                    made.put(handle * 7, 1000 + handle);
                }
                made
            });
            let head = [
                &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53][..], // the eight pushes
                &[0x48, 0x83, 0xec, 0x28],
                &[0x41, 0xb8, 0x11, 0x11, 0, 0], // mov r8d, 1111h
                &[0x41, 0xb9, 0x22, 0x22, 0, 0], // mov r9d, 2222h
            ]
            .concat();
            let matched = [
                &[0xc1, 0xe0, 0x04][..],               // shl eax, 4
                &[0x44, 0x09, 0xd8],                   // or eax, r11d
                &[0x41, 0x83, 0xe3, 0x0f],             // and r11d, 15
                &[0xc1, 0xe8, 0x04],                   // shr eax, 4
                &[0x48, 0x8d, 0x04, 0xc0],             // lea rax, [rax+8*rax]
                &[0x48, 0xc1, 0xe0, 0x04],             // shl rax, 4
                &[0x48, 0x01, 0xc2],                   // add rdx, rax
                &[0x46, 0x0f, 0xb7, 0x6c, 0xda, 0x14], // movzx r13d, word [rdx+8*r11+14h]
                &[0x44, 0x89, 0xe8],                   // mov eax, r13d
                &[0x49, 0xc1, 0xe0, 0x10],             // shl r8, 16
                &[0x4c, 0x09, 0xc0],                   // or rax, r8
                &[0x49, 0xc1, 0xe1, 0x20],             // shl r9, 32
                &[0x4c, 0x09, 0xc8],                   // or rax, r9
            ]
            .concat();
            let leave = [
                0x48, 0x83, 0xc4, 0x28, 0x5b, 0x5d, 0x5f, 0x5e, 0x41, 0x5c, 0x41, 0x5d, 0x41, 0x5e, 0x41, 0x5f, 0xc3,
            ];
            let code = [&head[..], &NEXT_GROUP_CODE, &matched, &leave].concat();
            // SAFETY: a page of ours, written before it is called; it has the frame the stub expects.
            let run: unsafe extern "system" fn(u32) -> u64 = unsafe {
                let page = VirtualAlloc(std::ptr::null_mut(), 0x1000, 0x3000, 0x40) as usize;
                assert_ne!(page, 0);
                std::ptr::copy_nonoverlapping(code.as_ptr(), page as *mut u8, code.len());
                let site = page + head.len();
                let on = site + NEXT_GROUP_CODE.len();
                let stub = next_group_stub(look_in_made as *const () as usize, on, on + matched.len());
                detour::jump_stub(site, &NEXT_GROUP_CODE, &stub).unwrap();
                std::mem::transmute(page)
            };
            for handle in 0..100 {
                // SAFETY: the code above.
                let got = unsafe { run(handle * 7) };
                assert_eq!(got, 0x2222 << 32 | 0x1111 << 16 | u64::from(1000 + handle));
            }
            assert!(made.table().find(3).is_none());
            // SAFETY: as above.
            assert_eq!(unsafe { run(3) }, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Condvar, Mutex};

    /// A made-up table, filled as the title fills its own.
    pub(super) struct Made(Vec<Group>);

    impl Made {
        pub(super) fn new(groups: usize) -> Self {
            let free = || Group {
                control: [const { AtomicU64::new(ALL_FREE) }; 2],
                entries: [const { AtomicU64::new(0) }; PLACES],
            };
            Self((0..groups).map(|_| free()).collect())
        }

        pub(super) fn table(&self) -> Table<'_> {
            Table { groups: &self.0 }
        }

        /// In the first free place on the handle's walk; false in a full table.
        pub(super) fn put(&self, handle: u32, value: u32) -> bool {
            for group in self.table().walk(handle) {
                if let Some(place) = (0..PLACES).find(|&p| group.control(p) == FREE) {
                    let (half, shift) = (&group.control[place / 8], place % 8 * 8);
                    group.entries[place].store(u64::from(value) << 32 | u64::from(handle), Ordering::Release);
                    let tag = u64::from(hash(handle) & 0x7f | u32::from(FREE)) << shift;
                    half.fetch_xor(tag, Ordering::AcqRel);
                    return true;
                }
            }
            false
        }

        fn value(&self, handle: u32) -> Option<u32> {
            self.table().find(handle).map(|entry| (entry.load(Ordering::Relaxed) >> 32) as u32)
        }
    }

    /// An event that resets itself when a wait ends, like the title's.
    #[derive(Default)]
    struct TestBell(Mutex<bool>, Condvar);

    impl Bell for TestBell {
        fn ring(&self) {
            *self.0.lock().unwrap() = true;
            self.1.notify_one();
        }

        fn wait(&self, at_most: Duration) {
            let (mut rung, _) = self.1.wait_timeout_while(self.0.lock().unwrap(), at_most, |rung| !*rung).unwrap();
            *rung = false;
        }
    }

    const HASHES: [(u32, u32); 5] = [
        (0x0, 0x0),
        (0x1, 0x514e28b7),
        (0x1ffff, 0x728c1c5),
        (0x420007, 0x3b61c466),
        (0xffc1ffff, 0x21ae898c),
    ];

    /// Handles whose walk starts at `group` of `groups`.
    fn starting_at(group: usize, groups: usize) -> impl Iterator<Item = u32> {
        (0u32..).filter(move |&h| (hash(h) >> 7) as usize & (groups - 1) == group)
    }

    #[test]
    fn the_hash_is_the_titles() {
        // Worked out step by step from the lookup's instructions.
        for (handle, expected) in HASHES {
            assert_eq!(hash(handle), expected, "{handle:#x}");
        }
    }

    #[test]
    fn a_handle_in_its_first_group_is_found() {
        let made = Made::new(4);
        for handle in 0..40 {
            assert!(made.put(handle, handle + 500));
        }
        for handle in 0..40 {
            assert_eq!(made.value(handle), Some(handle + 500));
        }
    }

    #[test]
    fn a_full_group_goes_on_in_the_next_and_the_last_in_the_first() {
        let made = Made::new(4);
        let handles: Vec<u32> = starting_at(3, 4).take(PLACES + 3).collect();
        for &handle in &handles {
            made.put(handle, handle);
        }
        assert!((0..PLACES).all(|p| made.0[3].control(p) != FREE));
        assert_eq!((0..PLACES).filter(|&p| made.0[0].control(p) != FREE).count(), 3);
        assert!(handles.iter().all(|&h| made.value(h) == Some(h)));
    }

    #[test]
    fn an_absent_handle_ends_the_search() {
        let made = Made::new(4);
        assert_eq!(made.value(9), None);
        let handles: Vec<u32> = starting_at(1, 4).take(PLACES + 1).collect();
        for &handle in &handles[..PLACES] {
            made.put(handle, 0);
        }
        // Its first group is full, the next is empty.
        assert_eq!(made.value(handles[PLACES]), None);
        assert_eq!(Made::new(0).value(9), None);
    }

    #[test]
    fn a_completely_full_table_ends_the_search_too() {
        let made = Made::new(4);
        for handle in 0..64 {
            assert!(made.put(handle, handle));
        }
        assert!(!made.put(64, 64));
        assert!((0..64).all(|h| made.value(h) == Some(h)));
        assert!((64..2000).all(|h| made.value(h).is_none()));
    }

    #[test]
    fn a_cleared_table_holds_nothing_and_takes_handles_again() {
        let made = Made::new(2);
        (0..20).for_each(|h| assert!(made.put(h, h)));
        made.table().clear();
        assert!((0..20).all(|h| made.value(h).is_none()));
        assert!(made.put(5, 77));
        assert_eq!(made.value(5), Some(77));
    }

    #[test]
    fn an_absent_handle_gets_a_short_second_chance() {
        let tally = Tally::new();
        let mut asked = 0;
        let second_time = tally.look(|| {
            asked += 1;
            (asked == 2).then_some(asked)
        });
        assert_eq!(second_time, Some(2));
        for _ in 0..SECOND_CHANCES {
            assert_eq!(tally.look(|| None::<u32>), None);
        }
        // The chances are used up: the next is asked for once.
        let mut asked = 0;
        assert_eq!(tally.look(|| { asked += 1; None::<u32> }), None);
        assert_eq!(asked, 1);
        assert!(tally.take().unwrap().contains("lookups skipped"));
        assert_eq!(tally.take(), None);
    }

    /// A job's end in the title's code.
    fn job_ends(word: &AtomicU32, bell: &TestBell) {
        if word.fetch_sub(1, Ordering::AcqRel) == 0x8000_0001 {
            bell.ring();
        }
    }

    #[test]
    fn emptying_with_no_job_is_marked_and_leaves_zero() {
        let (word, bell) = (AtomicU32::new(0), TestBell::default());
        let guard = Guard { word: &word, bell: &bell };
        let end = guard.empty(JOBS_LIMIT, || assert_eq!(word.load(Ordering::Relaxed), WAITING | EMPTYING));
        assert_eq!((end, word.load(Ordering::Relaxed)), (Emptied::Alone, 0));
    }

    #[test]
    fn emptying_sleeps_until_the_last_job_rings() {
        let (word, bell) = (AtomicU32::new(3), TestBell::default());
        let guard = Guard { word: &word, bell: &bell };
        // Left over from before: it must not start the pass early.
        bell.ring();
        std::thread::scope(|s| {
            s.spawn(|| {
                for _ in 0..3 {
                    std::thread::sleep(Duration::from_millis(15));
                    job_ends(&word, &bell);
                }
            });
            let end = guard.empty(Duration::from_secs(60), || assert_eq!(word.load(Ordering::Relaxed) & JOBS, 0));
            assert_eq!(end, Emptied::Alone);
        });
        assert_eq!(word.load(Ordering::Relaxed), 0);
    }

    /// The title's lost update: jobs counted in after the last one rang and before the sleeper is awake.
    #[test]
    fn jobs_counted_in_after_the_bell_are_waited_for() {
        let (word, bell) = (AtomicU32::new(1), TestBell::default());
        let guard = Guard { word: &word, bell: &bell };
        std::thread::scope(|s| {
            s.spawn(|| {
                while word.load(Ordering::Relaxed) & WAITING == 0 {
                    std::thread::yield_now();
                }
                // The last job's exchange, then a scheduling, then that job's event. The emptying may have won the
                // moment between the first two: then the scheduling waits for it.
                let rings = word.fetch_sub(1, Ordering::AcqRel) == 0x8000_0001;
                assert!(guard.enter(Duration::from_secs(60)));
                word.fetch_add(2, Ordering::AcqRel);
                guard.leave();
                if rings {
                    bell.ring();
                }
                std::thread::sleep(Duration::from_millis(30));
                job_ends(&word, &bell);
                job_ends(&word, &bell);
            });
            let end = guard.empty(Duration::from_secs(60), || assert_eq!(word.load(Ordering::Relaxed) & JOBS, 0));
            assert_eq!(end, Emptied::Alone);
        });
        assert_eq!(word.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn every_wait_has_an_end_and_keeps_the_count() {
        let (word, bell) = (AtomicU32::new(5), TestBell::default());
        let guard = Guard { word: &word, bell: &bell };
        assert_eq!(guard.empty(Duration::from_millis(25), || ()), Emptied::Late(5));
        assert_eq!(word.load(Ordering::Relaxed), 5);
        word.store(WAITING | EMPTYING, Ordering::Relaxed);
        assert!(!guard.enter(Duration::from_millis(5)));
        assert_eq!(word.load(Ordering::Relaxed), WAITING | EMPTYING | 1);
    }

    /// Frames as the title makes them, with the emptying free to run at any moment: every lookup of a counted job
    /// finds its handle, and no count is lost.
    #[test]
    fn emptying_never_meets_a_lookup() {
        const FRAMES: u32 = 400;
        const WORKERS: u32 = 4;
        let (word, bell, made) = (AtomicU32::new(0), TestBell::default(), Made::new(16));
        let done = std::sync::atomic::AtomicBool::new(false);
        let guard = || Guard { word: &word, bell: &bell };
        let limit = Duration::from_secs(60);
        std::thread::scope(|s| {
            s.spawn(|| {
                while !done.load(Ordering::Acquire) {
                    assert_eq!(guard().empty(limit, || made.table().clear()), Emptied::Alone);
                    std::thread::yield_now();
                }
            });
            for frame in 0..FRAMES {
                assert!(guard().enter(limit));
                let handles = move || (0..100).map(move |n| frame * 1000 + n);
                // The table was not emptied since the last frame's jobs, or it was: both happen.
                if frame > 0 && made.value((frame - 1) * 1000).is_some() {
                    made.table().clear();
                }
                handles().for_each(|h| assert!(made.put(h, h)));
                word.fetch_add(WORKERS, Ordering::AcqRel);
                for _ in 0..WORKERS {
                    let (word, bell, made) = (&word, &bell, &made);
                    s.spawn(move || {
                        handles().for_each(|h| assert_eq!(made.value(h), Some(h)));
                        job_ends(word, bell);
                    });
                }
                guard().leave();
                while word.load(Ordering::Acquire) & JOBS != 0 {
                    std::thread::yield_now();
                }
            }
            done.store(true, Ordering::Release);
        });
        assert_eq!(word.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn the_stub_calls_and_leaves_where_it_should() {
        let stub = next_group_stub(0x1111, 0x2222, 0x3333);
        let address = |at: usize| u64::from_le_bytes(stub[at..at + 8].try_into().unwrap());
        assert_eq!(address(8), 0x1111);
        // The conditional jump ends at 23 and skips the way to the match.
        let skipped = usize::from(stub[22]);
        assert_eq!(address(23 + skipped - 8), 0x2222);
        assert_eq!(address(stub.len() - 8), 0x3333);
        assert_eq!(stub.len(), 23 + skipped + 14);
    }
}
