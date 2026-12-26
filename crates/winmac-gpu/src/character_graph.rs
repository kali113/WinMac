//! `WINMAC_CHARACTER_GRAPH=1` (off unless set; native Metal and the supported build only): the small neural network that
//! the title runs for its main characters, in two compute jobs in place of well over a hundred. Adapted from earlier
//! GPL-3.0-or-later projects (see NOTICE).
//!
//! Once a frame and character the title turns some 160 numbers into some 15,000 (by their count and by how the first
//! ones are made, corrections of the body's shape for the pose it is in; that is read from the numbers, not proven). It
//! walks a list of 133 small steps, most of them a compute job of their own, with a wait between its 23 levels. The
//! sums are few; the jobs and the waits are what it costs. [`plan`] reads the title's list, checks that it is that one
//! network and nothing else, and lays it out for two programs (tools/metal/bridge/character-graph.h): one thread group
//! does all the small steps, a second job the wide last ones.
//!
//! **Nothing is taken on trust.** The first jobs of a model run the title's way, as ever, and beside it ours into memory of
//! ours; when the GPU is done both are compared ([`compare`]). Only after [`GOOD_NEEDED`] good ones in a row do the title's
//! steps stay out, and one job in [`CHECK_EVERY`] is compared again. A model that isn't this network, a comparison that
//! fails and anything that is missing leave the title's own steps running.
//!
//! This file is plain std (its tests run everywhere): which models there are and how far each is. What is Metal's is in
//! `crate::metal::character_graph`, what is the title's in `apps/winmac/src/character_graph.rs`.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

#[cfg(test)]
pub(crate) mod example;
pub(crate) mod plan;
#[cfg(test)]
mod tests;

/// The switch.
pub const SWITCH: &str = "WINMAC_CHARACTER_GRAPH";
/// Jobs taken in a frame at most.
pub const JOBS: usize = 32;
/// Bytes a job's first program leaves for its second.
pub(crate) const TRUNK_BYTES: u64 = 4096;
/// Models remembered at most.
const MODELS: usize = 16;
/// Good comparisons in a row before a model's jobs are ours alone.
pub(crate) const GOOD_NEEDED: u32 = 3;
/// Bad ones before the model stays the title's.
const BAD_MOST: u32 = 8;
/// Jobs until the next try after a bad comparison; twice as many after each further one.
const FIRST_GAP: u32 = 60;
/// The longest gap after a comparison with nothing in it.
const EMPTY_GAP_MOST: u32 = 960;
/// One job in so many is compared again.
pub(crate) const CHECK_EVERY: u32 = 1024;
/// Asks after which a model whose tables could not be copied is tried once more.
const RETRY_AFTER: u32 = 60;
/// Frames without a look at the title's slots after which every model is read again.
const UNSWEPT_MOST: u64 = 16;
/// What our output holds before our programs run: not a number.
pub(crate) const UNWRITTEN: u16 = 0x7e77;

/// Whether the switch asks for it.
pub fn asked(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

/// Bytes of title memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Range {
    pub address: u64,
    pub bytes: u64,
}

impl Range {
    pub fn overlaps(&self, other: &Self) -> bool {
        let end = |range: &Self| range.address.saturating_add(range.bytes);
        self.address.max(other.address) < end(self).min(end(other))
    }
}

/// A place in the title's table of weight buffers and the asset it held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Slot {
    pub index: u32,
    pub asset: u64,
}

/// What tells one model from another.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Key {
    pub identity: u64,
    pub slots: [Slot; 2],
    /// The matrices and the two lists of numbers before them.
    pub weights: Range,
    /// The table of the input step.
    pub table: Range,
}

/// A model as the title describes it.
pub struct Model {
    pub key: Key,
    /// The input step's program.
    pub features: Vec<u8>,
    /// The other steps'.
    pub program: Vec<u8>,
    pub scratch_halves: usize,
    pub inputs: u32,
    pub outputs: u32,
}

/// A job of the frame: a model, what it reads and what it writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Job {
    pub key: Key,
    pub input: Range,
    pub output: Range,
}

/// What the next job of a model does; `S` stands for a model that has a plan.
pub enum Way<S> {
    /// Our two jobs alone.
    Ours(S),
    /// The title's way, and ours beside it to compare.
    Check(S),
    /// Not seen yet.
    Unknown,
    /// The title's way.
    Title(Outcome),
}

macro_rules! outcomes {
    ($($outcome:ident = $name:literal),* $(,)?) => {
        /// What became of one job.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Outcome { $($outcome),* }

        const NAMES: [&str; [$($name),*].len()] = [$($name),*];
    };
}

outcomes! {
    Ours = "ours",
    Compared = "the title's, compared with ours",
    BesideACheck = "the title's, in a frame with a comparison",
    AsyncList = "an async compute list",
    OtherContext = "another kind of list",
    TooManyJobs = "too many in a frame",
    NoModel = "no model",
    AlreadyStarted = "already started",
    MissingViews = "a buffer is missing",
    WeightIdOutOfRange = "a weight number out of range",
    OtherShape = "a model of another shape",
    Overlaps = "shares memory with an earlier one",
    ModelsBusy = "the models were in use",
    CopyAsked = "its tables are being copied",
    CopyWaits = "waits for the copy of its tables",
    PlanWaits = "waits for its plan",
    CheckWaits = "waits for a comparison",
    CheckGap = "waits after a bad comparison",
    CopyNoMemory = "no memory for a copy of its tables",
    TablesNotMapped = "its tables are not in memory the GPU has",
    OtherProgram = "another network",
    PlanRefused = "its tables did not make a plan",
    NoMemory = "no memory for its plan",
    BadChecks = "the comparisons were bad",
    TooShort = "a buffer is too short or not aligned",
    NotMapped = "a buffer is not in memory the GPU has",
    NoTrunk = "no buffer between the two programs is free",
    NoList = "no direct Metal list",
    TitleRefused = "the title did not start it",
    NotRecorded = "the list did not take it",
}

static COUNTS: [AtomicU64; NAMES.len()] = [const { AtomicU64::new(0) }; NAMES.len()];

/// Counts `jobs` jobs that ended as `outcome`.
pub fn count(outcome: Outcome, jobs: u32) {
    COUNTS[outcome as usize].fetch_add(u64::from(jobs), Relaxed);
}

/// The counts so far in words, the kinds that never happened left out.
pub fn summary() -> String {
    let parts: Vec<String> = NAMES
        .iter()
        .zip(&COUNTS)
        .map(|(name, count)| (name, count.load(Relaxed)))
        .filter(|(_, count)| *count != 0)
        .map(|(name, count)| format!("{count} {name}"))
        .collect();
    if parts.is_empty() { "none yet".to_owned() } else { parts.join("; ") }
}

/// Whether the title's `frame`th run of its networks (from 1) ends with a line of counts: at 256, 512, and so on, then
/// every 16,384.
pub fn summary_due(frame: u64) -> bool {
    frame >= 256 && (frame.is_power_of_two() && frame <= 16_384 || frame.is_multiple_of(16_384))
}

/// The counts, in the log when the session ends; nothing if no job was ever seen.
pub fn session_ends() {
    if COUNTS.iter().any(|count| count.load(Relaxed) != 0) {
        tracing::info!("character graph: jobs in this session: {}", summary());
    }
}

fn from_half(half: u16) -> f32 {
    let sign = if half & 0x8000 == 0 { 1.0 } else { -1.0 };
    let (exponent, fraction) = (i32::from(half >> 10 & 0x1f), f32::from(half & 0x3ff));
    sign * match exponent {
        0 => fraction * 2f32.powi(-24),
        0x1f if fraction == 0.0 => f32::INFINITY,
        0x1f => f32::NAN,
        _ => (1024.0 + fraction) * 2f32.powi(exponent - 25),
    }
}

/// What a comparison says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Good,
    /// Some value is too far off.
    TooFar,
    /// A value is a number on one side only.
    NotANumber,
    /// Ours was never written.
    NotRun,
    /// The title's are all zero: its own steps haven't run (their pipelines may not be made yet).
    Empty,
}

/// Our output against the title's, both as half floats.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Comparison {
    pub(crate) values: usize,
    /// Values that are not the same number.
    pub(crate) differing: usize,
    /// The largest difference.
    pub(crate) furthest: f32,
    /// The largest of the title's values, by size.
    pub(crate) largest: f32,
    pub(crate) verdict: Verdict,
}

/// Good: every value within 1/256 of the title's largest, and none a number on one side only.
pub(crate) fn compare(ours: &[u16], title: &[u16]) -> Comparison {
    let mut out = Comparison { values: title.len(), differing: 0, furthest: 0.0, largest: 0.0, verdict: Verdict::Good };
    if ours.len() != title.len() || title.is_empty() || ours.iter().all(|&v| v == UNWRITTEN) {
        out.verdict = Verdict::NotRun;
        return out;
    }
    let mut one_sided = false;
    for (&ours, &title) in ours.iter().zip(title) {
        if ours == title {
            let size = from_half(title).abs();
            if size.is_finite() {
                out.largest = out.largest.max(size);
            }
            continue;
        }
        let (a, b) = (from_half(ours), from_half(title));
        if a == b || a.is_nan() && b.is_nan() {
            continue;
        }
        out.differing += 1;
        if a.is_finite() && b.is_finite() {
            out.furthest = out.furthest.max((a - b).abs());
            out.largest = out.largest.max(b.abs());
        } else {
            one_sided = true;
            if b.is_finite() {
                out.largest = out.largest.max(b.abs());
            }
        }
    }
    out.verdict = if title.iter().all(|&v| v & 0x7fff == 0) {
        Verdict::Empty
    } else if one_sided {
        Verdict::NotANumber
    } else if out.furthest > out.largest / 256.0 {
        Verdict::TooFar
    } else {
        Verdict::Good
    };
    out
}

/// What the next job of a model does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// Our two jobs alone.
    Ours,
    /// The title's way, and ours beside it.
    Check,
    /// The title's way.
    Title(Outcome),
}

#[derive(Default)]
struct Standing {
    good: u32,
    bad: u32,
    empty: u32,
    /// Jobs still to pass before the next comparison.
    gap: u32,
    /// Jobs of ours since the last one.
    since: u32,
    /// A comparison is on its way.
    pending: bool,
    trusted: bool,
}

/// How far a model is trusted.
#[derive(Default)]
pub(crate) struct Trial(Mutex<Standing>);

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a comparison changed, for the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    None,
    /// From now on the model's jobs are ours alone.
    Trusted,
    /// It was, and isn't any more: compared from the start again.
    Doubted,
    /// It stays the title's.
    Refused,
}

impl Trial {
    /// What the model's next job does; asked once for each job.
    pub(crate) fn next(&self) -> Next {
        let mut s = locked(&self.0);
        if s.bad >= BAD_MOST {
            return Next::Title(Outcome::BadChecks);
        }
        if s.trusted {
            s.since = s.since.saturating_add(1);
            return if s.since >= CHECK_EVERY && !s.pending { Next::Check } else { Next::Ours };
        }
        if s.pending {
            return Next::Title(Outcome::CheckWaits);
        }
        if s.gap > 0 {
            s.gap -= 1;
            return Next::Title(Outcome::CheckGap);
        }
        Next::Check
    }

    /// A comparison is being recorded. Dropped without [`Asked::answer`], it never ran, and the next job asks again.
    pub(crate) fn ask(self: &Arc<Self>) -> Asked {
        locked(&self.0).pending = true;
        Asked(Some(self.clone()))
    }

    fn answered(&self, verdict: Verdict) -> Change {
        let mut s = locked(&self.0);
        s.pending = false;
        s.since = 0;
        match verdict {
            Verdict::Good => {
                s.empty = 0;
                s.good += 1;
                if s.trusted || s.good < GOOD_NEEDED {
                    return Change::None;
                }
                (s.trusted, s.bad) = (true, 0);
                Change::Trusted
            }
            // It says nothing about ours.
            Verdict::Empty => {
                s.gap = (FIRST_GAP << s.empty.min(8)).min(EMPTY_GAP_MOST);
                s.empty += 1;
                Change::None
            }
            Verdict::TooFar | Verdict::NotANumber | Verdict::NotRun => {
                let was = std::mem::take(&mut s.trusted);
                s.good = 0;
                s.gap = FIRST_GAP << s.bad;
                s.bad += 1;
                match (s.bad >= BAD_MOST, was) {
                    (true, _) => Change::Refused,
                    (_, true) => Change::Doubted,
                    _ => Change::None,
                }
            }
        }
    }
}

/// A comparison on its way ([`Trial::ask`]).
pub(crate) struct Asked(Option<Arc<Trial>>);

impl Asked {
    pub(crate) fn answer(mut self, verdict: Verdict) -> Change {
        self.0.take().map_or(Change::None, |trial| trial.answered(verdict))
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        if let Some(trial) = self.0.take() {
            locked(&trial.0).pending = false;
        }
    }
}

/// The log line of a comparison: what it found, and what follows from it. `None`: nothing worth a line.
pub(crate) fn line(c: &Comparison, change: Change) -> Option<String> {
    let found = match c.verdict {
        Verdict::NotRun => "our programs wrote nothing".to_owned(),
        Verdict::Empty => return None,
        _ if c.differing == 0 => format!("all {} values are the title's own", c.values),
        Verdict::NotANumber => {
            format!("{} of {} values differ, some of them no number on one side", c.differing, c.values)
        }
        _ => format!(
            "{} of {} values differ from the title's, the furthest by {:.6} (the largest value is {:.4})",
            c.differing, c.values, c.furthest, c.largest
        ),
    };
    let then = match (change, c.verdict) {
        (Change::Trusted, _) => "the model now runs as two jobs",
        (Change::Doubted, _) => "the title's own steps are back, and it is compared from the start",
        (Change::Refused, _) => "the model stays with the title's own steps",
        (Change::None, Verdict::Good) => return None,
        (Change::None, _) => "the title's own steps go on, and it is compared again later",
    };
    Some(format!("{found}; {then}"))
}

/// A model whose tables are on their way.
pub(crate) struct Source {
    pub(crate) model: Model,
    pub(crate) network: plan::Network,
    /// The bytes of the table, then those of the weights up to the end of the lists.
    pub(crate) tables: OnceLock<Vec<u8>>,
}

/// How the tables lie in [`Source::tables`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tables {
    pub(crate) table: usize,
    pub(crate) picks: usize,
}

impl Tables {
    pub(crate) fn of(network: &plan::Network, key: &Key) -> Option<Self> {
        let end = |at: u32, count: u32| at as usize + count as usize * 4;
        let picks = end(network.input_ids, network.gathered).max(end(network.output_ids, network.outputs));
        let table = usize::try_from(key.table.bytes).ok()?;
        let fits = table != 0 && table <= 1 << 16 && table.is_multiple_of(4) && picks.is_multiple_of(4) && picks <= 1 << 20;
        (fits && picks as u64 <= key.weights.bytes).then_some(Self { table, picks })
    }

    pub(crate) fn bytes(&self) -> usize {
        self.table + self.picks
    }
}

/// The plan of a model whose tables have come.
pub(crate) fn planned(source: &Source) -> Option<plan::Plan> {
    let (model, network) = (&source.model, &source.network);
    let split = Tables::of(network, &model.key)?;
    let bytes = source.tables.get()?;
    if bytes.len() != split.bytes() {
        return None;
    }
    let (table, rest) = bytes.split_at(split.table);
    let table: Vec<u16> = table.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    let features = plan::Features::read(&table, plan::feature_table(&model.features)?, network.small as usize)?;
    let picks = |at: u32| rest.get(at as usize..);
    let plan = plan::plan(network, &features, picks(network.input_ids)?, picks(network.output_ids)?)?;
    let agreed = features.inputs == model.inputs && plan.outputs == model.outputs;
    (agreed && u64::from(plan.trunk_halves) * 2 <= TRUNK_BYTES).then_some(plan)
}

/// A model with a plan: `B` is what the GPU side keeps for it.
pub(crate) struct Bound<B> {
    pub(crate) plan: B,
    pub(crate) weights: Range,
    pub(crate) inputs: u32,
    pub(crate) outputs: u32,
    pub(crate) trial: Arc<Trial>,
}

impl<B> Bound<B> {
    /// `job`'s memory cut to what the model reads and writes, if there is enough of it.
    pub(crate) fn cut(&self, job: &Job) -> Result<[Range; 3], Outcome> {
        let (input, output) = (u64::from(self.inputs) * 2, u64::from(self.outputs) * 2);
        let aligned = [job.input.address, job.output.address, self.weights.address].iter().all(|at| at.is_multiple_of(4));
        if job.input.bytes < input || job.output.bytes < output || !output.is_multiple_of(4) || !aligned {
            return Err(Outcome::TooShort);
        }
        let input = Range { bytes: input.next_multiple_of(4).min(job.input.bytes), ..job.input };
        Ok([self.weights, input, Range { bytes: output, ..job.output }])
    }
}

/// The answer of a plan's thread.
pub(crate) type Made<B> = OnceLock<Result<Arc<Bound<B>>, Outcome>>;

enum Stage<B> {
    Copying(Arc<Source>),
    Building(Arc<Made<B>>),
    Ready(Arc<Bound<B>>),
    CopyFailed { why: Outcome, asked: u32 },
    Refused(Outcome),
}

/// What [`Models::find`] knows of a model.
pub(crate) enum Found<B> {
    Ready(Arc<Bound<B>>),
    Unknown,
    Left(Outcome),
}

struct Entry<B> {
    key: Key,
    used: u64,
    stage: Stage<B>,
}

pub(crate) struct Models<B> {
    entries: Vec<Entry<B>>,
    clock: u64,
    swept: u64,
}

impl<B> Models<B> {
    pub(crate) const fn new() -> Self {
        Self { entries: Vec::new(), clock: 0, swept: 0 }
    }

    /// The model; `build` starts the thread that makes the plan of one whose tables have come.
    pub(crate) fn find(&mut self, key: &Key, build: impl FnOnce(Arc<Source>) -> Arc<Made<B>>) -> Found<B> {
        self.clock += 1;
        let Some(at) = self.entries.iter().position(|entry| entry.key == *key) else { return Found::Unknown };
        let entry = &mut self.entries[at];
        entry.used = self.clock;
        match &mut entry.stage {
            Stage::Ready(bound) => Found::Ready(bound.clone()),
            Stage::Refused(why) => Found::Left(*why),
            Stage::CopyFailed { asked, .. } if *asked == RETRY_AFTER => Found::Unknown,
            Stage::CopyFailed { why, asked } => {
                *asked += 1;
                Found::Left(*why)
            }
            Stage::Copying(source) if source.tables.get().is_some() => {
                entry.stage = Stage::Building(build(source.clone()));
                Found::Left(Outcome::PlanWaits)
            }
            // The list that should copy them is gone and never ran.
            Stage::Copying(source) if Arc::strong_count(source) == 1 => {
                self.entries.swap_remove(at);
                Found::Unknown
            }
            Stage::Copying(_) => Found::Left(Outcome::CopyWaits),
            Stage::Building(made) => match made.get().cloned() {
                Some(Ok(bound)) => {
                    entry.stage = Stage::Ready(bound.clone());
                    Found::Ready(bound)
                }
                Some(Err(why)) => {
                    entry.stage = Stage::Refused(why);
                    Found::Left(why)
                }
                None => Found::Left(Outcome::PlanWaits),
            },
        }
    }

    fn add(&mut self, key: Key, stage: Stage<B>) {
        if let Some(held) = self.entries.iter().position(|entry| entry.key == key) {
            self.entries.swap_remove(held);
        } else if self.entries.len() == MODELS
            && let Some(oldest) = (0..MODELS).min_by_key(|&at| self.entries[at].used)
        {
            self.entries.swap_remove(oldest);
        }
        self.clock += 1;
        self.entries.push(Entry { key, used: self.clock, stage });
    }

    fn copy_failed(&mut self, key: Key, why: Outcome) {
        let again = self.entries.iter().any(|entry| entry.key == key && matches!(entry.stage, Stage::CopyFailed { .. }));
        self.add(key, if again { Stage::Refused(why) } else { Stage::CopyFailed { why, asked: 0 } });
    }

    /// Forgets every model whose weight slots no longer hold the assets it was read from; `asset` gives what one holds
    /// now. All of them if nobody looked for a while: a slot may have been given back and filled again meanwhile.
    pub(crate) fn keep_live(&mut self, frame: u64, asset: impl Fn(u32) -> u64) {
        let unwatched = frame.saturating_sub(self.swept) > UNSWEPT_MOST;
        self.swept = frame;
        self.entries.retain(|entry| !unwatched && entry.key.slots.iter().all(|slot| asset(slot.index) == slot.asset));
    }

    /// A model seen for the first time: `record` puts the copy of its tables in the title's list.
    pub(crate) fn first_sight(
        &mut self,
        model: Model,
        record: impl FnOnce(&Arc<Source>, Tables) -> Result<(), Outcome>,
    ) -> Outcome {
        let key = model.key;
        let Some(network) = plan::recognise(&model.program, model.scratch_halves, key.weights.bytes) else {
            tracing::info!(bytes = model.program.len(), "character graph: another network, left to the title");
            self.add(key, Stage::Refused(Outcome::OtherProgram));
            return Outcome::OtherProgram;
        };
        let Some(split) = Tables::of(&network, &key) else {
            self.add(key, Stage::Refused(Outcome::PlanRefused));
            return Outcome::PlanRefused;
        };
        let source = Arc::new(Source { model, network, tables: OnceLock::new() });
        match record(&source, split) {
            Ok(()) => {
                self.add(key, Stage::Copying(source));
                Outcome::CopyAsked
            }
            Err(why) => {
                self.copy_failed(key, why);
                why
            }
        }
    }
}

#[cfg(windows)]
pub use crate::metal::character_graph::{
    Prepared, State, available, find, first_sight, keep_live, prepare, record, record_check, takes,
};

#[cfg(test)]
mod state_tests;
