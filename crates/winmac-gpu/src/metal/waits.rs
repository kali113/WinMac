//! mac: the memory of compute jobs, for which waits between them are
//! needed (`crate::wait_plan`). Two switches, both off unless set:
//!
//! - `WINMAC_WAIT_CENSUS=1` counts, with every frame report, the waits
//!   between compute jobs by what keeps each, and names the programs whose
//!   memory cannot be told. Nothing the GPU does changes.
//! - `WINMAC_METAL_NAMED_WAITS=1` leaves a job in front of a wait it does
//!   not need, which makes two waits one where nothing is left between.
//!
//! A job's memory is what its program's own arithmetic reaches
//! (`winmac_shader::reach`) with the user data it is recorded with, at most
//! that and never less. It is taken in two steps. As the job is recorded,
//! its root views, pointers and heap indices ([`Jobs::add`]). As its list
//! is submitted, what the heap's slots hold then, and where the title's
//! addresses are ([`Walk::memory`]): the title shows one page of a section
//! at two addresses and more, so two ranges are held against each other by
//! the pages behind them, not by their addresses.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use winmac_shader::reach::{Dispatch, Reach, Span, Touched, Where};

use crate::descriptor::metal::MetalHeap;
use crate::wait_plan::{Fate, Memory, Order, Tally, Unnamed};

/// Whether waits a job does not need are left behind it.
pub(crate) fn named() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_METAL_NAMED_WAITS");
        if on {
            tracing::info!("WINMAC_METAL_NAMED_WAITS=1: a compute job goes ahead of a wait when nothing before it touches its memory");
        }
        on
    })
}

/// Whether the waits are counted.
pub(crate) fn census() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("WINMAC_WAIT_CENSUS"))
}

/// Whether jobs' memory is told at all: then programs are translated with
/// their reach.
pub(crate) fn on() -> bool {
    named() || census()
}

/// Most pieces of memory one range is followed to: a range over more pages
/// that lie apart is not named.
const PIECES: usize = 512;

/// The jobs of a stream.
#[derive(Default)]
pub(crate) struct Jobs {
    jobs: Vec<Job>,
    ranges: Vec<(u64, u64, bool)>,
    slots: Vec<(&'static MetalHeap, u32, bool)>,
}

/// One job, by the place of its command in the stream's words.
#[derive(Clone, Copy)]
struct Job {
    word: usize,
    program: u64,
    /// Ends of its ranges and slots (each starts where the last one's end).
    ranges: usize,
    slots: usize,
    reads_any: bool,
    writes_any: bool,
    why: u16,
}

/// What a job runs with, as it is recorded.
pub(crate) struct Bound<'a> {
    /// The program's hash, as it is logged.
    pub(crate) program: &'a str,
    pub(crate) reach: Option<&'a Reach>,
    pub(crate) user: &'a [u32],
    /// `None`: the GPU says how many.
    pub(crate) groups: Option<[u32; 3]>,
    /// The title address of root parameter `n`'s view (0: none).
    pub(crate) root: &'a dyn Fn(u8) -> Option<u64>,
    /// The view heap bound: its twin and how many slots the title has in it.
    pub(crate) heap: Option<(&'static MetalHeap, u32)>,
    /// What the GPU reads of the title's memory to start it.
    pub(crate) arguments: &'a [(u64, u64)],
}

thread_local! {
    static SCRATCH: std::cell::RefCell<(Vec<Span>, Vec<Touched>)> = const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
}

impl Jobs {
    pub(crate) fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    /// Notes the job whose command starts at word `word`; `buffer` gives the
    /// title's buffer that holds an address (start, bytes).
    pub(crate) fn add(&mut self, word: usize, b: &Bound<'_>, buffer: impl Fn(u64) -> Option<(u64, u64)>) {
        let mut job = Job {
            word,
            program: u64::from_str_radix(b.program, 16).unwrap_or(0),
            ranges: 0,
            slots: 0,
            reads_any: false,
            writes_any: false,
            why: 0,
        };
        self.ranges.extend(b.arguments.iter().map(|&(at, bytes)| (at, at.saturating_add(bytes), false)));
        SCRATCH.with_borrow_mut(|(spans, touched)| {
            let mut unnamed = |write: bool, why: u16| {
                job.why |= why;
                if write { job.writes_any = true } else { job.reads_any = true }
            };
            let dispatch = Dispatch { user: b.user, groups: b.groups };
            if !b.reach.is_some_and(|r| r.touch(&dispatch, spans, touched)) {
                unnamed(false, Unnamed::PROGRAM);
                unnamed(true, Unnamed::PROGRAM);
                return;
            }
            for t in touched.iter() {
                match t.at {
                    Where::Any(why) => unnamed(t.write, why.into()),
                    Where::Title { from, to } => self.ranges.push((from, to, t.write)),
                    Where::Root { slot, from, to } => match ((b.root)(slot), to) {
                        (None, _) => unnamed(t.write, Unnamed::ROOT),
                        // No view: it reads zeros.
                        (Some(0), _) => {}
                        (Some(at), Some(to)) => self.ranges.push((at.saturating_add(from), at.saturating_add(to), t.write)),
                        // At offsets with no bound a root view is of its
                        // buffer, all of it.
                        (Some(at), None) => match buffer(at) {
                            Some((start, bytes)) => self.ranges.push((start, start.saturating_add(bytes), t.write)),
                            None => unnamed(t.write, Unnamed::ROOT),
                        },
                    },
                    Where::Heap { first, last, .. } => match b.heap {
                        Some((heap, count)) if last < count => self.slots.extend((first..=last).map(|i| (heap, i, t.write))),
                        _ => unnamed(t.write, Unnamed::DESCRIPTOR),
                    },
                }
            }
        });
        (job.ranges, job.slots) = (self.ranges.len(), self.slots.len());
        self.jobs.push(job);
    }

    /// `other`'s jobs after these, its stream's words starting at `words`.
    pub(crate) fn append(&mut self, other: &Jobs, words: usize) {
        let (r, s) = (self.ranges.len(), self.slots.len());
        self.ranges.extend_from_slice(&other.ranges);
        self.slots.extend_from_slice(&other.slots);
        self.jobs.extend(other.jobs.iter().map(|j| Job { word: j.word + words, ranges: j.ranges + r, slots: j.slots + s, ..*j }));
    }
}

/// Where title memory is, as one line of numbers on which equal pages have
/// equal places: a section's pages by section and page, a shared buffer's by
/// buffer and offset, all other memory by its address.
#[derive(Default)]
struct Pages {
    /// The sections and buffers met, numbered.
    known: HashMap<(bool, u64), u64>,
}

/// The bits of an offset in a section, a buffer or the title's addresses.
const OFFSET: u32 = 48;

impl Pages {
    fn base(&mut self, section: bool, id: u64) -> Option<u64> {
        let next = self.known.len() as u64 + 1;
        let n = *self.known.entry((section, id)).or_insert(next);
        (n < 1 << (64 - OFFSET)).then_some(n << OFFSET)
    }

    /// The places of title addresses `from..to` into `out`; false where they
    /// are more pieces than are followed.
    fn places(&mut self, from: u64, to: u64, sections: &Sections, shared: &Shared<'_>, out: &mut Vec<(u64, u64)>) -> bool {
        let first = out.len();
        let mut at = from;
        while at < to {
            // The view of a section it lies in, else how far there is none.
            let view = sections.range(..=at as usize).next_back().filter(|(b, v)| (**b + v.0) as u64 > at);
            let (place, end) = if let Some((&b, &(len, section, page))) = view {
                let Some(base) = self.base(true, section as u64) else { return false };
                (base + (page * crate::physical_runs::PAGE) as u64 + (at - b as u64), (b + len) as u64)
            } else {
                let gap = sections.range(at as usize..).next().map_or(u64::MAX, |(b, _)| *b as u64);
                match shared(at as usize) {
                    // A slice of a buffer that others may be slices of.
                    Ok((handle, offset, left)) => {
                        let Some(base) = self.base(false, handle) else { return false };
                        (base + offset as u64, gap.min(at + left as u64))
                    }
                    Err(until) => (at, gap.min(until as u64)),
                }
            };
            let end = end.min(to);
            let bytes = end - at;
            if place.checked_add(bytes).is_none() || (place & ((1 << OFFSET) - 1)) + bytes > 1 << OFFSET {
                return false;
            }
            match out[first..].last_mut() {
                Some(last) if last.1 == place => last.1 += bytes,
                _ => out.push((place, place + bytes)),
            }
            if out.len() - first > PIECES {
                return false;
            }
            at = end;
        }
        true
    }
}

/// The buffer an address is a slice of, its offset there and the bytes from it on; else the address up to which
/// there is no such slice.
type Shared<'a> = dyn Fn(usize) -> Result<(super::Handle, usize, usize), usize> + 'a;
/// Views of sections by address: bytes, section, first page.
type Sections = std::collections::BTreeMap<usize, (usize, usize, usize)>;

/// The places of one range of title addresses (`None`: too many).
type Found = Option<Vec<(u64, u64)>>;

/// The waits of one batch of streams, as it is put together.
pub(crate) struct Walk {
    order: Order,
    pages: Pages,
    found: HashMap<(u64, u64), Found>,
    /// The ranges behind a heap slot's record.
    views: HashMap<u64, Option<[(u64, u64); 2]>>,
    clock: std::time::Duration,
}

impl Walk {
    pub(crate) fn new() -> Walk {
        Walk { order: Order::new(), pages: Pages::default(), found: HashMap::new(), views: HashMap::new(), clock: std::time::Duration::ZERO }
    }

    /// A wait on everything between two streams.
    pub(crate) fn barrier(&mut self) {
        self.order.hold(0x1FF);
    }

    /// Work of the layer's own goes in here; the words to put before it.
    pub(crate) fn other_work(&mut self) -> Vec<u64> {
        let mut out = Vec::new();
        self.order.other_work(&mut out);
        out
    }

    /// The batch ends: the words to put last. Counts what was found.
    pub(crate) fn end(mut self) -> Vec<u64> {
        let mut out = Vec::new();
        self.order.settle(Fate::OtherWork, &mut out);
        if census() {
            let mut total = TOTAL.lock().unwrap_or_else(|e| e.into_inner());
            total.add(&self.order.tally);
            CLOCK.fetch_add(self.clock.as_nanos() as u64, Relaxed);
        }
        out
    }

    /// The commands `words`, whose jobs `jobs` has, with its waits where
    /// they are needed.
    pub(crate) fn stream(&mut self, words: &[u64], jobs: &Jobs) -> Vec<u64> {
        let started = std::time::Instant::now();
        let out = super::memory::with_slices(|wraps| {
            crate::physical_runs::with_views(|sections| self.stream_over(words, jobs, sections, &|at| wraps.shared(at)))
        });
        self.clock += started.elapsed();
        out
    }

    fn stream_over(&mut self, words: &[u64], jobs: &Jobs, sections: &Sections, shared: &Shared<'_>) -> Vec<u64> {
        let mut out = Vec::with_capacity(words.len() + 2);
        let Walk { order, pages, found, views, .. } = self;
        let mut next = 0;
        order.plan(
            words,
            |word, m| {
                while jobs.jobs.get(next).is_some_and(|j| j.word < word) {
                    next += 1;
                }
                let Some(j) = jobs.jobs.get(next).filter(|j| j.word == word) else { return false };
                let (r, s) = next.checked_sub(1).map_or((0, 0), |p| (jobs.jobs[p].ranges, jobs.jobs[p].slots));
                (m.program, m.why.0, m.reads_any, m.writes_any) = (j.program, j.why, j.reads_any, j.writes_any);
                let mut put = |from: u64, to: u64, write: bool, m: &mut Memory| {
                    let places = found.entry((from, to)).or_insert_with(|| {
                        let mut out = Vec::new();
                        pages.places(from, to, sections, shared, &mut out).then_some(out)
                    });
                    match places {
                        Some(p) => if write { &mut m.writes } else { &mut m.reads }.extend_from_slice(p),
                        None => unnamed(m, write, Unnamed::MANY),
                    }
                };
                for &(from, to, write) in &jobs.ranges[r..j.ranges] {
                    put(from, to, write, m);
                }
                for &(heap, slot, write) in &jobs.slots[s..j.slots] {
                    // What the GPU will find in the slot.
                    let key = heap.key(slot);
                    if key == 0 {
                        continue;
                    }
                    let view = *views.entry(key).or_insert_with(|| {
                        let words = [crate::descriptor::VIEW_TAG, key as u32, (key >> 32) as u32];
                        crate::descriptor::view_ranges(words).map(|v| v.0)
                    });
                    match view {
                        Some(ranges) => ranges.into_iter().filter(|r| *r != (0, 0)).for_each(|(from, to)| put(from, to, write, m)),
                        None => unnamed(m, write, Unnamed::DESCRIPTOR),
                    }
                }
                true
            },
            &mut out,
        );
        out
    }
}

fn unnamed(m: &mut Memory, write: bool, why: u16) {
    m.why.0 |= why;
    if write {
        m.writes_any = true;
    } else {
        m.reads_any = true;
    }
}

static TOTAL: Mutex<Tally> = Mutex::new(Tally::new());
static CLOCK: AtomicU64 = AtomicU64::new(0);

/// The lines of the count, with the frame report: `frames` since the last.
pub(crate) fn log(frames: f64) {
    if !census() {
        return;
    }
    let tally = std::mem::take(&mut *TOTAL.lock().unwrap_or_else(|e| e.into_inner()));
    let ms = CLOCK.swap(0, Relaxed) as f64 / 1e6 / frames.max(1.0);
    for line in tally.lines(frames, named(), ms) {
        tracing::info!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metal::Stream;
    use winmac_shader::reach::{Access, Kind, Node, Place};

    /// Where the title has its memory: a section's pages at two addresses, a
    /// shared buffer at two, and memory of its own.
    fn sections() -> Sections {
        Sections::from([(0x10_0000, (0x4_0000, 77, 8)), (0x50_0000, (0x1_0000, 77, 10)), (0x60_0000, (0x1_0000, 78, 10))])
    }

    fn shared(at: usize) -> Result<(u64, usize, usize), usize> {
        match at {
            0x90_0000..0x91_0000 => Ok((5, 0x1000 + at - 0x90_0000, 0x91_0000 - at)),
            0xA0_0000..0xA1_0000 => Ok((5, 0x1000 + at - 0xA0_0000, 0xA1_0000 - at)),
            ..0x90_0000 => Err(0x90_0000),
            ..0xA0_0000 => Err(0xA0_0000),
            _ => Err(usize::MAX),
        }
    }

    fn places(p: &mut Pages, from: u64, to: u64) -> Option<Vec<(u64, u64)>> {
        let mut out = Vec::new();
        p.places(from, to, &sections(), &shared, &mut out).then_some(out)
    }

    #[test]
    fn a_page_shown_twice_is_one_place() {
        let mut p = Pages::default();
        // Page 10 of section 77, as the third page of one view and as a view.
        assert_eq!(places(&mut p, 0x12_0010, 0x12_0020), places(&mut p, 0x50_0010, 0x50_0020));
        assert_ne!(places(&mut p, 0x12_0010, 0x12_0020), places(&mut p, 0x60_0010, 0x60_0020), "another section's page 10");
        assert_eq!(places(&mut p, 0x90_0100, 0x90_0200), places(&mut p, 0xA0_0100, 0xA0_0200));
        assert_eq!(places(&mut p, 0x20_0000, 0x20_0040), Some(vec![(0x20_0000, 0x20_0040)]), "its own memory by its address");
        // Over the end of a view: the part in it, then the part past it.
        let over = places(&mut p, 0x50_FFF0, 0x51_0010).unwrap();
        assert_eq!(over.len(), 2);
        assert_eq!(over[1], (0x51_0000, 0x51_0010));
        assert_eq!(over.iter().map(|r| r.1 - r.0).sum::<u64>(), 0x20);
    }

    /// A program that writes 64 bytes at the pointer in its first two user
    /// dwords and reads as many at the one in the next two.
    fn reach() -> Reach {
        let at = |write, lo, hi| Access { write, kind: Kind::Buffer, place: Place::Title(lo, hi), span: Some((4, 64)) };
        Reach {
            nodes: vec![Node::User(0), Node::User(1), Node::User(2), Node::User(3), Node::Const(0)],
            accesses: vec![at(true, 0, 1), at(false, 2, 3)],
            threads: [1; 3],
            complete: true,
        }
    }

    fn job(s: &mut Stream, reach: Option<&Reach>, to: u32, from: u32) {
        s.dispatch(9, [1, 1, 1], (3, 4), &[0; 16], [1, 1, 1]);
        let user = [to, 0, from, 0];
        let bound = Bound {
            program: "00000000000000ab",
            reach,
            user: &user,
            groups: Some([1; 3]),
            root: &|_| None,
            heap: None,
            arguments: &[],
        };
        let word = s.last_word();
        s.jobs.add(word, &bound, |_| None);
    }

    /// The kinds of the commands a walk leaves, after a pass that puts the
    /// batch's start behind it.
    fn walked(fill: impl FnOnce(&mut Stream)) -> Vec<u64> {
        let mut s = Stream::default();
        s.end_pass();
        fill(&mut s);
        let mut w = Walk::new();
        let mut out = w.stream_over(s.sealed_words(), &s.jobs, &sections(), &shared);
        out.extend(w.end());
        let (mut kinds, mut at) = (Vec::new(), 0);
        while at < out.len() {
            kinds.push(out[at] & 0xffff);
            at += (out[at] >> 16) as usize;
        }
        kinds.remove(0);
        kinds
    }

    #[test]
    fn a_write_and_a_read_of_one_page_at_two_addresses_keep_their_wait() {
        let r = reach();
        let run = |to, from| {
            walked(|s| {
                job(s, Some(&r), to, 0x30_0000);
                s.barrier();
                job(s, Some(&r), 0x31_0000, from);
            })
        };
        assert_eq!(run(0x12_0000, 0x50_0000), [1, 2, 1], "the page at its other address");
        assert_eq!(run(0x12_0000, 0x50_0040), [1, 1, 2], "beside it: nothing to wait for");
        assert_eq!(run(0x90_0000, 0xA0_0020), [1, 2, 1], "a buffer at its other address");
        assert_eq!(run(0x40_0000, 0x40_0020), [1, 2, 1]);
        assert_eq!(run(0x40_0000, 0x41_0000), [1, 1, 2]);
    }

    /// A job the GPU counts may run more than 65,535 groups in x (67,440 for
    /// the title's tile passes at 2560x1440): what the last of them read
    /// keeps its wait too.
    #[test]
    fn the_last_groups_of_a_wide_job_keep_their_wait() {
        assert!(crate::indirect::widest() <= winmac_shader::reach::MOST_GROUPS[0], "the clamp lets no more through");
        // Four bytes at the pointer in its first two dwords plus four a group.
        let mut wide = reach();
        wide.nodes = vec![Node::User(0), Node::User(1), Node::Group(0), Node::Const(4), Node::Bin(winmac_shader::reach::Bin::Mul, 2, 3), Node::Const(0)];
        wide.accesses = vec![Access { write: false, kind: Kind::Buffer, place: Place::Title(0, 1), span: Some((4, 4)) }];
        let r = reach();
        let run = |group: u32| {
            walked(|s| {
                job(s, Some(&r), 0x2000_0000 + group * 4, 0x30_0000);
                s.barrier();
                s.dispatch(9, [1, 1, 1], (3, 4), &[0; 16], [1, 1, 1]);
                let bound = Bound {
                    program: "00000000000000cd",
                    reach: Some(&wide),
                    user: &[0x2000_0000, 0],
                    groups: None,
                    root: &|_| None,
                    heap: None,
                    arguments: &[],
                };
                let word = s.last_word();
                s.jobs.add(word, &bound, |_| None);
            })
        };
        assert_eq!(run(100), [1, 2, 1]);
        assert_eq!(run(67_000), [1, 2, 1], "past group 65,535");
        assert_eq!(run(1 << 20), [1, 1, 2], "past every group");
    }

    /// Jobs of a stream put behind another's are found, one with no reach
    /// keeps its wait, and so does work the walk was not told of.
    #[test]
    fn jobs_are_found_by_their_place_and_the_untold_wait() {
        let r = reach();
        let mut tail = Stream::default();
        job(&mut tail, Some(&r), 0x40_0000, 0x30_0000);
        tail.barrier();
        job(&mut tail, Some(&r), 0x41_0000, 0x30_0000);
        let kinds = walked(|s| {
            s.copy((1, 2), (3, 4), 5);
            s.append(&tail);
            s.barrier();
            job(s, None, 0, 0);
            s.barrier();
            job(s, Some(&r), 0x42_0000, 0x30_0000);
            s.barrier();
            s.dispatch(9, [1, 1, 1], (3, 4), &[0; 16], [1, 1, 1]);
        });
        assert_eq!(kinds, [3, 1, 1, 2, 1, 2, 1, 2, 1]);
    }

    /// What the walk costs a frame of 950 jobs with 690 waits. A
    /// measurement: `cargo test --release ... waits_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement"]
    fn waits_cost() {
        let r = reach();
        let mut s = Stream::default();
        let sections: Sections = (0..30_000).map(|i| (0x1000_0000 + i * 0x1_0000, (0x1_0000, 77, i * 7 % 30_000))).collect();
        let started = std::time::Instant::now();
        for i in 0..950u32 {
            job(&mut s, Some(&r), 0x1000_0000 + i % 300 * 0x4_0000, 0x1000_0000 + (i * 13 + 5) % 300 * 0x4_0000);
            if i % 4 != 0 {
                s.barrier();
            }
        }
        let told = started.elapsed();
        let words = s.sealed_words().to_vec();
        let started = std::time::Instant::now();
        for _ in 0..200 {
            let mut w = Walk::new();
            std::hint::black_box(w.stream_over(&words, &s.jobs, &sections, &shared));
            std::hint::black_box(w.end());
        }
        println!("told in {told:?} (with the recording), walked in {:?}", started.elapsed() / 200);
    }
}
