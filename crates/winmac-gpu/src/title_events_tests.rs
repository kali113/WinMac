// SPDX-License-Identifier: GPL-3.0-or-later
//! Tests of `title_events`, and what they put into it: steps drawn out so that others get in between, and ways to break it
//! that the tests must find.

use std::cell::Cell;
use std::ptr::null;
use std::sync::atomic::AtomicUsize;
use std::sync::{Mutex, MutexGuard};
use std::thread;

use windows_sys::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle};

use super::*;

/// A set that looks for sleepers before it sets.
pub(super) const SETS_BLINDLY: u32 = 1;
/// A take-over that minds nobody who is still in the host's calls.
pub(super) const NEVER_MIND_OTHERS: u32 = 2;
/// Nobody looks after the events.
pub(super) const NOBODY_LOOKS: u32 = 4;
/// A take-over that does not look whether the event was let go of for good just before.
pub(super) const NEVER_MIND_NEVER: u32 = 8;
/// A look that takes any set that is there for the one it saw before.
pub(super) const NEVER_MIND_WHICH: u32 = 16;
/// A look that hands the set of a closed event to whatever has its handle now.
pub(super) const NEVER_MIND_WHOSE: u32 = 32;
/// A take-over that takes the host's set before it knows whether the list has a place.
pub(super) const TAKES_FIRST: u32 = 64;

static BROKEN: AtomicU32 = AtomicU32::new(0);
/// One step in so many is drawn out (0: none).
static STRETCH: AtomicU32 = AtomicU32::new(0);
static EARLY: AtomicU32 = AtomicU32::new(FIRST);

pub(super) fn broken(what: u32) -> bool {
    BROKEN.load(Relaxed) & what != 0
}

pub(super) fn first() -> u32 {
    EARLY.load(Relaxed)
}

fn chance() -> u32 {
    thread_local! {
        static LAST: Cell<u32> = const { Cell::new(0) };
    }
    LAST.with(|last| {
        let mut n = last.get();
        if n == 0 {
            static SEEDS: AtomicU32 = AtomicU32::new(0x9e37_79b9);
            n = SEEDS.fetch_add(0x6c8e_9cf5, Relaxed) | 1;
        }
        n ^= n << 13;
        n ^= n >> 17;
        n ^= n << 5;
        last.set(n);
        n
    })
}

fn spin(us: u64) {
    let due = Instant::now() + Duration::from_micros(us);
    while Instant::now() < due {
        spin_loop();
    }
}

pub(super) fn stretch() {
    let one_in = STRETCH.load(Relaxed);
    if one_in == 0 {
        return;
    }
    let n = chance();
    if n % one_in == 0 {
        match n >> 24 & 7 {
            0 => thread::sleep(Duration::from_micros(200)),
            1 | 2 => thread::yield_now(),
            _ => spin(u64::from(n >> 16 & 31)),
        }
    }
}

/// One test at a time: they share the slots and the ways to break them. The thread that looks after them runs from the first on.
fn alone_here(broken: u32, stretch: u32, first: u32) -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    static LOOKS: OnceLock<()> = OnceLock::new();
    let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    LOOKS.get_or_init(|| {
        if !on() {
            start(0);
        }
    });
    BROKEN.store(broken, SeqCst);
    STRETCH.store(stretch, SeqCst);
    EARLY.store(first, SeqCst);
    RESTS.store(false, SeqCst);
    one
}

/// A number from the environment, for the long runs.
fn asked(name: &str, usual: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(usual)
}

/// An event as a number, so that threads can share it.
fn event(manual: bool, set: bool) -> usize {
    // SAFETY: a plain call.
    let made = unsafe { host::CreateEventW(null(), i32::from(manual), i32::from(set), null()) };
    assert!(!made.is_null());
    super::made(made);
    made as usize
}

fn close(event: usize) {
    closing(event as Handle);
    // SAFETY: the test's own handle.
    assert_ne!(unsafe { CloseHandle(event as Handle) }, 0);
}

fn ours(event: usize) -> bool {
    slot(event as Handle).unwrap().word.load(SeqCst) & OWN != 0
}

/// Sets and waits until the event is ours.
fn win_over(event: usize) {
    assert!(won(event), "not taken over: {}", line());
}

fn won(event: usize) -> bool {
    (0..400).any(|_| {
        assert_eq!(set(event as Handle), 1);
        assert_eq!(wait(event as Handle, 1000), WAIT_OBJECT_0);
        ours(event)
    })
}

fn took(what: usize) -> u64 {
    TOLD[what].load(SeqCst)
}

#[test]
fn an_event_of_ours_answers_as_the_hosts_does() {
    let _one = alone_here(0, 0, FIRST);
    let (here, there) = (event(false, false), event(false, false));
    let before = took(TAKEN);
    for round in 0..FIRST {
        assert!(!ours(here), "round {round}");
        set(here as Handle);
        assert_eq!(wait(here as Handle, u32::MAX), WAIT_OBJECT_0);
    }
    assert!(ours(here), "after {FIRST} rounds");
    assert_eq!(took(TAKEN), before + 1);
    // SAFETY: plain calls on the test's events and the thread's own last error.
    unsafe {
        for step in 0..20_000u32 {
            SetLastError(step);
            let (a, b) = match chance() % 8 {
                0..=2 => (set(here as Handle) as u32, host::SetEvent(there as Handle) as u32),
                3 => (reset(here as Handle) as u32, host::ResetEvent(there as Handle) as u32),
                4 if step % 16 == 0 => (wait(here as Handle, 1), host::WaitForSingleObject(there as Handle, 1)),
                _ => (wait(here as Handle, 0), host::WaitForSingleObject(there as Handle, 0)),
            };
            assert_eq!(a, b, "step {step}");
            assert_eq!(GetLastError(), step, "the last error");
        }
        let t = Instant::now();
        reset(here as Handle);
        assert_eq!(wait(here as Handle, 30), WAIT_TIMEOUT);
        assert!(t.elapsed() >= Duration::from_millis(29) && t.elapsed() < Duration::from_millis(400), "{:?}", t.elapsed());
        // No such handle, none at all, one too large and a crooked one.
        for bad in [0x3ff0usize, 0, 0x7fff_fff0, usize::MAX - 9] {
            SetLastError(0);
            let host = (host::SetEvent(bad as Handle), GetLastError(), host::WaitForSingleObject(bad as Handle, 0), GetLastError());
            SetLastError(0);
            assert_eq!((set(bad as Handle), GetLastError(), wait(bad as Handle, 0), GetLastError()), host, "{bad:#x}");
        }
    }
    close(here);
    close(there);
}

#[test]
fn what_is_no_event_of_the_titles_alone_stays_the_hosts() {
    let _one = alone_here(0, 0, 4);
    // SAFETY: plain calls on the test's objects.
    unsafe {
        // One that stays set.
        let manual = event(true, false);
        for _ in 0..20 {
            set(manual as Handle);
            assert_eq!(wait(manual as Handle, 0), WAIT_OBJECT_0);
            assert_eq!(wait(manual as Handle, 0), WAIT_OBJECT_0);
            reset(manual as Handle);
            assert_eq!(wait(manual as Handle, 0), WAIT_TIMEOUT);
        }
        assert!(!ours(manual));
        close(manual);
        // One with a second handle, made before; and one with a second handle made after.
        for late in [false, true] {
            let first = event(false, false);
            if late {
                win_over(first);
                set(first as Handle);
                let_go(first as Handle);
                assert!(!ours(first));
                // The set nobody took is the host's now.
                assert_eq!(host::WaitForSingleObject(first as Handle, 0), WAIT_OBJECT_0);
            }
            let mut second = std::ptr::null_mut();
            let this = host::GetCurrentProcess();
            assert_ne!(DuplicateHandle(this, first as Handle, this, &mut second, 0, 0, DUPLICATE_SAME_ACCESS), 0);
            for _ in 0..20 {
                set(first as Handle);
                assert_eq!(host::WaitForSingleObject(second, 0), WAIT_OBJECT_0);
                host::SetEvent(second);
                assert_eq!(wait(first as Handle, 0), WAIT_OBJECT_0);
                assert_eq!(wait(first as Handle, 0), WAIT_TIMEOUT);
            }
            assert!(!ours(first));
            CloseHandle(second);
            close(first);
        }
        // Set by others and by us: the numbers do not fit.
        let mixed = event(false, false);
        for _ in 0..40 {
            host::SetEvent(mixed as Handle);
            assert_eq!(wait(mixed as Handle, 0), WAIT_OBJECT_0);
            set(mixed as Handle);
            assert_eq!(wait(mixed as Handle, 0), WAIT_OBJECT_0);
        }
        assert!(!ours(mixed));
        close(mixed);
        // A semaphore, a mutex and a thread are only passed on.
        let semaphore = host::CreateSemaphoreW(null(), 2, 9, null());
        assert_eq!([wait(semaphore, 0), wait(semaphore, 0), wait(semaphore, 0)], [WAIT_OBJECT_0, WAIT_OBJECT_0, WAIT_TIMEOUT]);
        assert_eq!(set(semaphore), 0, "no event");
        CloseHandle(semaphore);
    }
}

/// Let go of for good while a thread was on its way to take it over: it stays the host's. The thread's way is walked by hand,
/// once with nobody else in the host's calls and once with another (then it gives up, and must not forget either).
fn let_go_just_before(broken: u32) -> bool {
    let _one = alone_here(broken, 0, 4);
    let mut kept = true;
    for others in [0, 1] {
        let event = event(false, false);
        for _ in 0..3 {
            set(event as Handle);
            assert_eq!(wait(event as Handle, 0), WAIT_OBJECT_0);
        }
        let slot = slot(event as Handle).unwrap();
        slot.inside.fetch_add(1 + others, SeqCst);
        let_go(event as Handle);
        slot.take_over(event as Handle);
        slot.inside.fetch_sub(1 + others, SeqCst);
        kept &= !ours(event) && slot.after.load(SeqCst) == NEVER;
        close(event);
    }
    kept
}

#[test]
fn an_event_let_go_of_is_not_taken_over_after_all() {
    assert!(let_go_just_before(0));
    assert!(!let_go_just_before(NEVER_MIND_NEVER), "the counter-test");
}

/// The same with threads that really meet: from the return of `let_go` on, the event is the host's.
fn let_go_in_a_storm(broken: u32, rounds: u32) -> u32 {
    let _one = alone_here(broken, 6, 1);
    let mut back = 0;
    for _ in 0..rounds {
        let event = event(false, false);
        let stop = AtomicBool::new(false);
        let mut again = false;
        thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(SeqCst) {
                    wait(event as Handle, 1);
                }
            });
            s.spawn(|| {
                while !stop.load(SeqCst) {
                    set(event as Handle);
                    spin(u64::from(chance() % 4));
                }
            });
            spin(u64::from(chance() % 80));
            let_go(event as Handle);
            for _ in 0..60 {
                again |= ours(event);
                spin(1);
            }
            stop.store(true, SeqCst);
        });
        again |= slot(event as Handle).unwrap().after.load(SeqCst) != NEVER;
        back += u32::from(again);
        close(event);
    }
    back
}

#[test]
fn let_go_is_for_good_whoever_is_taking_it_over() {
    assert_eq!(let_go_in_a_storm(0, 1_500), 0);
}

#[test]
#[ignore = "alone: breaks the events on purpose"]
fn let_go_is_not_for_good_without_the_look() {
    let back = let_go_in_a_storm(NEVER_MIND_NEVER, 6_000);
    println!("without the look {back} of 6000 events that were let go of came back");
    assert!(back > 0);
}

/// More events than the list has places, each with a set that nobody has taken when it is to be taken over (the thread's way is
/// walked by hand). Whether the set of the first one without a place is still there.
fn set_without_room(broken: u32) -> bool {
    let _one = alone_here(NOBODY_LOOKS | broken, 0, 4);
    let mut all = Vec::new();
    let last = loop {
        let event = event(false, false);
        for _ in 0..3 {
            set(event as Handle);
            assert_eq!(wait(event as Handle, 0), WAIT_OBJECT_0);
        }
        set(event as Handle);
        let slot = slot(event as Handle).unwrap();
        slot.inside.fetch_add(1, SeqCst);
        slot.take_over(event as Handle);
        slot.inside.fetch_sub(1, SeqCst);
        if !ours(event) {
            assert_eq!(slot.after.load(SeqCst), NEVER);
            break event;
        }
        all.push(event);
        assert!(all.len() <= LIST.len(), "the list has an end");
    };
    let kept = wait(last as Handle, 0) == WAIT_OBJECT_0;
    assert_eq!(wait(last as Handle, 0), WAIT_TIMEOUT);
    println!("{} events are ours, the next one has no place; its set is still there: {kept}", all.len());
    assert!(all.len() > LIST.len() / 2);
    for &event in &all {
        assert_eq!([wait(event as Handle, 0), wait(event as Handle, 0)], [WAIT_OBJECT_0, WAIT_TIMEOUT]);
        close(event);
    }
    close(last);
    kept
}

#[test]
fn without_a_place_on_the_list_a_set_stays_the_hosts() {
    assert!(set_without_room(0));
    assert!(!set_without_room(TAKES_FIRST), "the counter-test");
}

/// Many sets, each taken at once, and one of them there at every look: none has lain there. Then one that does.
fn looked_at_while_busy(broken: u32) -> bool {
    let _one = alone_here(broken, 0, 4);
    let event = event(false, false);
    win_over(event);
    let look = || {
        if ours(event) {
            slot(event as Handle).unwrap().look(event as Handle);
        }
    };
    let mut kept = true;
    for _ in 0..5 * LAY {
        set(event as Handle);
        look();
        kept &= ours(event);
        assert_eq!(wait(event as Handle, 1000), WAIT_OBJECT_0);
    }
    if kept {
        set(event as Handle);
        (0..=LAY).for_each(|_| look());
        assert!(!ours(event), "a set that lies goes to the host");
        assert_eq!(wait(event as Handle, 1000), WAIT_OBJECT_0);
    }
    assert_eq!(wait(event as Handle, 0), WAIT_TIMEOUT);
    close(event);
    kept
}

#[test]
fn a_set_at_every_look_is_not_one_that_lies() {
    assert!(looked_at_while_busy(0));
    assert!(!looked_at_while_busy(NEVER_MIND_WHICH), "the counter-test");
}

/// Events closed where nobody here sees it, each with a set that nobody has taken, while the looks go on: how many of the next
/// ones with the same handle were set although nobody had set them, how many of the next were never taken over, and how many
/// had the same handle.
fn closed_unseen(broken: u32, stretch: u32, rounds: u32) -> [u32; 3] {
    let _one = alone_here(broken, stretch, 4);
    let mut told = [0; 3];
    for _ in 0..rounds {
        let first = event(false, false);
        if !won(first) {
            told[1] += 1;
            close(first);
            continue;
        }
        set(first as Handle);
        // SAFETY: the test's own handle.
        unsafe { CloseHandle(first as Handle) };
        spin(u64::from(chance() % 3));
        let next = event(false, false);
        told[2] += u32::from(next == first);
        told[0] += u32::from(wait(next as Handle, 0) != WAIT_TIMEOUT);
        close(next);
    }
    told
}

#[test]
fn a_set_of_a_closed_event_is_not_the_next_ones() {
    for stretch in [0, 6] {
        let told = closed_unseen(0, stretch, 2_000);
        assert_eq!(told[..2], [0, 0], "of {} with the same handle", told[2]);
    }
}

#[test]
#[ignore = "alone: breaks the events on purpose"]
fn a_set_of_a_closed_event_becomes_the_next_ones_without_care() {
    for stretch in [0, 6] {
        let broken = closed_unseen(NEVER_MIND_WHOSE, stretch, 40_000);
        let whole = closed_unseen(0, stretch, 40_000);
        println!("closed unseen, stretch {stretch}: came set, never taken over, same handle: without the care {broken:?}, with it {whole:?}");
        assert_eq!(whole[..2], [0, 0]);
        assert!(broken[0] + broken[1] > 0);
    }
}

/// The next object with the handle of one that was ours begins anew, whatever it is.
#[test]
fn a_handle_used_again_starts_anew() {
    let _one = alone_here(0, 0, 4);
    let mut again = 0;
    for round in 0..300 {
        let first = event(false, false);
        win_over(first);
        if round % 2 == 0 {
            set(first as Handle);
        }
        close(first);
        // SAFETY: plain calls on the test's semaphore.
        unsafe {
            let next = host::CreateSemaphoreW(null(), 1, 9, null());
            again += u32::from(next as usize == first);
            assert_eq!([wait(next, 0), wait(next, 0)], [WAIT_OBJECT_0, WAIT_TIMEOUT], "round {round}");
            assert_ne!(host::ReleaseSemaphore(next, 1, std::ptr::null_mut()), 0);
            assert_eq!(wait(next, 1000), WAIT_OBJECT_0);
            closing(next);
            CloseHandle(next);
        }
        let next = event(false, true);
        assert!(!ours(next));
        assert_eq!([wait(next as Handle, 0), wait(next as Handle, 0)], [WAIT_OBJECT_0, WAIT_TIMEOUT]);
        close(next);
    }
    println!("{again} of 300 handles came again at once");
    assert!(again > 100);
    // Closed where nobody here sees it, with a set that nobody has taken: that set is not the next one's.
    let mut again = 0;
    for _ in 0..100 {
        let first = event(false, false);
        win_over(first);
        set(first as Handle);
        // SAFETY: the test's own handle.
        unsafe { CloseHandle(first as Handle) };
        let next = event(false, false);
        again += u32::from(next == first);
        assert!(!ours(next));
        assert_eq!(wait(next as Handle, 0), WAIT_TIMEOUT);
        close(next);
    }
    assert!(again > 30, "{again} of 100");
}

/// What a storm brought.
#[derive(Debug, Default)]
struct Storm {
    rounds: u64,
    /// Waits that took as long as they may: a wake was lost.
    lost: u64,
    /// Waits that ended with nothing set for them, or before what was set for could be seen.
    wrong: u64,
    longest: Duration,
    over_20_ms: u64,
    over_40_ms: u64,
}

impl Storm {
    fn waited(&mut self, took: Duration) {
        self.longest = self.longest.max(took);
        self.over_20_ms += u64::from(took > Duration::from_millis(20));
        self.over_40_ms += u64::from(took > Duration::from_millis(40));
    }

    fn and(&mut self, other: &Storm) {
        self.rounds += other.rounds;
        self.lost += other.lost;
        self.longest = self.longest.max(other.longest);
        self.over_20_ms += other.over_20_ms;
        self.over_40_ms += other.over_40_ms;
    }
}

/// `pairs` pairs of threads answer each other, `rounds` rounds each. A wait may take `limit`. `shaken`: another thread gives
/// all the events back over and over, so that they change hands. It waits each time until every pair has come on since: the
/// next return would wake whoever the last one has lost. Ends at the first wake that is lost.
fn pairs(pairs: usize, rounds: u64, limit: Duration, most_us: u32, shaken: bool) -> Storm {
    let storm = Mutex::new(Storm::default());
    let (stop, done, wrong) = (AtomicBool::new(false), AtomicUsize::new(0), AtomicU64::new(0));
    let all: Vec<_> = (0..pairs).map(|_| [event(false, false), event(false, false)]).collect();
    let data: Vec<_> = (0..pairs).map(|_| [AtomicU64::new(0), AtomicU64::new(0)]).collect();
    let work = |us: u32| {
        if us != 0 {
            let due = Instant::now() + Duration::from_nanos(u64::from(chance() % (us * 1000)));
            while Instant::now() < due {
                spin_loop();
            }
        }
    };
    thread::scope(|s| {
        for (events, data) in all.iter().zip(&data) {
            for side in 0..2 {
                let (storm, stop, done, wrong) = (&storm, &stop, &done, &wrong);
                s.spawn(move || {
                    let mut own = Storm::default();
                    let hear = |own: &mut Storm| {
                        let t = Instant::now();
                        let answer = wait(events[side] as Handle, limit.as_millis() as u32);
                        let took = t.elapsed();
                        own.waited(took);
                        if stop.load(SeqCst) {
                            return false;
                        }
                        if answer != WAIT_OBJECT_0 || took > limit * 9 / 10 {
                            own.lost += 1;
                            stop.store(true, SeqCst);
                            return false;
                        }
                        true
                    };
                    for n in 1..=rounds {
                        // Only an atomic so that the check itself is sound; the events alone order it.
                        if side == 1 && !hear(&mut own) {
                            break;
                        }
                        if side == 1 && data[0].load(Relaxed) != n {
                            wrong.fetch_add(1, SeqCst);
                            stop.store(true, SeqCst);
                            break;
                        }
                        work(most_us);
                        data[side].store(n, Relaxed);
                        assert_eq!(set(events[1 - side] as Handle), 1);
                        if side == 0 {
                            work(most_us / 2);
                            if !hear(&mut own) {
                                break;
                            }
                            if data[1].load(Relaxed) != n {
                                wrong.fetch_add(1, SeqCst);
                                stop.store(true, SeqCst);
                                break;
                            }
                            own.rounds += 1;
                        }
                    }
                    if done.fetch_add(1, SeqCst) == 2 * pairs - 1 {
                        stop.store(true, SeqCst);
                    }
                    storm.lock().unwrap().and(&own);
                });
            }
        }
        if shaken {
            s.spawn(|| {
                let at = || -> Vec<u64> { data.iter().map(|d| d[1].load(SeqCst)).collect() };
                while !stop.load(SeqCst) {
                    let before = at();
                    for &event in all.iter().flatten() {
                        if ours(event) {
                            slot(event as Handle).unwrap().give_back(event as Handle, Next::Again, None);
                        }
                    }
                    spin(u64::from(chance() % 40));
                    while !stop.load(SeqCst) && at().iter().zip(&before).any(|(now, before)| *now < rounds.min(before + 2)) {
                        thread::yield_now();
                    }
                }
            });
        }
    });
    all.iter().flatten().for_each(|&e| close(e));
    Storm { wrong: wrong.load(SeqCst), ..storm.into_inner().unwrap() }
}

/// Several threads set one event for one or more that wait for it; `elsewhere`: some of the sets go to the host directly.
/// Every piece of work must be done soon after its set.
fn work_shared(setters: usize, waiters: usize, pieces: u64, elsewhere: bool, limit: Duration) -> Storm {
    let event = event(false, false);
    win_over(event);
    let (open, finished, stop, lost) = (AtomicU64::new(0), AtomicU64::new(0), AtomicBool::new(false), AtomicU64::new(0));
    let (longest, still) = (AtomicU64::new(0), AtomicUsize::new(waiters));
    thread::scope(|s| {
        for _ in 0..waiters {
            s.spawn(|| {
                while !stop.load(SeqCst) {
                    // Sometimes a short time, sometimes only a look, so that running out meets a set.
                    let ms = [u32::MAX, u32::MAX, 0, 1, 2][chance() as usize % 5];
                    wait(event as Handle, ms);
                    let some = open.swap(0, SeqCst);
                    finished.fetch_add(some, SeqCst);
                    if some != 0 && waiters > 1 && chance() % 4 == 0 {
                        spin(5);
                    }
                }
                still.fetch_sub(1, SeqCst);
            });
        }
        let setting: Vec<_> = (0..setters)
            .map(|me| {
                let (open, finished, stop, lost, longest) = (&open, &finished, &stop, &lost, &longest);
                s.spawn(move || {
                    for n in 0..pieces {
                        open.fetch_add(1, SeqCst);
                        if elsewhere && me == 0 && n % 512 == 7 {
                            // SAFETY: the test's event.
                            unsafe { host::SetEvent(event as Handle) };
                        } else {
                            set(event as Handle);
                        }
                        if chance() % 8 == 0 {
                            // All done? Whatever is open now was set for.
                            let t = Instant::now();
                            let until = finished.load(SeqCst) + open.load(SeqCst);
                            while open.load(SeqCst) != 0 && finished.load(SeqCst) < until {
                                if t.elapsed() > limit || stop.load(SeqCst) {
                                    if !stop.swap(true, SeqCst) {
                                        lost.fetch_add(1, SeqCst);
                                    }
                                    return;
                                }
                                thread::yield_now();
                            }
                            longest.fetch_max(t.elapsed().as_micros() as u64, SeqCst);
                        }
                        if stop.load(SeqCst) {
                            return;
                        }
                    }
                })
            })
            .collect();
        for one in setting {
            one.join().unwrap();
        }
        let t = Instant::now();
        while lost.load(SeqCst) == 0 && finished.load(SeqCst) != setters as u64 * pieces {
            if t.elapsed() > limit {
                lost.fetch_add(1, SeqCst);
            }
            thread::yield_now();
        }
        stop.store(true, SeqCst);
        // Everyone out of an endless wait.
        let_go(event as Handle);
        while still.load(SeqCst) != 0 {
            // SAFETY: the test's event.
            unsafe { host::SetEvent(event as Handle) };
            thread::sleep(Duration::from_millis(1));
        }
    });
    close(event);
    Storm { rounds: finished.load(SeqCst), lost: lost.load(SeqCst), longest: Duration::from_micros(longest.load(SeqCst)), ..Storm::default() }
}

const SOON: Duration = Duration::from_secs(4);

#[test]
fn threads_that_answer_each_other_never_miss_a_wake() {
    // Nobody looks, so nobody saves a wake that was lost.
    for (n, stretch, shaken) in [(1, 0, false), (3, 0, false), (2, 20, false), (2, 20, true), (2, 0, true)] {
        let _one = alone_here(NOBODY_LOOKS, stretch, 3);
        let taken = took(TAKEN);
        let storm = pairs(n, 3_000, SOON, 6, shaken);
        println!("{n} pairs, stretch {stretch}, shaken {shaken}: {storm:?}, taken over {}", took(TAKEN) - taken);
        assert_eq!((storm.lost, storm.wrong, storm.rounds), (0, 0, 3_000 * n as u64), "{}", line());
        assert!(took(TAKEN) > taken);
    }
}

#[test]
fn several_that_set_and_several_that_wait_lose_no_work() {
    for (setters, waiters, stretch) in [(3, 1, 0), (3, 1, 20), (2, 3, 0), (2, 3, 20)] {
        let _one = alone_here(NOBODY_LOOKS, stretch, 3);
        let storm = work_shared(setters, waiters, 3_000, false, SOON);
        println!("{setters} set, {waiters} wait, stretch {stretch}: {storm:?}");
        assert_eq!(storm.lost, 0, "{}", line());
    }
}

/// Each wait that says it was set was set for: a wait that runs out takes no set with it, and none comes from nowhere.
#[test]
fn a_wait_that_runs_out_takes_nothing_with_it() {
    for stretch in [0, 12] {
        let _one = alone_here(NOBODY_LOOKS, stretch, 3);
        let event = event(false, false);
        win_over(event);
        let (asked, heard, stop) = (AtomicU64::new(0), AtomicU64::new(0), AtomicBool::new(false));
        let (mut out, rounds) = (0u64, 8_000);
        thread::scope(|s| {
            s.spawn(|| {
                for n in 1..=rounds {
                    spin(u64::from(chance() % 400) * u64::from(chance() % 8 == 0));
                    asked.store(n, SeqCst);
                    set(event as Handle);
                    let t = Instant::now();
                    while heard.load(SeqCst) != n {
                        assert!(t.elapsed() < SOON, "round {n}: the set is gone; {}", line());
                        spin_loop();
                    }
                }
                stop.store(true, SeqCst);
            });
            let mut last = 0;
            while !stop.load(SeqCst) {
                match wait(event as Handle, chance() % 2) {
                    WAIT_OBJECT_0 => {
                        last += 1;
                        assert_eq!(asked.load(SeqCst), last, "a set from nowhere");
                        heard.store(last, SeqCst);
                    }
                    answer => {
                        assert_eq!(answer, WAIT_TIMEOUT);
                        out += 1;
                    }
                }
            }
        });
        println!("stretch {stretch}: {rounds} sets heard, {out} waits ran out");
        assert!(ours(event));
        close(event);
    }
}

#[test]
fn a_set_or_a_wait_from_elsewhere_still_arrives() {
    let _one = alone_here(0, 0, 4);
    // SAFETY: plain calls on the test's events, which outlive the threads.
    unsafe {
        // Set by the host's own call: once a few milliseconds late, then the event is the host's for good.
        let event = event(false, false);
        win_over(event);
        let mut late = Vec::new();
        for round in 0..12 {
            let asleep = ours(event);
            let set_at = Mutex::new(Instant::now());
            thread::scope(|s| {
                s.spawn(|| {
                    thread::sleep(Duration::from_millis(3));
                    *set_at.lock().unwrap() = Instant::now();
                    host::SetEvent(event as Handle);
                });
                assert_eq!(wait(event as Handle, 4_000), WAIT_OBJECT_0, "round {round}");
            });
            let took = set_at.lock().unwrap().elapsed();
            assert!(took < Duration::from_secs(1), "{took:?}");
            late.push((asleep, took));
            for _ in 0..20 {
                set(event as Handle);
                assert_eq!(wait(event as Handle, 1000), WAIT_OBJECT_0);
            }
        }
        println!("sets from elsewhere came after {late:?}");
        assert!(late[0].0 && !late[1..].iter().any(|l| l.0), "ours the first time only");
        close(event);
        // Waited for by the host's own call.
        let event = self::event(false, false);
        win_over(event);
        let lain = took(LAIN);
        thread::scope(|s| {
            let waits = s.spawn(|| {
                let t = Instant::now();
                (host::WaitForSingleObject(event as Handle, 4_000), t.elapsed())
            });
            thread::sleep(Duration::from_millis(3));
            set(event as Handle);
            let (answer, after) = waits.join().unwrap();
            println!("a wait from elsewhere ended after {after:?}");
            assert_eq!(answer, WAIT_OBJECT_0);
            assert!(after < Duration::from_secs(1));
        });
        // (Told right behind the set; on a busy machine it may take a while.)
        let told = |n: u64| {
            let t = Instant::now();
            while took(LAIN) < n && t.elapsed() < Duration::from_secs(4) {
                thread::sleep(Duration::from_millis(u64::from(TICK_MS)));
            }
            took(LAIN)
        };
        assert_eq!(told(lain + 1), lain + 1);
        // One took it who does not come by here: never again.
        for _ in 0..20 {
            set(event as Handle);
            assert_eq!(wait(event as Handle, 1000), WAIT_OBJECT_0);
        }
        assert!(!ours(event) && slot(event as Handle).unwrap().after.load(SeqCst) == NEVER);
        close(event);
        // Set long before it is waited for, over and over: it goes to the host and comes back each time.
        let event = self::event(false, false);
        for round in 1..=5 {
            win_over(event);
            // Counted from here: a set from before may be told only now.
            let before = took(LAIN);
            set(event as Handle);
            assert_eq!(told(before + 1), before + 1);
            assert!(!ours(event), "round {round}");
            assert_eq!([wait(event as Handle, 0), wait(event as Handle, 0)], [WAIT_OBJECT_0, WAIT_TIMEOUT]);
        }
        close(event);
        // And work that is set for by both.
        let storm = work_shared(2, 1, 4_000, true, SOON);
        println!("sets from both: {storm:?}; {}", line());
        assert_eq!(storm.lost, 0);
    }
}

#[test]
fn a_thread_held_still_in_its_sleep_wakes_afterwards() {
    let _one = alone_here(0, 0, 4);
    let event = event(false, false);
    win_over(event);
    let id = AtomicU32::new(0);
    // SAFETY: plain calls on a thread of the test's.
    unsafe {
        thread::scope(|s| {
            let sleeper = s.spawn(|| {
                id.store(host::GetCurrentThreadId(), SeqCst);
                wait(event as Handle, 4_000)
            });
            while id.load(SeqCst) == 0 {
                thread::yield_now();
            }
            thread::sleep(Duration::from_millis(5));
            let thread = host::OpenThread(host::THREAD_SUSPEND_RESUME, 0, id.load(SeqCst));
            assert!(!thread.is_null());
            assert_eq!(host::SuspendThread(thread), 0);
            set(event as Handle);
            thread::sleep(Duration::from_millis(5));
            assert_eq!(host::ResumeThread(thread), 1);
            CloseHandle(thread);
            assert_eq!(sleeper.join().unwrap(), WAIT_OBJECT_0);
        });
    }
    close(event);
}

/// One thread hands out work to `workers` others, each asleep on an event of its own, and the last one done wakes it: as a
/// title's jobs go.
fn star(workers: usize, rounds: u64, limit: Duration, most_us: u32) -> Storm {
    let go: Vec<_> = (0..workers).map(|_| event(false, false)).collect();
    let done = event(false, false);
    let (round, left, stop, wrong) = (AtomicU64::new(0), AtomicUsize::new(0), AtomicBool::new(false), AtomicU64::new(0));
    let storm = Mutex::new(Storm::default());
    let hear = |event: usize, own: &mut Storm| {
        let t = Instant::now();
        let answer = wait(event as Handle, limit.as_millis() as u32);
        if stop.load(SeqCst) {
            return false;
        }
        own.waited(t.elapsed());
        if answer != WAIT_OBJECT_0 {
            own.lost += 1;
            stop.store(true, SeqCst);
        }
        answer == WAIT_OBJECT_0
    };
    thread::scope(|s| {
        for &mine in &go {
            let (round, left, stop, wrong, storm, hear) = (&round, &left, &stop, &wrong, &storm, &hear);
            s.spawn(move || {
                let mut own = Storm::default();
                let mut seen = 0;
                while hear(mine, &mut own) {
                    seen += 1;
                    if round.load(Relaxed) != seen {
                        wrong.fetch_add(1, SeqCst);
                        stop.store(true, SeqCst);
                    }
                    spin(u64::from(chance() % (most_us + 1)));
                    if left.fetch_sub(1, SeqCst) == 1 {
                        set(done as Handle);
                    }
                }
                storm.lock().unwrap().and(&own);
            });
        }
        let mut own = Storm::default();
        for n in 1..=rounds {
            round.store(n, Relaxed);
            left.store(workers, SeqCst);
            for &e in &go {
                set(e as Handle);
            }
            if !hear(done, &mut own) {
                break;
            }
            own.rounds += 1;
        }
        stop.store(true, SeqCst);
        for &e in &go {
            set(e as Handle);
        }
        storm.lock().unwrap().and(&own);
    });
    go.iter().for_each(|&e| close(e));
    close(done);
    Storm { wrong: wrong.load(SeqCst), ..storm.into_inner().unwrap() }
}

/// Two threads that answer each other by the host's own events until `stop`: how often the machine alone makes a wait long.
fn beside(stop: &AtomicBool, most_us: u32) -> Storm {
    let events = [event(false, false), event(false, false)];
    let storm = Mutex::new(Storm::default());
    thread::scope(|s| {
        for side in 0..2 {
            let storm = &storm;
            s.spawn(move || {
                let mut own = Storm::default();
                while !stop.load(SeqCst) {
                    spin(u64::from(chance() % most_us.max(1)));
                    // SAFETY: the test's events. A limit, so that the other's end ends this too.
                    let answer = unsafe {
                        host::SetEvent(events[1 - side] as Handle);
                        let t = Instant::now();
                        let answer = host::WaitForSingleObject(events[side] as Handle, 400);
                        own.waited(t.elapsed());
                        answer
                    };
                    own.lost += u64::from(answer != WAIT_OBJECT_0 && !stop.load(SeqCst));
                    own.rounds += side as u64;
                }
                // SAFETY: as above.
                unsafe { host::SetEvent(events[1 - side] as Handle) };
                storm.lock().unwrap().and(&own);
            });
        }
    });
    events.iter().for_each(|&e| close(e));
    storm.into_inner().unwrap()
}

/// The long run, alone: `WINMAC_TEST_ROUNDS` rounds in all for each way.
#[test]
#[ignore = "takes a minute or more"]
fn millions_of_wakes() {
    let rounds = asked("WINMAC_TEST_ROUNDS", 1_000_000);
    for (n, stretch, shaken, us) in [(1u64, 0, false, 0), (1, 0, false, 4), (2, 0, false, 20), (2, 40, false, 4), (2, 40, true, 4), (2, 0, true, 4)] {
        let _one = alone_here(NOBODY_LOOKS, stretch, 3);
        let each = rounds / n / if stretch != 0 { 4 } else { 1 };
        let (taken, t) = (took(TAKEN), Instant::now());
        let stop = AtomicBool::new(false);
        let (storm, others) = thread::scope(|s| {
            let others = s.spawn(|| beside(&stop, us));
            let storm = pairs(n as usize, each, SOON, us, shaken);
            stop.store(true, SeqCst);
            (storm, others.join().unwrap())
        });
        println!(
            "{n} pairs, up to {us} us, stretch {stretch}, shaken {shaken}: {storm:?} in {:.1?}, taken over {}; beside it by the host {others:?}",
            t.elapsed(),
            took(TAKEN) - taken
        );
        assert_eq!((storm.lost, storm.wrong, storm.rounds), (0, 0, each * n), "{}", line());
    }
    for (setters, waiters, stretch) in [(3, 1, 0), (3, 1, 40), (2, 3, 0), (2, 3, 40)] {
        let _one = alone_here(NOBODY_LOOKS, stretch, 3);
        let t = Instant::now();
        let storm = work_shared(setters, waiters, rounds / 8 / setters as u64, false, SOON);
        println!("{setters} set, {waiters} wait, stretch {stretch}: {storm:?} in {:.1?}", t.elapsed());
        assert_eq!(storm.lost, 0, "{}", line());
    }
    println!("{}", line());
}

/// `WINMAC_TEST_ROUNDS` sets in all for each way, as a title's jobs go. Nobody looks after the events, so nothing is mended;
/// the last way with the look, which may find a thread late only when the machine lets it wait.
#[test]
#[ignore = "takes a minute or more"]
fn a_million_jobs_handed_out() {
    let sets = asked("WINMAC_TEST_ROUNDS", 1_000_000);
    for (workers, stretch, us, broken) in [(1u64, 0, 0, NOBODY_LOOKS), (4, 0, 2, NOBODY_LOOKS), (9, 0, 5, NOBODY_LOOKS), (9, 60, 5, NOBODY_LOOKS), (9, 0, 5, 0)] {
        let _one = alone_here(broken, stretch, 3);
        let rounds = sets / (workers + 1);
        let (taken, late, t, stop) = (took(TAKEN), took(LATE), Instant::now(), AtomicBool::new(false));
        let (storm, others) = thread::scope(|s| {
            let others = s.spawn(|| beside(&stop, us));
            let storm = star(workers as usize, rounds, SOON, us);
            stop.store(true, SeqCst);
            (storm, others.join().unwrap())
        });
        println!(
            "{workers} workers, up to {us} us, stretch {stretch}, looked after {}: {storm:?} in {:.1?}, taken over {}, late {}; beside it by the host {others:?}",
            broken == 0,
            t.elapsed(),
            took(TAKEN) - taken,
            took(LATE) - late
        );
        assert_eq!((storm.lost, storm.wrong, storm.rounds), (0, 0, rounds), "{}", line());
    }
}

/// With the net and the turns of the measuring switch.
#[test]
#[ignore = "takes a minute or more"]
fn millions_of_wakes_in_turns() {
    let rounds = asked("WINMAC_TEST_ROUNDS", 1_000_000);
    let _one = alone_here(0, 0, FIRST);
    let (stop, turns, late) = (AtomicBool::new(false), AtomicU32::new(0), took(LATE));
    thread::scope(|s| {
        s.spawn(|| {
            while !stop.load(SeqCst) {
                thread::sleep(Duration::from_millis(40));
                RESTS.store(!RESTS.load(SeqCst), SeqCst);
                turns.fetch_add(1, SeqCst);
            }
        });
        let storm = pairs(2, rounds / 2, SOON, 6, false);
        stop.store(true, SeqCst);
        println!("in turns: {storm:?}, {} turns, found late {}; {}", turns.load(SeqCst), took(LATE) - late, line());
        assert_eq!((storm.lost, storm.wrong), (0, 0));
    });
}

/// The counter-tests: the same storms must find each way to break it.
#[test]
#[ignore = "alone: breaks the events on purpose"]
fn a_broken_one_is_found_out() {
    let limit = Duration::from_millis(400);
    for (what, name, shaken) in [(SETS_BLINDLY, "a set that looks for sleepers first", false), (NEVER_MIND_OTHERS, "a take-over that minds nobody", true)] {
        let _one = alone_here(NOBODY_LOOKS | what, 20, 3);
        let mut found = None;
        for turn in 0..40 {
            let storm = pairs(2, 20_000, limit, 6, shaken);
            if storm.lost + storm.wrong != 0 {
                found = Some((turn, storm));
                break;
            }
        }
        println!("{name}: {found:?}");
        assert!(found.is_some(), "{name} was not found out");
    }
    // The same without the fault.
    let _one = alone_here(NOBODY_LOOKS, 20, 3);
    let storm = pairs(2, 20_000, limit, 6, true);
    println!("as it is: {storm:?}");
    assert_eq!((storm.lost, storm.wrong), (0, 0));
}

/// Ends the process with threads asleep on an event of ours, and one that sets while it ends.
#[test]
#[ignore = "alone: ends the process"]
fn the_process_ends_with_threads_asleep() {
    let _one = alone_here(0, 0, 4);
    let event = event(false, false);
    win_over(event);
    for n in 0..4 {
        thread::spawn(move || {
            loop {
                if n == 3 {
                    set(event as Handle);
                } else {
                    wait(event as Handle, u32::MAX);
                }
            }
        });
    }
    thread::sleep(Duration::from_millis(50));
    println!("ending; {}", line());
    std::process::exit(33);
}

/// Work of one length in instructions, about `us` microseconds of it.
fn labour(us: u64, sum: &mut u64) {
    for _ in 0..us * 900 {
        *sum = sum.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(*sum >> 7);
    }
    std::hint::black_box(*sum);
}

/// Protects pages and writes to them until `quiet`, as the watches of a running title do.
fn protect_pages(quiet: &AtomicBool) {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READONLY, PAGE_READWRITE, VirtualAlloc, VirtualFree, VirtualProtect,
    };
    const SIZE: usize = 1 << 24;
    // SAFETY: a region of this thread's own, written only where it may be.
    unsafe {
        let region = VirtualAlloc(null(), SIZE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).cast::<u8>();
        assert!(!region.is_null());
        while !quiet.load(Relaxed) {
            let at = region.add(chance() as usize % (SIZE >> 16) << 16);
            VirtualProtect(at.cast(), 1 << 14, PAGE_READONLY, &mut 0);
            VirtualProtect(at.cast(), 1 << 14, PAGE_READWRITE, &mut 0);
            at.write_volatile(1);
        }
        VirtualFree(region.cast(), 0, MEM_RELEASE);
    }
}

/// Pairs that answer each other by our events and as many by the host's, all at the same time, beside threads that protect
/// pages: which come further in `WINMAC_TEST_SECONDS`. What else the machine does meets both.
#[test]
#[ignore = "a measurement"]
fn side_by_side() {
    let _one = alone_here(0, 0, FIRST);
    let [seconds, noise, work, n] = [("SECONDS", 5), ("NOISE", 2), ("WORK", 15), ("PAIRS", 1)].map(|(k, usual)| asked(&format!("WINMAC_TEST_{k}"), usual));
    let (stop, rounds) = (AtomicBool::new(false), [AtomicU64::new(0), AtomicU64::new(0)]);
    let all: Vec<_> = (0..2 * n as usize).map(|k| (k % 2, [event(false, false), event(false, false)])).collect();
    let t = Instant::now();
    thread::scope(|s| {
        for _ in 0..noise {
            s.spawn(|| protect_pages(&stop));
        }
        for &(way, events) in &all {
            for side in 0..2 {
                let (stop, rounds) = (&stop, &rounds);
                s.spawn(move || {
                    let [mine, others] = [events[side] as Handle, events[1 - side] as Handle];
                    // SAFETY: the test's events.
                    let hear = || if way == 0 { wait(mine, 1000) } else { unsafe { host::WaitForSingleObject(mine, 1000) } };
                    // SAFETY: as above.
                    let tell = || if way == 0 { set(others) } else { unsafe { host::SetEvent(others) } };
                    let mut sum = side as u64 + 1;
                    let mut own = 0;
                    if side == 1 {
                        hear();
                    }
                    while !stop.load(Relaxed) {
                        labour(work, &mut sum);
                        tell();
                        hear();
                        own += 1;
                    }
                    tell();
                    rounds[way].fetch_add(own, SeqCst);
                });
            }
        }
        thread::sleep(Duration::from_secs(seconds));
        stop.store(true, SeqCst);
    });
    let us = t.elapsed().as_secs_f64() * 1e6 * n as f64 * 2.0;
    let [ours, hosts] = rounds.each_ref().map(|r| us / r.load(SeqCst) as f64);
    println!("side by side, {n} pairs each, work {work}, {noise} that protect pages: a round takes {ours:.2} us by our events, {hosts:.2} by the host's");
    all.iter().flat_map(|(_, events)| events).for_each(|&e| close(e));
}

/// As [`star`], until `stop`, by our events or by the host's: rounds, how many of them took longer than 1, 5, 20 and 40 ms, the
/// longest, and waits that ran out.
fn star_until(stop: &AtomicBool, workers: usize, ours: bool, us: u64) -> (u64, [u64; 4], Duration, u64) {
    // SAFETY: the test's events.
    let tell = |e: usize| if ours { set(e as Handle) } else { unsafe { host::SetEvent(e as Handle) } };
    // SAFETY: as above.
    let hear = |e: usize| WAIT_OBJECT_0 == if ours { wait(e as Handle, 2_000) } else { unsafe { host::WaitForSingleObject(e as Handle, 2_000) } };
    let go: Vec<_> = (0..workers).map(|_| event(false, false)).collect();
    let done = event(false, false);
    let (left, over, lost) = (AtomicUsize::new(0), AtomicBool::new(false), AtomicU64::new(0));
    let (mut rounds, mut long, mut longest) = (0, [0; 4], Duration::ZERO);
    thread::scope(|s| {
        for &mine in &go {
            let (left, over, lost, tell, hear) = (&left, &over, &lost, &tell, &hear);
            s.spawn(move || {
                let mut sum = mine as u64;
                loop {
                    lost.fetch_add(u64::from(!hear(mine)), SeqCst);
                    if over.load(SeqCst) {
                        break;
                    }
                    labour(us, &mut sum);
                    if left.fetch_sub(1, SeqCst) == 1 {
                        tell(done);
                    }
                }
            });
        }
        while !stop.load(SeqCst) {
            let t = Instant::now();
            left.store(workers, SeqCst);
            for &e in &go {
                tell(e);
            }
            lost.fetch_add(u64::from(!hear(done)), SeqCst);
            let took = t.elapsed();
            rounds += 1;
            for (n, ms) in long.iter_mut().zip([1, 5, 20, 40]) {
                *n += u64::from(took > Duration::from_millis(ms));
            }
            longest = longest.max(took);
        }
        over.store(true, SeqCst);
        for &e in &go {
            tell(e);
        }
    });
    go.iter().for_each(|&e| close(e));
    close(done);
    (rounds, long, longest, lost.load(SeqCst))
}

/// Two stars alike at the same time, one by our events, one by the host's: whose rounds are held up more often. `NOISE` threads
/// that only work beside them, so that there are more threads than cores.
#[test]
#[ignore = "a measurement"]
fn two_stars_side_by_side() {
    let _one = alone_here(0, 0, FIRST);
    let [seconds, noise, work, n] = [("SECONDS", 5), ("NOISE", 0), ("WORK", 15), ("PAIRS", 4)].map(|(k, usual)| asked(&format!("WINMAC_TEST_{k}"), usual));
    let (stop, late) = (AtomicBool::new(false), took(LATE));
    let (ours, hosts) = thread::scope(|s| {
        for k in 0..noise {
            let stop = &stop;
            s.spawn(move || {
                let mut sum = k;
                while !stop.load(Relaxed) {
                    labour(50, &mut sum);
                }
            });
        }
        let [ours, hosts] = [true, false].map(|ours| {
            let stop = &stop;
            s.spawn(move || star_until(stop, n as usize, ours, work))
        });
        thread::sleep(Duration::from_secs(seconds));
        stop.store(true, SeqCst);
        (ours.join().unwrap(), hosts.join().unwrap())
    });
    for (name, (rounds, long, longest, lost)) in [("ours", ours), ("hosts", hosts)] {
        let us = seconds as f64 * 1e6 / rounds as f64;
        println!("two stars, {n} workers, work {work}, noise {noise}: {name:5} {rounds:7} rounds, {us:7.1} us each, over 1/5/20/40 ms {long:?}, longest {longest:.1?}, ran out {lost}");
    }
    println!("two stars: found late {}", took(LATE) - late);
    assert_eq!((ours.3, hosts.3), (0, 0));
}

/// What it costs to look after `WINMAC_TEST_EVENTS` events of ours, every [`TICK_MS`] in earnest.
#[test]
#[ignore = "a measurement"]
fn what_the_looks_cost() {
    let _one = alone_here(NOBODY_LOOKS, 0, 4);
    let n = asked("WINMAC_TEST_EVENTS", 64);
    let all: Vec<_> = (0..n).map(|_| event(false, false)).collect();
    all.iter().for_each(|&e| win_over(e));
    assert!(all.iter().all(|&e| ours(e)));
    BROKEN.store(0, SeqCst);
    let mut took: Vec<_> = (0..asked("WINMAC_TEST_ROUNDS", 5_000))
        .map(|_| {
            let t = Instant::now();
            look_once();
            t.elapsed().as_nanos() as f64 / n as f64
        })
        .collect();
    took.sort_by(f64::total_cmp);
    println!("one look at one of {n} events: {:.0} ns at best, {:.0} in the middle", took[0], took[took.len() / 2]);
    assert!(all.iter().all(|&e| ours(e)));
    all.iter().for_each(|&e| close(e));
}

/// What one wake and sleep costs: `WINMAC_TEST_HOST=1` with the host's events, 2 only the work, else with ours; `WINMAC_TEST_PAIRS`,
/// `WINMAC_TEST_ROUNDS` (of each pair), `WINMAC_TEST_WORK` (microseconds each side works a round), `WINMAC_TEST_NOISE` threads
/// beside it that protect pages and write to them, as the watches of a running title do.
#[test]
#[ignore = "a measurement"]
fn what_a_round_costs() {
    let _one = alone_here(0, 0, FIRST);
    let (n, rounds, work) = (asked("WINMAC_TEST_PAIRS", 1), asked("WINMAC_TEST_ROUNDS", 100_000), asked("WINMAC_TEST_WORK", 15));
    let way = asked("WINMAC_TEST_HOST", 0);
    let all: Vec<_> = (0..n).map(|_| [event(false, false), event(false, false)]).collect();
    let (quiet, left) = (AtomicBool::new(false), AtomicUsize::new(2 * n as usize));
    let t = Instant::now();
    thread::scope(|s| {
        for _ in 0..asked("WINMAC_TEST_NOISE", 0) {
            s.spawn(|| protect_pages(&quiet));
        }
        for events in &all {
            for side in 0..2 {
                let (quiet, left) = (&quiet, &left);
                s.spawn(move || {
                    let [mine, others] = [events[side] as Handle, events[1 - side] as Handle];
                    // SAFETY: the test's events.
                    let hear = || match way {
                        0 => drop(wait(mine, u32::MAX)),
                        1 => drop(unsafe { host::WaitForSingleObject(mine, u32::MAX) }),
                        _ => {}
                    };
                    let mut sum = side as u64 + 1;
                    for _ in 0..rounds {
                        if side == 1 {
                            hear();
                        }
                        labour(work, &mut sum);
                        match way {
                            0 => drop(set(others)),
                            // SAFETY: as above.
                            1 => drop(unsafe { host::SetEvent(others) }),
                            _ => {}
                        }
                        if side == 0 {
                            hear();
                        }
                    }
                    if left.fetch_sub(1, SeqCst) == 1 {
                        quiet.store(true, SeqCst);
                    }
                });
            }
        }
    });
    let gone = t.elapsed();
    println!("way {way}, {n} pairs, {rounds} rounds, work {work}: {:.3} s, {:.2} us a round; {}", gone.as_secs_f64(), gone.as_secs_f64() * 1e6 / rounds as f64, line());
    all.iter().flatten().for_each(|&e| close(e));
}
