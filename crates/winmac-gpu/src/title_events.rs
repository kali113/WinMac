// SPDX-License-Identifier: GPL-3.0-or-later
//! mac: the title's events, kept here instead of in Wine (`WINMAC_OWN_EVENTS=1`; off unless set).
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! The title's threads wake each other many times a frame, each time with `SetEvent` on an event that resets itself and
//! `WaitForSingleObject` in the one thread it is for. Wine keeps an event in memory that every process of the
//! prefix can reach, so it sleeps and wakes through the kernel's *shared* wait on an address, and it goes to the kernel for
//! every set, also when nobody sleeps. Here such an event is a word of this process: a set with nobody asleep stays in
//! user space, and a sleep is `WaitOnAddress`, the process's own wait, which needs no look into the memory map.
//!
//! An event is the host's until it has proven itself: [`FIRST`] sets by the title (or by this layer for it, [`set`]), every
//! one of them answered by exactly one wait that came by here, and nobody else in a call on it. Then a waiter that has just
//! been woken takes it over ([`Slot::take_over`]). The handle stays the host's, so everything else still works with it, and
//! the event goes back ([`Slot::give_back`]) as soon as anything else asks for it:
//!
//! - a call that needs the host's object (`WaitForMultipleObjects`, `DuplicateHandle`, ...): at once and for good ([`let_go`]);
//! - a set from elsewhere (another process, a file read, a library): a thread looks every [`TICK_MS`] whether the host's
//!   event, which nobody here touches any more, is set; also for good;
//! - a wait from elsewhere: a set nobody has taken for [`LAY`] looks is handed to the host. If a wait here takes it after
//!   all (the thread was only busy), the event may be taken over again; if not, the numbers never fit again.
//!
//! So a use nobody thought of costs some milliseconds once, and never a hang.
//!
//! The word: [`HOST`]; [`LOCK`] while it changes hands (a few microseconds); or [`OWN`] with a number that changes with every
//! take-over, [`SIG`] and how many sleep. Every change is one exchange of the whole word, so a set either sees the sleeper
//! counted, and wakes it, or the sleeper sees the set.
//!
//! `WINMAC_OWN_EVENTS_WECHSEL=N`, for measuring: off, on, on, off, ... for N seconds each (-N: on first); every change is
//! told, with the host's clock in nanoseconds.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use core::ffi::c_void;
use std::hint::spin_loop;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed, Ordering::SeqCst, fence};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{GetLastError, SetLastError, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{self as host, WaitOnAddress, WakeByAddressAll, WakeByAddressSingle};

/// A handle.
type Handle = *mut c_void;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSetEvent(event: Handle, before: *mut i32) -> i32;
    fn NtResetEvent(event: Handle, before: *mut i32) -> i32;
    fn NtQueryEvent(event: Handle, class: u32, info: *mut [i32; 2], length: u32, written: *mut u32) -> i32;
    fn NtQueryObject(object: Handle, class: u32, info: *mut [u32; 14], length: u32, written: *mut u32) -> i32;
}

/// The host has the event.
const HOST: u32 = 0;
/// It is changing hands; whoever comes waits for the end of it.
const LOCK: u32 = 1;
const OWN: u32 = 1 << 31;
/// Set, and nobody has taken it yet.
const SIG: u32 = 1 << 30;
/// Which take-over this is: a sleeper of one before is not counted any more.
const TURN: u32 = 0x3fff << 16;
const ONE_TURN: u32 = 1 << 16;
const SLEEPERS: u32 = 0xffff;

/// Sets an event is watched for before a take-over.
const FIRST: u32 = 64;
/// [`Slot::after`]: stays with the host until the handle is closed.
const NEVER: u32 = u32::MAX;
/// How often the thread looks, in milliseconds, and after how many looks a set that lies there goes to the host.
const TICK_MS: u32 = 5;
const LAY: u32 = 8;
/// How long a take-over waits for others to leave the host's calls.
const PATIENCE: Duration = Duration::from_micros(30);
/// Looks between two lines of counts (30 s).
const TELL_EVERY: u32 = 30_000 / TICK_MS;

/// What there is of an event here, by its handle. One cache line.
#[repr(align(64))]
struct Slot {
    word: AtomicU32,
    /// Threads in one of the host's calls on it (or about to look at the word again before it).
    inside: AtomicU32,
    /// While the host has it: sets by the title that changed it, and waits that took one.
    sets: AtomicU32,
    waits: AtomicU32,
    /// Sets needed for the next take-over (0: [`FIRST`]).
    after: AtomicU32,
    turn: AtomicU32,
    /// Take-overs given up because others were in the host's calls.
    given_up: AtomicU32,
    /// Looks the same set has lain there for, and the waits that had taken one here at the last look.
    lay: AtomicU32,
    taken: AtomicU32,
    /// On the list of those looked at.
    listed: AtomicU32,
    /// Only for telling, so without an exchange: sets that woke, sets with nobody asleep, waits that found it set, waits
    /// that slept, the host's sets and the host's waits.
    counts: [AtomicU32; 6],
}

const _: () = assert!(size_of::<Slot>() == 64);
const SLOT: Slot = Slot {
    word: AtomicU32::new(HOST),
    inside: AtomicU32::new(0),
    sets: AtomicU32::new(0),
    waits: AtomicU32::new(0),
    after: AtomicU32::new(0),
    turn: AtomicU32::new(0),
    given_up: AtomicU32::new(0),
    lay: AtomicU32::new(0),
    taken: AtomicU32::new(0),
    listed: AtomicU32::new(0),
    counts: [const { AtomicU32::new(0) }; 6],
};

/// Handles are small multiples of four; those beyond stay the host's.
static SLOTS: [Slot; 1 << 14] = [SLOT; 1 << 14];
/// The slots the thread looks at (index plus one; 0: free).
static LIST: [AtomicU32; 1024] = [const { AtomicU32::new(0) }; 1024];
/// How many are on it. The thread sleeps while it is 0.
static LISTED: AtomicU32 = AtomicU32::new(0);
/// For measuring: nothing is taken over.
static RESTS: AtomicBool = AtomicBool::new(false);
/// For measuring too: how many of the sets that woke a thread came within 5, 10 and 20 us of the same thread's last one.
static IN_A_ROW: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static MEASURES: AtomicBool = AtomicBool::new(false);

/// Monotonic nanoseconds since this process first asked (the measuring clock of `WINMAC_OWN_EVENTS_WECHSEL`).
fn now_ns() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// Whether the switches work `ns` after the start: off, on, on, off, ... `every` seconds each, the other way round if negative.
fn turn(ns: u64, every: i64) -> bool {
    (((ns / 1_000_000_000 / every.unsigned_abs() + 1) >> 1) & 1 == 1) != (every < 0)
}

/// What happened, for the lines: taken over, given up, for good, given back by a call, a set from elsewhere, handed to the
/// host after lying there, sleepers found late.
static TOLD: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
const TAKEN: usize = 0;
const GIVEN_UP: usize = 1;
const FOR_GOOD: usize = 2;
const CALLED_BACK: usize = 3;
const FROM_ELSEWHERE: usize = 4;
const LAIN: usize = 5;
const LATE: usize = 6;

/// Whether the title's events are kept here.
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_OWN_EVENTS");
        if on {
            start(every());
        }
        on
    })
}

/// `WINMAC_OWN_EVENTS_WECHSEL`.
fn every() -> i64 {
    std::env::var("WINMAC_OWN_EVENTS_WECHSEL").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0)
}

fn start(every: i64) {
    println!(
        "winmac own events: pid {} on, an event is taken over after {FIRST} sets of the title's own, looked after every {TICK_MS} ms",
        std::process::id()
    );
    if every != 0 {
        RESTS.store(every > 0, SeqCst);
        MEASURES.store(true, SeqCst);
    }
    let looks = std::thread::Builder::new().name("winmac own events".into()).spawn(move || look_after(every));
    if looks.is_err() {
        // Nothing is taken over that nobody looks after.
        RESTS.store(true, SeqCst);
        println!("winmac own events: no thread to look after them, all stay the host's");
    }
}

fn slot(object: Handle) -> Option<&'static Slot> {
    let at = object as usize;
    if at & 3 == 0 && at != 0 { SLOTS.get(at / 4) } else { None }
}

fn count(counter: &AtomicU32) {
    counter.store(counter.load(Relaxed).wrapping_add(1), Relaxed);
}

#[cold]
fn in_a_row() {
    thread_local! {
        static LAST: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }
    let now = now_ns();
    let gap = now.saturating_sub(LAST.replace(now));
    for (near, us) in IN_A_ROW.iter().zip([5, 10, 20]) {
        if gap < us * 1000 {
            near.fetch_add(1, Relaxed);
        }
    }
}

fn told(what: usize) {
    TOLD[what].fetch_add(1, Relaxed);
}

/// The host's event, as it is: whether it resets itself, and whether it is set. `None`: no event (any more).
fn state(event: Handle) -> Option<(bool, bool)> {
    let mut info = [0i32; 2];
    // SAFETY: EVENT_BASIC_INFORMATION is two 32-bit numbers: the type (1: resets itself) and the state.
    let status = unsafe { NtQueryEvent(event, 0, &mut info, 8, std::ptr::null_mut()) };
    (status >= 0).then_some((info[0] == 1, info[1] != 0))
}

/// Whether nobody else has a handle to it.
fn alone(event: Handle) -> bool {
    let mut info = [0u32; 14];
    // SAFETY: OBJECT_BASIC_INFORMATION is 56 bytes; the third number counts the handles.
    let status = unsafe { NtQueryObject(event, 0, &mut info, 56, std::ptr::null_mut()) };
    status >= 0 && info[2] == 1
}

/// `SetEvent` on an event of the title's.
pub fn set(event: Handle) -> i32 {
    let Some(slot) = slot(event) else {
        // SAFETY: the title's call, passed on.
        return unsafe { host::SetEvent(event) };
    };
    let mut held = Held::default();
    loop {
        let word = slot.word.load(SeqCst);
        if word & OWN != 0 {
            #[cfg(test)]
            if tests::broken(tests::SETS_BLINDLY) {
                // The counter-test: looks for sleepers first and sets then, whoever has come meanwhile.
                tests::stretch();
                let now = slot.word.load(SeqCst);
                if now & OWN == 0 || slot.word.compare_exchange(now, now | SIG, SeqCst, SeqCst).is_err() {
                    continue;
                }
                if word & SLEEPERS != 0 {
                    // SAFETY: only compares the address.
                    unsafe { WakeByAddressSingle((&raw const slot.word).cast()) };
                }
                return 1;
            }
            // An exchange also when it is set already: whoever takes that set must see what the caller wrote before.
            tests::stretch();
            if slot.word.compare_exchange(word, word | SIG, SeqCst, SeqCst).is_ok() {
                if word & SIG == 0 && word & SLEEPERS != 0 {
                    tests::stretch();
                    // SAFETY: only compares the address.
                    unsafe { WakeByAddressSingle((&raw const slot.word).cast()) };
                    count(&slot.counts[0]);
                    if MEASURES.load(Relaxed) {
                        in_a_row();
                    }
                } else {
                    count(&slot.counts[1]);
                }
                return 1;
            }
            continue;
        }
        if word == LOCK && held.on(slot) {
            continue;
        }
        if slot.after.load(Relaxed) != NEVER {
            slot.inside.fetch_add(1, SeqCst);
            tests::stretch();
            if slot.word.load(SeqCst) != HOST && !held.enough() {
                slot.inside.fetch_sub(1, SeqCst);
                continue;
            }
            let mut before = 0;
            // SAFETY: the title's call; `before` is written.
            let done = unsafe { NtSetEvent(event, &mut before) } >= 0;
            tests::stretch();
            if done && before == 0 {
                slot.sets.fetch_add(1, SeqCst);
            }
            slot.inside.fetch_sub(1, SeqCst);
            count(&slot.counts[4]);
            if done {
                return 1;
            }
        }
        // SAFETY: the title's call, passed on (and the host's error with it).
        return unsafe { host::SetEvent(event) };
    }
}

/// `ResetEvent` on an event of the title's.
pub fn reset(event: Handle) -> i32 {
    let Some(slot) = slot(event) else {
        // SAFETY: the title's call, passed on.
        return unsafe { host::ResetEvent(event) };
    };
    let mut held = Held::default();
    loop {
        let word = slot.word.load(SeqCst);
        if word & OWN != 0 {
            if slot.word.compare_exchange(word, word & !SIG, SeqCst, SeqCst).is_ok() {
                return 1;
            }
            continue;
        }
        if word == LOCK && held.on(slot) {
            continue;
        }
        if slot.after.load(Relaxed) != NEVER {
            slot.inside.fetch_add(1, SeqCst);
            if slot.word.load(SeqCst) != HOST && !held.enough() {
                slot.inside.fetch_sub(1, SeqCst);
                continue;
            }
            let mut before = 0;
            // SAFETY: the title's call; `before` is written.
            let done = unsafe { NtResetEvent(event, &mut before) } >= 0;
            if done && before != 0 {
                // One set that no wait takes.
                slot.waits.fetch_add(1, SeqCst);
            }
            slot.inside.fetch_sub(1, SeqCst);
            if done {
                return 1;
            }
        }
        // SAFETY: the title's call, passed on (and the host's error with it).
        return unsafe { host::ResetEvent(event) };
    }
}

/// `WaitForSingleObject` on anything of the title's.
pub fn wait(object: Handle, ms: u32) -> u32 {
    let Some(slot) = slot(object) else {
        // SAFETY: the title's call, passed on.
        return unsafe { host::WaitForSingleObject(object, ms) };
    };
    let mut time = Time { ms, began: None };
    let mut held = Held::default();
    loop {
        let word = slot.word.load(SeqCst);
        if word & OWN != 0 {
            match slot.sleep(word, &mut time) {
                Slept::Taken => return WAIT_OBJECT_0,
                Slept::RanOut => return WAIT_TIMEOUT,
                // It went back to the host meanwhile, or is on its way.
                Slept::Moved => continue,
            }
        }
        if word == LOCK && held.on(slot) {
            continue;
        }
        if slot.after.load(Relaxed) == NEVER {
            // SAFETY: the title's call, passed on.
            return unsafe { host::WaitForSingleObject(object, time.left()) };
        }
        slot.inside.fetch_add(1, SeqCst);
        tests::stretch();
        if slot.word.load(SeqCst) != HOST && !held.enough() {
            slot.inside.fetch_sub(1, SeqCst);
            continue;
        }
        // SAFETY: the title's call, passed on.
        let answer = unsafe { host::WaitForSingleObject(object, time.left()) };
        tests::stretch();
        if answer == WAIT_OBJECT_0 {
            slot.waits.fetch_add(1, SeqCst);
            count(&slot.counts[5]);
            let after = slot.after.load(Relaxed);
            if slot.sets.load(SeqCst) >= (if after == 0 { tests::first() } else { after }) && !RESTS.load(Relaxed) {
                slot.take_over(object);
            }
        }
        slot.inside.fetch_sub(1, SeqCst);
        return answer;
    }
}

/// The title does something with `object` that needs the host's own object: it is the host's from here on, for good.
pub fn let_go(object: Handle) {
    if let Some(slot) = slot(object)
        && (slot.after.load(SeqCst) != NEVER || slot.word.load(SeqCst) != HOST)
        && slot.give_back(object, Next::Never, None)
    {
        told(CALLED_BACK);
    }
}

/// The title closes `object`: its next owner starts anew. To be called before the host closes it.
pub fn closing(object: Handle) {
    if let Some(slot) = slot(object)
        && [&slot.word, &slot.sets, &slot.waits, &slot.after].iter().any(|n| n.load(SeqCst) != 0)
    {
        slot.give_back(object, Next::Anew, None);
    }
}

/// The title has a new event: whatever is still known of the handle is of an object closed where nobody here saw it.
pub fn made(event: Handle) {
    if let Some(slot) = slot(event)
        && [&slot.word, &slot.sets, &slot.waits, &slot.after].iter().any(|n| n.load(SeqCst) != 0)
    {
        slot.give_back(event, Next::Another, None);
    }
}

enum Slept {
    Taken,
    RanOut,
    Moved,
}

/// What a return to the host means for the next take-over.
#[derive(Clone, Copy, PartialEq)]
enum Next {
    /// After [`FIRST`] sets, if the numbers fit then.
    Again,
    /// The handle is about to be closed.
    Anew,
    /// The handle is another event's already.
    Another,
    Never,
}

/// The time a wait has.
struct Time {
    ms: u32,
    /// When it first went to sleep here, in nanoseconds of [`now_ns`] (the host's clock is a call into
    /// its Unix side). A wait that never sleeps has no use for it.
    began: Option<u64>,
}

impl Time {
    /// Milliseconds left, rounded up.
    fn left(&self) -> u32 {
        match self.began {
            Some(began) if self.ms != u32::MAX => {
                let gone = now_ns().saturating_sub(began);
                (u64::from(self.ms) * 1_000_000).saturating_sub(gone).div_ceil(1_000_000) as u32
            }
            _ => self.ms,
        }
    }
}

/// How long a call has been held up by [`LOCK`].
#[derive(Default)]
struct Held {
    turns: u32,
    since: Option<Instant>,
}

impl Held {
    /// Waits a moment for the end of it. `false`: whoever had it is gone (the process is ending); the host answers.
    fn on(&mut self, slot: &Slot) -> bool {
        self.turns += 1;
        if self.turns <= 64 {
            spin_loop();
            return true;
        }
        if self.enough() {
            return false;
        }
        // SAFETY: a static's address and a value as long as it is; the title's last error stays.
        unsafe {
            let error = GetLastError();
            WaitOnAddress((&raw const slot.word).cast(), (&raw const LOCKED).cast(), 4, 1);
            SetLastError(error);
        }
        true
    }

    fn enough(&mut self) -> bool {
        self.turns > 64 && self.since.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(1)
    }
}

/// [`LOCK`] with an address, to wait while the word is it.
static LOCKED: u32 = LOCK;

impl Slot {
    /// A wait on an event that is ours.
    fn sleep(&self, mut word: u32, time: &mut Time) -> Slept {
        loop {
            if word & OWN == 0 {
                return Slept::Moved;
            }
            tests::stretch();
            if word & SIG != 0 {
                match self.word.compare_exchange(word, word & !SIG, SeqCst, SeqCst) {
                    Ok(_) => {
                        count(&self.counts[2]);
                        return Slept::Taken;
                    }
                    Err(now) => word = now,
                }
            } else if time.ms == 0 {
                // A look: what the caller wrote before is seen by whoever sets it after.
                fence(SeqCst);
                match self.word.load(SeqCst) {
                    now if now == word => return Slept::RanOut,
                    now => word = now,
                }
            } else {
                // Counted in the same word the set changes: either that set sees this sleeper, or this fails.
                match self.word.compare_exchange(word, word + 1, SeqCst, SeqCst) {
                    Ok(_) => break,
                    Err(now) => word = now,
                }
            }
        }
        let mine = word & (OWN | TURN);
        let mut seen = word + 1;
        let finite = time.ms != u32::MAX;
        // SAFETY: a plain call.
        let error = if finite { unsafe { GetLastError() } } else { 0 };
        if finite && time.began.is_none() {
            time.began = Some(now_ns());
        }
        loop {
            let left = time.left();
            tests::stretch();
            // A wait without an end does not run out, whatever the host says.
            // SAFETY: a static's address, a value as long as it is.
            let out = left == 0 || unsafe { WaitOnAddress((&raw const self.word).cast(), (&raw const seen).cast(), 4, left) } == 0 && finite;
            if out {
                // SAFETY: a plain call: the host's wait leaves the error alone.
                unsafe { SetLastError(error) };
            }
            tests::stretch();
            let mut now = self.word.load(SeqCst);
            loop {
                if now & (OWN | TURN) != mine {
                    // Whoever took it away has forgotten this sleeper with all others.
                    return Slept::Moved;
                }
                let (next, end) = if now & SIG != 0 {
                    ((now & !SIG) - 1, Slept::Taken)
                } else if out {
                    (now - 1, Slept::RanOut)
                } else {
                    break;
                };
                match self.word.compare_exchange(now, next, SeqCst, SeqCst) {
                    Ok(_) => {
                        if matches!(end, Slept::Taken) {
                            count(&self.counts[3]);
                        }
                        return end;
                    }
                    Err(other) => now = other,
                }
            }
            seen = now;
        }
    }

    /// Ends [`LOCK`].
    fn open(&self, word: u32) {
        tests::stretch();
        self.word.store(word, SeqCst);
        // SAFETY: only compares the address.
        unsafe { WakeByAddressAll((&raw const self.word).cast()) };
    }

    /// Takes the event over, if it may be. Called by a thread that the host has just woken with it and that still counts as
    /// one inside the host's calls. Whoever saw [`HOST`] before the exchange is counted there too, so once this thread is the
    /// only one nobody else is in the host with this event, and whoever comes now waits for [`LOCK`] to end.
    #[cold]
    fn take_over(&'static self, event: Handle) {
        tests::stretch();
        if self.word.compare_exchange(HOST, LOCK, SeqCst, SeqCst).is_err() {
            return;
        }
        // Let go of for good ([`let_go`]) since this thread looked at `after`: whoever did so is in the host by now.
        if self.after.load(SeqCst) == NEVER && !tests::broken(tests::NEVER_MIND_NEVER) {
            self.open(HOST);
            return;
        }
        let began = Instant::now();
        while self.inside.load(SeqCst) != 1 && !tests::broken(tests::NEVER_MIND_OTHERS) {
            for _ in 0..16 {
                spin_loop();
            }
            if began.elapsed() > PATIENCE {
                // The setter has not come back yet, or a second thread waits for the same event.
                let times = self.given_up.fetch_add(1, Relaxed).min(9);
                self.after.store(self.sets.load(SeqCst).saturating_add(8 << times).min(NEVER - 1), SeqCst);
                self.open(HOST);
                told(GIVEN_UP);
                return;
            }
        }
        // Every set that changed the event was taken by one wait here, but for one that may be there now. Else someone else
        // has a hand in it.
        let open = self.sets.load(SeqCst).wrapping_sub(self.waits.load(SeqCst));
        let fits = match state(event) {
            Some((true, set)) => u32::from(set) == open && alone(event),
            _ => false,
        };
        // SAFETY: the event of the wait that has just ended; a wait that never sleeps.
        let take = || open == 0 || unsafe { host::WaitForSingleObject(event, 0) } == WAIT_OBJECT_0;
        let (loose, early) = (tests::broken(tests::NEVER_MIND_OTHERS), tests::broken(tests::TAKES_FIRST));
        let took = early && fits && take();
        // A place on the list first: without one the event stays the host's, and so must a set that is there.
        let listed = (if early { took } else { fits || loose }) && self.list(event);
        let fits = fits && listed && (took || take());
        if !listed || !fits && !loose {
            self.after.store(NEVER, SeqCst);
            self.open(HOST);
            told(FOR_GOOD);
            return;
        }
        let turn = self.turn.load(SeqCst).wrapping_add(ONE_TURN) & TURN;
        self.turn.store(turn, SeqCst);
        self.lay.store(0, SeqCst);
        self.open(OWN | turn | if open == 0 { 0 } else { SIG });
        told(TAKEN);
    }

    /// Puts it on the list of those looked at. `false`: no room.
    fn list(&self, event: Handle) -> bool {
        if self.listed.swap(1, SeqCst) != 0 {
            return true;
        }
        for place in &LIST {
            if place.load(Relaxed) == 0 && place.compare_exchange(0, event as usize as u32 / 4 + 1, SeqCst, SeqCst).is_ok() {
                if LISTED.fetch_add(1, SeqCst) == 0 {
                    // SAFETY: only compares the address.
                    unsafe { WakeByAddressAll((&raw const LISTED).cast()) };
                }
                return true;
            }
        }
        self.listed.store(0, SeqCst);
        false
    }

    /// Gives it back to the host, with a set that nobody has taken yet. Its sleepers go on waiting there. Says whether it
    /// was ours. With the word of a look only if it is still the take-over that look was at: what the look saw may have been
    /// the next event with the handle, before that one was taken over.
    #[cold]
    fn give_back(&self, event: Handle, next: Next, seen: Option<u32>) -> bool {
        let mut held = Held::default();
        loop {
            let word = self.word.load(SeqCst);
            if word == LOCK {
                if held.on(self) {
                    continue;
                }
                return false;
            }
            if seen.is_some_and(|seen| (word ^ seen) & (OWN | TURN) != 0) {
                return false;
            }
            if self.word.compare_exchange(word, LOCK, SeqCst, SeqCst).is_err() {
                continue;
            }
            tests::stretch();
            let ours = word & OWN != 0;
            if ours {
                let set = word & SIG != 0 && next != Next::Another;
                if set {
                    // SAFETY: the title's event, still open.
                    unsafe { NtSetEvent(event, std::ptr::null_mut()) };
                }
                self.sets.store(u32::from(set), SeqCst);
                self.waits.store(0, SeqCst);
            }
            match next {
                Next::Never => self.after.store(NEVER, SeqCst),
                // Whatever the host's set was: the object is gone.
                Next::Anew | Next::Another => [&self.sets, &self.waits, &self.after, &self.given_up].iter().for_each(|n| n.store(0, SeqCst)),
                Next::Again if ours => self.after.store(0, SeqCst),
                Next::Again => {}
            }
            self.open(HOST);
            return ours;
        }
    }

    /// One look at an event on the list. `false`: it is the host's and leaves the list.
    fn look(&self, event: Handle) -> bool {
        let word = self.word.load(SeqCst);
        if word == LOCK {
            return true;
        }
        if word & OWN == 0 {
            self.listed.store(0, SeqCst);
            // Taken over just now, by a thread that still found it listed?
            return self.word.load(SeqCst) != HOST && self.listed.swap(1, SeqCst) == 0;
        }
        if RESTS.load(SeqCst) {
            self.give_back(event, Next::Again, Some(word));
            return true;
        }
        if tests::broken(tests::NOBODY_LOOKS) {
            return true;
        }
        match state(event) {
            Some((true, false)) => {
                // With many sets a second there is one at every look. Only the same one lies: nobody here took any since the last.
                let taken = self.counts[2].load(Relaxed).wrapping_add(self.counts[3].load(Relaxed));
                let same = self.taken.swap(taken, Relaxed) == taken || tests::broken(tests::NEVER_MIND_WHICH);
                let lay = match word & SIG != 0 {
                    true if same => self.lay.load(Relaxed) + 1,
                    lies => u32::from(lies),
                };
                self.lay.store(lay, Relaxed);
                if lay >= LAY && self.give_back(event, Next::Again, Some(word)) {
                    told(if word & SLEEPERS == 0 { LAIN } else { LATE });
                }
            }
            // Nobody here has set the host's event since the take-over.
            Some(_) => {
                if self.give_back(event, Next::Never, Some(word)) {
                    told(FROM_ELSEWHERE);
                }
            }
            None if tests::broken(tests::NEVER_MIND_WHOSE) => {
                self.give_back(event, Next::Never, None);
            }
            // Closed by someone else. The handle may be a new event's by now: a set that lies here is none of its. And if the
            // word has changed since, whoever changed it knows more ([`made`]).
            None => {
                tests::stretch();
                if self.word.compare_exchange(word, LOCK, SeqCst, SeqCst).is_ok() {
                    [&self.sets, &self.waits, &self.after, &self.given_up].iter().for_each(|n| n.store(0, SeqCst));
                    self.open(HOST);
                }
            }
        }
        true
    }
}

/// The thread that looks after the events that are ours.
fn look_after(every: i64) {
    let began = now_ns();
    let mut last = None;
    let mut looks = 0u32;
    loop {
        if every != 0 {
            let now = now_ns();
            let on = turn(now.saturating_sub(began), every);
            if last != Some(on) {
                last = Some(on);
                RESTS.store(!on, SeqCst);
                println!("winmac own events: pid {} wechsel an={} uptime {now} ns", std::process::id(), u32::from(on));
            }
        }
        look_once();
        looks += 1;
        if looks % TELL_EVERY == 0 {
            tell();
        }
        let listed = LISTED.load(SeqCst);
        // SAFETY: a static's address, a value as long as it is. While anything is listed this is only a clock.
        unsafe {
            WaitOnAddress((&raw const LISTED).cast(), (&raw const listed).cast(), 4, if listed == 0 && every == 0 { u32::MAX } else { TICK_MS });
        }
    }
}

fn look_once() {
    let mut left = LISTED.load(SeqCst);
    for place in &LIST {
        if left == 0 {
            break;
        }
        let at = place.load(SeqCst);
        if at == 0 {
            continue;
        }
        left -= 1;
        let index = at as usize - 1;
        if !SLOTS[index].look((index * 4) as Handle) {
            place.store(0, SeqCst);
            LISTED.fetch_sub(1, SeqCst);
        }
    }
}

/// The counts since the start, and how many events are ours now.
fn tell() {
    // Not `println!`: on a full disk that would end this thread, and nobody would look after the events any more.
    let _ = std::io::Write::write_fmt(&mut std::io::stdout(), format_args!("{}\n", line()));
    if MEASURES.load(Relaxed) {
        let [five, ten, twenty] = IN_A_ROW.each_ref().map(|n| n.load(Relaxed));
        println!("winmac own events: of the sets that woke a thread {five} came within 5 us of the same thread's last, {ten} within 10, {twenty} within 20");
    }
}

/// The counts as one line.
pub fn line() -> String {
    let mut sum = [0u64; 6];
    let mut ours = 0;
    for slot in &SLOTS {
        for (s, c) in sum.iter_mut().zip(&slot.counts) {
            *s += u64::from(c.load(Relaxed));
        }
        ours += u32::from(slot.word.load(Relaxed) & OWN != 0);
    }
    let [woke, alone, found, slept, sets, waits] = sum;
    let [taken, given_up, for_good, called_back, elsewhere, lain, late] = TOLD.each_ref().map(|t| t.load(Relaxed));
    format!(
        "winmac own events: pid {} has {ours} events; sets here {} ({woke} woke a thread, {alone} had none to wake), by the host {sets}; \
         waits here {} ({found} found it set, {slept} slept), by the host {waits}; taken over {taken}, given up {given_up}, \
         for good the host's {for_good}, back by a call {called_back}, set from elsewhere {elsewhere}, lain {lain}, late {late}",
        std::process::id(),
        woke + alone,
        found + slept,
    )
}

/// Outside the tests nothing is stretched or broken.
#[cfg(not(test))]
mod tests {
    pub(super) const NEVER_MIND_OTHERS: u32 = 2;
    pub(super) const NOBODY_LOOKS: u32 = 4;
    pub(super) const NEVER_MIND_NEVER: u32 = 8;
    pub(super) const NEVER_MIND_WHICH: u32 = 16;
    pub(super) const NEVER_MIND_WHOSE: u32 = 32;
    pub(super) const TAKES_FIRST: u32 = 64;
    #[inline(always)]
    pub(super) const fn first() -> u32 {
        super::FIRST
    }
    #[inline(always)]
    pub(super) const fn stretch() {}
    #[inline(always)]
    pub(super) const fn broken(_: u32) -> bool {
        false
    }
}

#[cfg(test)]
#[path = "title_events_tests.rs"]
mod tests;
