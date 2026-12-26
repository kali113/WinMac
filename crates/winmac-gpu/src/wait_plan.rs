//! mac: which waits between compute jobs a recorded command stream needs
//! (`WINMAC_METAL_NAMED_WAITS`, `WINMAC_WAIT_CENSUS`; `crate::metal::waits`
//! gives it the jobs' memory).
//!
//! A barrier on Metal is about stages: the next dispatch waits for every
//! one before it, whatever memory either is about. Here a barrier between
//! dispatches is held, and a dispatch goes ahead of it when nothing since
//! the last point of order can touch what it touches in a way that matters:
//! no write of anything it reads, no read or write of anything it writes.
//! The barrier then stands behind that dispatch, and becomes one with the
//! next barrier there is. So a barrier is never dropped: it moves, and two
//! with nothing left between them are one. A dispatch whose memory is not
//! known, any other command and the end of the stream leave it before them.
//!
//! What makes that right: let `a` and `b` be two dispatches with a barrier
//! between them in the stream as it was. If they conflict, `b` is not let
//! ahead of the first barrier behind `a` (every dispatch since the last
//! point of order is looked at, not only the last one), so a barrier stands
//! between them still. If they do not, no order between them can be seen.
//! `every_conflict_keeps_its_order` holds that against random streams.
//!
//! Only barriers from dispatches to dispatches are held: the library's
//! encoders order copies, builds and render passes against dispatches by
//! themselves (`M4_PREP_DISPATCH`, `M4_OPEN_CE4`; the fences of the Metal 3
//! path). Any other barrier stays behind the one held, where it was, so an
//! order that goes through two of them stays one
//! (`an_order_through_other_stages_stays`).
//!
//! Plain std, so its tests run everywhere.

#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::BTreeMap;

/// Command kinds of the stream (`crate::metal::stream::Kind`; a test there
/// holds the two together).
pub(crate) const DISPATCH: u64 = 1;
pub(crate) const BARRIER: u64 = 2;
pub(crate) const PASS: u64 = 5;
pub(crate) const END_PASS: u64 = 6;
pub(crate) const INDIRECT: u64 = 21;
/// Buffer and texture copies and fills: ordered against dispatches by the
/// library.
pub(crate) const COPIES: [u64; 5] = [3, 4, 17, 18, 20];
/// What a barrier without a scope is about: every stage, and visibility.
const EVERY: u64 = 0x1FF;
/// From dispatches to dispatches, in a scoped barrier's flags.
const BETWEEN: u64 = 1 | 16;
/// A scoped barrier that also makes what was written seen.
const SEEN: u64 = 1 << 8;

/// Passes among the stages before, and how far those after are from them.
const PASSES: u64 = 8;
const AFTER: u32 = 4;
/// Where the flags end that say what a barrier orders. Those past them say
/// more of it, so barriers become one only where they are the same.
const MORE: u32 = 9;

/// The flags of one barrier that orders all `a` and `b` do. `None`: they
/// stay two, because more is said of one of them, or because one would be
/// from passes to passes, which keeps passes from overlapping, and neither is.
fn joined(a: u64, b: u64) -> Option<u64> {
    let pass_to_pass = |f: u64| f & PASSES != 0 && f >> AFTER & PASSES != 0;
    let both = a | b;
    (a >> MORE == b >> MORE && (!pass_to_pass(both) || pass_to_pass(a) || pass_to_pass(b))).then_some(both)
}

/// Memory as disjoint ranges.
#[derive(Default, Debug)]
pub(crate) struct Ranges(BTreeMap<u64, u64>);

impl Ranges {
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    pub(crate) fn add(&mut self, (mut from, mut to): (u64, u64)) {
        if from >= to {
            return;
        }
        // Whatever it touches becomes one range with it.
        while let Some((&f, &t)) = self.0.range(..=to).next_back().filter(|(_, t)| **t >= from) {
            self.0.remove(&f);
            (from, to) = (from.min(f), to.max(t));
        }
        self.0.insert(from, to);
    }

    pub(crate) fn meets(&self, (from, to): (u64, u64)) -> bool {
        from < to && self.0.range(..to).next_back().is_some_and(|(_, t)| *t > from)
    }
}

/// The memory of one job.
#[derive(Default, Debug, Clone)]
pub(crate) struct Memory {
    pub(crate) reads: Vec<(u64, u64)>,
    pub(crate) writes: Vec<(u64, u64)>,
    /// It may read, or write, memory that is not named.
    pub(crate) reads_any: bool,
    pub(crate) writes_any: bool,
    /// Its program, for the count, and why something of it is not named.
    pub(crate) program: u64,
    pub(crate) why: Unnamed,
}

impl Memory {
    pub(crate) fn clear(&mut self) {
        self.reads.clear();
        self.writes.clear();
        (self.reads_any, self.writes_any, self.program, self.why) = (false, false, 0, Unnamed::default());
    }
}

/// Why a job's memory is not all named, as bits: those of
/// `winmac_shader::reach::why`, then the host's own.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unnamed(pub(crate) u16);

impl Unnamed {
    /// No reach came with the program: a replacement, or an operation the
    /// analysis does not know.
    pub(crate) const PROGRAM: u16 = 1 << 8;
    /// A descriptor whose resource is not known, or outside the bound heap.
    pub(crate) const DESCRIPTOR: u16 = 1 << 9;
    /// A root view in no buffer of the title's.
    pub(crate) const ROOT: u16 = 1 << 10;
    /// More pieces of memory than are followed.
    pub(crate) const MANY: u16 = 1 << 11;
    /// Work of the layer's own.
    pub(crate) const HOST: u16 = 1 << 12;
    const NAMES: [(u16, &str); 11] = [
        (1, "address or index from a constant buffer"),
        (2, "address or index from memory"),
        (4, "loop"),
        (8, "group memory or lanes"),
        (16, "arithmetic not followed"),
        (32, "address that may wrap"),
        (Self::PROGRAM, "program not followed"),
        (Self::DESCRIPTOR, "descriptor not known"),
        (Self::ROOT, "root view in no buffer"),
        (Self::MANY, "too many pieces"),
        (Self::HOST, "layer's own work"),
    ];

    pub(crate) fn text(self) -> String {
        let names: Vec<&str> = Self::NAMES.iter().filter(|(b, _)| self.0 & b != 0).map(|(_, n)| *n).collect();
        if names.is_empty() { "nothing".into() } else { names.join(", ") }
    }
}

/// What became of a barrier between dispatches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Fate {
    /// One with the next barrier: every dispatch between them went ahead.
    Gone,
    /// Kept: the next dispatch reads what one before it writes.
    WriteRead,
    /// Kept: it writes what one before it writes.
    WriteWrite,
    /// Kept: it writes what one before it reads.
    ReadWrite,
    /// Kept: the next dispatch's memory is not all named, and it might.
    NextUnnamed,
    /// Kept: that of one before it is not.
    EarlierUnnamed,
    /// Kept: the first of its batch, with the work before it not looked at.
    Start,
    /// Kept: a render pass, a copy or other work comes next, or the end.
    OtherWork,
}

pub(crate) const FATES: usize = 8;

/// What is counted ([`Order::plan`] adds to it).
#[derive(Default, Debug)]
pub(crate) struct Tally {
    pub(crate) fates: [u64; FATES],
    /// Dispatches: all, those the GPU counts, those with all memory named,
    /// and those let ahead of a barrier.
    pub(crate) jobs: [u64; 4],
    /// Barriers kept only for want of a name, by the program to blame and
    /// why.
    pub(crate) blamed: BTreeMap<u64, (u64, u16)>,
}

/// Most programs named in the count.
const NAMED: usize = 16;

impl Tally {
    pub(crate) const fn new() -> Tally {
        Tally { fates: [0; FATES], jobs: [0; 4], blamed: BTreeMap::new() }
    }

    pub(crate) fn add(&mut self, other: &Tally) {
        self.fates.iter_mut().zip(other.fates).for_each(|(a, b)| *a += b);
        self.jobs.iter_mut().zip(other.jobs).for_each(|(a, b)| *a += b);
        for (&program, &(n, why)) in &other.blamed {
            let b = self.blamed.entry(program).or_default();
            *b = (b.0 + n, b.1 | why);
        }
    }

    /// The count over `frames` frames as lines to paste, `ms` of a frame
    /// spent on it. `moved`: the waits not needed are gone, not only counted.
    pub(crate) fn lines(&self, frames: f64, moved: bool, ms: f64) -> Vec<String> {
        let all: u64 = self.fates.iter().sum();
        if all == 0 {
            return Vec::new();
        }
        let per = |n: u64| format!("{:.1}", n as f64 / frames.max(1.0));
        let of = |f: Fate| per(self.fates[f as usize]);
        let mut out = vec![
            format!(
                "wait census 1/3, per frame over {frames:.0} frames: {} waits between compute jobs, {} of them needless ({}). Needed: {} read after write, {} write after write, {} write after read. Not known: {} for the job behind the wait, {} for one before it. Kept without looking: {} at a batch's start, {} before other work.",
                per(all),
                of(Fate::Gone),
                if moved { "taken out" } else { "still there" },
                of(Fate::WriteRead),
                of(Fate::WriteWrite),
                of(Fate::ReadWrite),
                of(Fate::NextUnnamed),
                of(Fate::EarlierUnnamed),
                of(Fate::Start),
                of(Fate::OtherWork),
            ),
            format!(
                "wait census 2/3: {} compute jobs a frame, {} started by the GPU, {} with all their memory known, {} ahead of a wait. The count took {ms:.2} ms a frame.",
                per(self.jobs[0]),
                per(self.jobs[1]),
                per(self.jobs[2]),
                per(self.jobs[3]),
            ),
        ];
        if !self.blamed.is_empty() {
            let mut by: Vec<_> = self.blamed.iter().collect();
            by.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(b.0)));
            let more = by.len().saturating_sub(NAMED);
            let list: Vec<String> = by
                .iter()
                .take(NAMED)
                .map(|(p, (n, why))| match p {
                    0 => format!("the layer {} ({})", per(*n), Unnamed(*why).text()),
                    p => format!("{p:016x} {} ({})", per(*n), Unnamed(*why).text()),
                })
                .collect();
            let more = if more == 0 { String::new() } else { format!("; {more} more programs") };
            out.push(format!("wait census 3/3, programs not known, by waits a frame: {}{more}", list.join("; ")));
        }
        out
    }

    fn note(&mut self, fate: Fate) {
        self.fates[fate as usize] += 1;
    }

    fn blame(&mut self, (program, why): (u64, Unnamed)) {
        let b = self.blamed.entry(program).or_default();
        b.0 += 1;
        b.1 |= why.0;
    }
}

/// The state of the walk over one batch's streams.
#[derive(Debug)]
pub(crate) struct Order {
    /// What the dispatches since the last point of order may read and write.
    reads: Ranges,
    writes: Ranges,
    /// The first of them that may read, or write, memory not named.
    reads_any: Option<(u64, Unnamed)>,
    writes_any: Option<(u64, Unnamed)>,
    /// Work before the batch, which nothing here saw.
    start: bool,
    /// The flags of the barriers held, in their order: the first is from
    /// dispatches to dispatches.
    held: Vec<u64>,
    in_pass: bool,
    pub(crate) tally: Tally,
}

impl Order {
    /// A batch's start: what ran before it is not known.
    pub(crate) fn new() -> Order {
        Order {
            reads: Ranges::default(),
            writes: Ranges::default(),
            reads_any: None,
            writes_any: None,
            start: true,
            held: Vec::new(),
            in_pass: false,
            tally: Tally::default(),
        }
    }

    /// Everything so far comes before everything from here on.
    fn point(&mut self) {
        self.reads.clear();
        self.writes.clear();
        (self.reads_any, self.writes_any, self.start) = (None, None, false);
    }

    /// Puts what is held here, for `fate`.
    pub(crate) fn settle(&mut self, fate: Fate, out: &mut Vec<u64>) {
        if self.held.is_empty() {
            return;
        }
        let mut seen = false;
        for flags in self.held.drain(..) {
            if flags == EVERY {
                out.push(BARRIER | 1 << 16);
            } else {
                out.extend([BARRIER | 2 << 16, flags]);
            }
            seen |= flags & BETWEEN == BETWEEN && flags & SEEN != 0;
        }
        self.tally.note(fate);
        if seen {
            self.point();
        } else {
            // An order, and no more: a write is over, but a read of it may
            // still miss it, and only a barrier that shows it helps.
            self.reads.clear();
            self.reads_any = None;
        }
    }

    /// Work that is not in the streams goes in here: nothing is known of it.
    pub(crate) fn other_work(&mut self, out: &mut Vec<u64>) {
        self.settle(Fate::OtherWork, out);
        self.unknown();
    }

    fn unknown(&mut self) {
        let host = (0, Unnamed(Unnamed::HOST));
        self.reads_any.get_or_insert(host);
        self.writes_any.get_or_insert(host);
    }

    /// Holds a barrier with `flags`, behind or as one with what is held
    /// already. False: it is not from dispatches to dispatches and nothing is
    /// held, so it goes where it is.
    pub(crate) fn hold(&mut self, flags: u64) -> bool {
        let between = flags & BETWEEN == BETWEEN;
        let Some(last) = self.held.last_mut() else {
            if between {
                self.held.push(flags);
            }
            return between;
        };
        // Nothing is between the two any more.
        match joined(*last, flags) {
            Some(both) => *last = both,
            None => self.held.push(flags),
        }
        if between {
            self.tally.note(Fate::Gone);
        }
        true
    }

    /// Why a dispatch of memory `m` has to come behind the barrier held:
    /// `None`, it does not.
    fn needs(&self, m: &Memory) -> Option<(Fate, Option<(u64, Unnamed)>)> {
        if self.start {
            return Some((Fate::Start, None));
        }
        let meets = |r: &[(u64, u64)], with: &Ranges| r.iter().any(|&r| with.meets(r));
        if meets(&m.reads, &self.writes) {
            return Some((Fate::WriteRead, None));
        }
        if meets(&m.writes, &self.writes) {
            return Some((Fate::WriteWrite, None));
        }
        if meets(&m.writes, &self.reads) {
            return Some((Fate::ReadWrite, None));
        }
        let me = Some((m.program, m.why));
        let (read, written) = (!self.reads.0.is_empty() || self.reads_any.is_some(), !self.writes.0.is_empty() || self.writes_any.is_some());
        // A name is missing: of what this one reads or writes...
        if m.reads_any && written || m.writes_any && (read || written) {
            return Some((Fate::NextUnnamed, me));
        }
        // ... or of what one before it does.
        let (reads, writes) = (!m.reads.is_empty() || m.reads_any, !m.writes.is_empty() || m.writes_any);
        if (reads || writes) && self.writes_any.is_some() {
            return Some((Fate::EarlierUnnamed, self.writes_any));
        }
        if writes && self.reads_any.is_some() {
            return Some((Fate::EarlierUnnamed, self.reads_any));
        }
        None
    }

    /// Walks `words`, a stream's commands, into `out` with every barrier
    /// between dispatches where it is needed. `job(i, m)` gives the memory of
    /// the dispatch whose first word is `words[i]`; false: nothing is known.
    /// The last barrier may be held past the end: [`Order::settle`].
    pub(crate) fn plan(&mut self, words: &[u64], mut job: impl FnMut(usize, &mut Memory) -> bool, out: &mut Vec<u64>) {
        let mut m = Memory::default();
        let mut at = 0;
        while let Some(&head) = words.get(at) {
            let (kind, len) = (head & 0xFFFF, (head >> 16 & 0xFFFF) as usize);
            let Some(command) = words.get(at..at + len.max(1)).filter(|_| len > 0) else {
                // Not a stream this reads: as it is.
                self.settle(Fate::OtherWork, out);
                out.extend_from_slice(&words[at..]);
                self.unknown();
                return;
            };
            let indirect = kind == INDIRECT && command.get(1) == Some(&2);
            match kind {
                _ if self.in_pass && kind != END_PASS => {}
                BARRIER => {
                    let flags = command.get(1).copied().unwrap_or(EVERY);
                    if self.hold(flags) {
                        at += len;
                        continue;
                    }
                }
                _ if kind == DISPATCH || indirect => {
                    m.clear();
                    if !job(at, &mut m) {
                        m.clear();
                        (m.reads_any, m.writes_any, m.why) = (true, true, Unnamed(Unnamed::HOST));
                    }
                    self.tally.jobs[0] += 1;
                    self.tally.jobs[1] += u64::from(indirect);
                    self.tally.jobs[2] += u64::from(!m.reads_any && !m.writes_any);
                    if !self.held.is_empty() {
                        match self.needs(&m) {
                            Some((fate, blamed)) => {
                                if let Some(b) = blamed {
                                    self.tally.blame(b);
                                }
                                self.settle(fate, out);
                            }
                            None => self.tally.jobs[3] += 1,
                        }
                    }
                    m.reads.iter().for_each(|&r| self.reads.add(r));
                    m.writes.iter().for_each(|&r| self.writes.add(r));
                    if m.reads_any {
                        self.reads_any.get_or_insert((m.program, m.why));
                    }
                    if m.writes_any {
                        self.writes_any.get_or_insert((m.program, m.why));
                    }
                }
                PASS | END_PASS => {
                    // The passes' encoders and the dispatches' come one
                    // after the other.
                    self.settle(Fate::OtherWork, out);
                    self.point();
                    self.in_pass = kind == PASS;
                }
                _ => {
                    self.settle(Fate::OtherWork, out);
                    if !COPIES.contains(&kind) {
                        self.unknown();
                    }
                }
            }
            out.extend_from_slice(command);
            at += len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BARRIER_ALL: [u64; 1] = [BARRIER | 1 << 16];

    fn rng(seed: &mut u64) -> u64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed >> 5
    }

    /// A dispatch of 12 words that carries its number.
    fn dispatch(words: &mut Vec<u64>, n: u64) {
        words.push(DISPATCH | 12 << 16);
        words.extend([n; 11]);
    }

    fn indirect(words: &mut Vec<u64>, n: u64) {
        words.push(INDIRECT | 17 << 16);
        words.push(2);
        words.extend([n; 15]);
    }

    fn memory(reads: &[(u64, u64)], writes: &[(u64, u64)]) -> Memory {
        Memory { reads: reads.to_vec(), writes: writes.to_vec(), ..Memory::default() }
    }

    fn run(words: &[u64], jobs: &[Option<Memory>]) -> (Vec<u64>, Tally) {
        let (mut o, mut out) = (Order::new(), Vec::new());
        let give = |at: usize, m: &mut Memory| match &jobs[words[at + 2] as usize] {
            Some(j) => {
                m.clone_from(j);
                true
            }
            None => false,
        };
        o.plan(words, give, &mut out);
        o.settle(Fate::OtherWork, &mut out);
        (out, o.tally)
    }

    /// Kinds and numbers of what a stream holds.
    fn shape(words: &[u64]) -> String {
        let (mut s, mut at) = (String::new(), 0);
        while at < words.len() {
            s += &match words[at] & 0xFFFF {
                BARRIER => "|".into(),
                DISPATCH | INDIRECT => words[at + 2].to_string(),
                PASS => "(".into(),
                END_PASS => ")".into(),
                _ => "c".to_string(),
            };
            at += (words[at] >> 16) as usize;
        }
        s
    }

    /// Dispatches by digit, barriers by `|`, passes by brackets, copies by
    /// `c`; a pass goes first, so that the batch's start is behind it.
    fn stream(s: &str) -> Vec<u64> {
        let mut w = vec![PASS | 1 << 16, END_PASS | 1 << 16];
        for c in s.chars() {
            match c {
                '|' => w.extend(BARRIER_ALL),
                '(' => w.push(PASS | 1 << 16),
                ')' => w.push(END_PASS | 1 << 16),
                'c' => w.extend([3 | 6 << 16, 0, 0, 0, 0, 0]),
                n => dispatch(&mut w, n.to_digit(10).unwrap().into()),
            }
        }
        w
    }

    const A: (u64, u64) = (0, 100);
    const B: (u64, u64) = (100, 200);
    const C: (u64, u64) = (200, 300);

    #[test]
    fn a_wait_stays_exactly_where_something_needs_it() {
        let jobs = [Some(memory(&[C], &[A])), Some(memory(&[C], &[B])), Some(memory(&[(50, 60)], &[C])), None];
        let plan = |s: &str| shape(&run(&stream(s), &jobs).0).strip_prefix("()").unwrap().to_string();
        assert_eq!(plan("0|1|2"), "01|2", "1 has nothing to do with 0; 2 reads what 0 wrote, two barriers back");
        assert_eq!(plan("0|0"), "0|0", "both write A");
        assert_eq!(plan("1|2"), "1|2", "2 writes what 1 read");
        assert_eq!(plan("01"), "01", "none asked for, none put in");
        assert_eq!(plan("0|1|(1)|1"), "01|(1)1|", "a pass keeps the one before it, and everything after it is behind it");
        assert_eq!(plan("0|c1"), "0|c1");
        assert_eq!(plan("0|3|1"), "0|3|1", "nothing is known of 3");
        assert_eq!(plan("0|1|"), "01|");
        assert_eq!(plan("0||1||2"), "01|2");
        // Before the first point of order nothing is known.
        assert_eq!(shape(&run(&stream("0|1|2")[2..], &jobs).0), "0|1|2");
    }

    #[test]
    fn the_count_names_what_keeps_each_wait() {
        let any = Memory { reads_any: true, program: 7, why: Unnamed(2), ..memory(&[], &[B]) };
        let jobs = [Some(memory(&[C], &[A])), Some(any), Some(memory(&[A], &[])), Some(memory(&[C], &[]))];
        let t = run(&stream("0|1|2|3|3"), &jobs).1;
        // 1 may read what 0 wrote; 2 reads A, which only 0 wrote, before the
        // barrier kept; nothing holds the 3s back.
        assert_eq!(t.fates[Fate::NextUnnamed as usize], 1);
        assert_eq!(t.fates[Fate::Gone as usize], 2);
        assert_eq!(t.fates[Fate::OtherWork as usize], 1);
        assert_eq!(t.blamed.get(&7), Some(&(1, 2)));
        assert_eq!(Unnamed(2).text(), "address or index from memory");
        assert_eq!(t.jobs, [5, 0, 4, 3]);
        let mut twice = Tally::new();
        twice.add(&t);
        twice.add(&t);
        let lines = twice.lines(2.0, false, 0.25);
        assert_eq!(
            lines[0],
            "wait census 1/3, per frame over 2 frames: 4.0 waits between compute jobs, 2.0 of them needless (still there). Needed: 0.0 read after write, 0.0 write after write, 0.0 write after read. Not known: 1.0 for the job behind the wait, 0.0 for one before it. Kept without looking: 0.0 at a batch's start, 1.0 before other work."
        );
        assert_eq!(lines[1], "wait census 2/3: 5.0 compute jobs a frame, 0.0 started by the GPU, 4.0 with all their memory known, 3.0 ahead of a wait. The count took 0.25 ms a frame.");
        assert_eq!(lines[2], "wait census 3/3, programs not known, by waits a frame: 0000000000000007 1.0 (address or index from memory)");
    }

    /// Scoped barriers: the ones between dispatches move with their flags,
    /// others stay; two that meet are about what both were.
    #[test]
    fn a_scoped_wait_keeps_its_scope() {
        let jobs = [Some(memory(&[], &[A])), Some(memory(&[], &[B])), Some(memory(&[A], &[]))];
        let mut w = vec![PASS | 1 << 16, END_PASS | 1 << 16];
        dispatch(&mut w, 0);
        w.extend([BARRIER | 2 << 16, 0x111]);
        dispatch(&mut w, 1);
        w.extend([BARRIER | 2 << 16, 0x81]);
        w.extend([BARRIER | 2 << 16, 0x33]);
        dispatch(&mut w, 2);
        let out = run(&w, &jobs).0;
        let mut want = vec![PASS | 1 << 16, END_PASS | 1 << 16];
        dispatch(&mut want, 0);
        dispatch(&mut want, 1);
        want.extend([BARRIER | 2 << 16, 0x1B3]);
        dispatch(&mut want, 2);
        assert_eq!(out, want);
        // From passes to passes only where one of them says so.
        assert_eq!(joined(0x119, 0x91), None);
        assert_eq!(joined(0x119, 0x88), Some(0x199));
        // More is said of one than of the other: they stay two.
        assert_eq!(joined(0x311, 0x111), None);
        assert_eq!(joined(0x311, 0x281), Some(0x391));
    }

    /// The stages that wait for a command once the barriers behind it are
    /// passed, through each other as well: a barrier waits for all that the
    /// stages before it wait for.
    #[derive(Clone, Copy, Default)]
    struct Chain(u64);

    impl Chain {
        fn pass(&mut self, stage: u64, flags: u64) {
            if (stage | self.0) & flags & 0xF != 0 {
                self.0 |= flags >> AFTER & 0xF;
            }
        }
    }

    /// Barriers about any stages among dispatches, copies, builds and
    /// passes: an order that goes from barrier to barrier through other
    /// stages is there still, but for the dispatches that share nothing.
    #[test]
    fn an_order_through_other_stages_stays() {
        let mut seed = 0x0F0F_1234_5678_9ABD;
        let (mut kept, mut through, mut fewer) = (0, 0, 0);
        for round in 0..20_000 {
            let n = 4 + rng(&mut seed) % 12;
            let one = |seed: &mut u64| (0..rng(seed) % 3).map(|_| rng(seed) % 12).map(|at| (at, at + 1)).collect::<Vec<_>>();
            let jobs: Vec<Option<Memory>> = (0..n).map(|_| Some(memory(&one(&mut seed), &one(&mut seed)))).collect();
            let mut w = vec![PASS | 1 << 16, END_PASS | 1 << 16];
            for i in 0..n {
                match rng(&mut seed) % 12 {
                    0 => w.extend([PASS | 1 << 16, END_PASS | 1 << 16]),
                    1..=3 => w.extend([3 | 6 << 16, 0, 0, 0, 0, 0]),
                    4 => w.extend([24 | 2 << 16, 0]),
                    _ => dispatch(&mut w, i),
                }
                for _ in 0..rng(&mut seed) % 3 {
                    // Mostly the kinds a title states; now and then with more said of it.
                    let (one, two) = (1 << (rng(&mut seed) % 4), 1 << (rng(&mut seed) % 4));
                    let more = if rng(&mut seed) % 8 == 0 { 1 << MORE } else { 0 };
                    let flags = one | two << AFTER | if rng(&mut seed) % 2 == 0 { BETWEEN } else { 0 } | (rng(&mut seed) & 1) << 8 | more;
                    w.extend([BARRIER | 2 << 16, flags]);
                }
            }
            let out = run(&w, &jobs).0;
            // Of each command behind another, whether it waits for it.
            let orders = |w: &[u64]| {
                let (mut seen, mut found, mut at) = (Vec::<(u64, u64, Chain)>::new(), Vec::new(), 0);
                while at < w.len() {
                    let (kind, len) = (w[at] & 0xFFFF, (w[at] >> 16) as usize);
                    if kind == BARRIER {
                        let flags = if len > 1 { w[at + 1] } else { EVERY };
                        seen.iter_mut().for_each(|(stage, _, c)| c.pass(*stage, flags));
                    } else if kind == PASS || kind == END_PASS {
                        seen.iter_mut().for_each(|(.., c)| c.0 = 0xF);
                    } else {
                        let (stage, job) = match kind {
                            DISPATCH => (1, w[at + 2]),
                            3 => (2, u64::MAX),
                            _ => (4, u64::MAX),
                        };
                        found.extend(seen.iter().map(|(from, a, c)| ((*from, *a), (stage, job), c.0 & stage != 0)));
                        seen.push((stage, job, Chain::default()));
                    }
                    at += len;
                }
                found
            };
            let (had, has) = (orders(&w), orders(&out));
            assert_eq!(had.len(), has.len(), "round {round}: only barriers move");
            for (i, (x, y)) in had.iter().zip(&has).enumerate() {
                assert_eq!((x.0, x.1), (y.0, y.1));
                let ((from, a), (to, b), waits) = *x;
                // The library has every dispatch wait for copies and builds.
                let meets = |x: &[(u64, u64)], y: &[(u64, u64)]| x.iter().any(|r| y.contains(r));
                let matters = match (from, to) {
                    (1, 1) => {
                        let (a, b) = (jobs[a as usize].as_ref().unwrap(), jobs[b as usize].as_ref().unwrap());
                        meets(&a.writes, &b.reads) || meets(&a.writes, &b.writes) || meets(&a.reads, &b.writes)
                    }
                    (_, to) => to != 1,
                };
                if matters && waits {
                    kept += 1;
                    through += u32::from(from != 1 || to != 1);
                    assert!(y.2, "round {round}, pair {i}: {x:?} lost its order: {w:x?} became {out:x?}");
                }
            }
            fewer += w.len() - out.len();
        }
        assert!(kept > 50_000 && through > 10_000 && fewer > 10_000, "{kept} {through} {fewer}");
    }

    /// Random streams of jobs over little memory, so that they meet often:
    /// whatever was ordered by a barrier and conflicts is ordered by one
    /// still, commands keep their order, and no barrier is made.
    #[test]
    fn every_conflict_keeps_its_order() {
        let mut seed = 0x1234_5678_9ABC_DEF1;
        let (mut before, mut after, mut kept) = (0, 0, 0);
        for round in 0..20_000 {
            let n = 4 + rng(&mut seed) % 12;
            let some = |seed: &mut u64| -> Vec<(u64, u64)> {
                (0..rng(seed) % 3)
                    .map(|_| {
                        let at = rng(seed) % 40;
                        (at, at + 1 + rng(seed) % 5)
                    })
                    .collect()
            };
            // What each job truly touches, and what is said of it: that, or
            // more, or that it is not known.
            let truth: Vec<Memory> = (0..n).map(|_| memory(&some(&mut seed), &some(&mut seed))).collect();
            let said: Vec<Option<Memory>> = truth
                .iter()
                .map(|t| match rng(&mut seed) % 8 {
                    0 => None,
                    1 => Some(Memory { reads_any: true, reads: Vec::new(), ..t.clone() }),
                    2 => Some(Memory { writes_any: true, writes: Vec::new(), ..t.clone() }),
                    _ => Some(t.clone()),
                })
                .collect();
            let mut w = Vec::new();
            for i in 0..n {
                match rng(&mut seed) % 10 {
                    0 => w.extend([PASS | 1 << 16, 13 | 1 << 16, BARRIER | 1 << 16, END_PASS | 1 << 16]),
                    1 => w.extend([3 | 6 << 16, 0, 0, 0, 0, 0]),
                    2 => w.extend([24 | 2 << 16, 0]),
                    _ => {}
                }
                if rng(&mut seed) % 3 == 0 { indirect(&mut w, i) } else { dispatch(&mut w, i) }
                match rng(&mut seed) % 5 {
                    0..=2 => w.extend(BARRIER_ALL),
                    3 => w.extend([BARRIER | 2 << 16, rng(&mut seed) & 0x1FF]),
                    _ => {}
                }
            }
            let (out, tally) = run(&w, &said);
            // The barriers' places, in jobs run before them, and the commands
            // without the barriers between dispatches.
            let read = |w: &[u64]| {
                // (Jobs before it, whether writes are seen behind it.)
                // Of the barriers between dispatches, how many, and at how many places.
                let (mut waits, mut rest, mut jobs, mut at, mut pass, mut number) = (Vec::new(), Vec::new(), 0u64, 0, false, (0, 0));
                let mut last = usize::MAX;
                while at < w.len() {
                    let (kind, len) = (w[at] & 0xFFFF, (w[at] >> 16) as usize);
                    let flags = if len > 1 { w[at + 1] } else { EVERY };
                    pass = kind == PASS || pass && kind != END_PASS;
                    if kind == BARRIER && !pass {
                        if flags & BETWEEN == BETWEEN {
                            waits.push((jobs, flags & SEEN != 0));
                            number = (number.0 + 1, number.1 + usize::from(last != rest.len()));
                            last = rest.len();
                        }
                    } else {
                        rest.extend_from_slice(&w[at..at + len]);
                    }
                    // A pass orders what is around it.
                    if kind == PASS {
                        waits.push((jobs, true));
                    }
                    jobs += u64::from(kind == DISPATCH || kind == INDIRECT);
                    at += len;
                }
                (waits, rest, number)
            };
            let ((had, rest, (asked, _)), (has, same, (words, left))) = (read(&w), read(&out));
            assert_eq!(rest, same, "round {round}: only barriers move");
            assert!(left <= words && words <= asked);
            assert_eq!(asked - left, tally.fates[Fate::Gone as usize] as usize);
            assert_eq!(asked as u64, tally.fates.iter().sum::<u64>());
            let between = |waits: &[(u64, bool)], a: u64, b: u64, seen: bool| waits.iter().any(|&(x, s)| a < x && x <= b && (s || !seen));
            let meet = |x: &[(u64, u64)], y: &[(u64, u64)]| x.iter().any(|r| y.iter().any(|s| r.0 < s.1 && s.0 < r.1));
            for b in 0..n {
                for a in 0..b {
                    let (x, y) = (&truth[a as usize], &truth[b as usize]);
                    // A read of what was written needs it seen, too; for a
                    // write over a read the order is enough.
                    for (conflict, seen) in [
                        (meet(&x.writes, &y.reads), true),
                        (meet(&x.writes, &y.writes), true),
                        (meet(&x.writes, &y.reads) || meet(&x.writes, &y.writes) || meet(&x.reads, &y.writes), false),
                    ] {
                        if conflict && between(&had, a, b, seen) {
                            kept += 1;
                            assert!(between(&has, a, b, seen), "round {round}: {a} and {b} lost their order: {} became {}", shape(&w), shape(&out));
                        }
                    }
                }
            }
            before += asked;
            after += left;
        }
        assert!(kept > 100_000 && after * 100 < before * 95, "{kept} orders kept, {before} barriers became {after}");
    }

    #[test]
    fn ranges_are_the_bytes_put_in() {
        let mut seed = 77;
        for _ in 0..2000 {
            let (mut r, mut bytes) = (Ranges::default(), [false; 64]);
            for _ in 0..rng(&mut seed) % 12 {
                let from = rng(&mut seed) % 60;
                let to = (from + rng(&mut seed) % 9).min(64);
                r.add((from, to));
                (from..to).for_each(|i| bytes[i as usize] = true);
            }
            for from in 0..64u64 {
                for to in from..64 {
                    assert_eq!(r.meets((from, to)), bytes[from as usize..to as usize].contains(&true), "{from}..{to} of {r:?}");
                }
            }
        }
    }
}
