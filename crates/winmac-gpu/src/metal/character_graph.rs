//! mac: what `WINMAC_CHARACTER_GRAPH` (`crate::character_graph`) keeps on the
//! GPU's side: a buffer with each model's plan, the buffers its two programs
//! hand the work over in, and those a model's tables and a comparison come
//! back in. And the door for the title's side (`apps/winmac`).
//!
//! What comes back is read only once the queue has seen the segment run
//! ([`Kept::finished`]), and only if the GPU wrote the mark behind it: a
//! failed command buffer counts as done too.

use std::sync::{Arc, Mutex, OnceLock};

use super::pages::Ours;
use crate::character_graph::{
    Asked, Bound as Of, Found, JOBS, Job, Key, Made, Model, Models, Next, Outcome, Source, TRUNK_BYTES, UNWRITTEN, Way, compare,
    line, planned,
};
use crate::list::metal::character_graph as list_side;
use crate::object::This;

/// Wraps are made of whole 64 KiB pages.
const PAGE: usize = 1 << 16;
/// Buffers between the two programs made at most: a pass in every frame in flight and a few more.
const TRUNKS: usize = 12;
/// The bytes behind what the GPU copies back, filled last with [`MARK`].
pub(crate) const MARK_BYTES: usize = 16;
pub(crate) const MARK: u8 = 0xa5;

pub(crate) type Bound = Of<Ours>;

static KNOWN: Mutex<Models<Ours>> = Mutex::new(Models::new());
static IDLE: Mutex<(Vec<Ours>, usize)> = Mutex::new((Vec::new(), 0));

/// A model that has a plan.
#[derive(Clone)]
pub struct State(pub(crate) Arc<Bound>);

/// Whether the native Metal backend is asked for.
pub fn available() -> bool {
    super::on()
}

fn made(source: Arc<Source>) -> Arc<Made<Ours>> {
    let made = Arc::new(OnceLock::new());
    let into = made.clone();
    let start = std::thread::Builder::new().name("winmac character graph".to_owned()).spawn(move || {
        let bound = bound(&source);
        match &bound {
            Ok(b) => tracing::info!(
                model = format_args!("{:#x}", source.model.key.identity),
                inputs = b.inputs,
                outputs = b.outputs,
                "character graph: a model is known; its next jobs are compared with the title's"
            ),
            Err(why) => tracing::info!(?why, "character graph: a model is left to the title"),
        }
        let _ = into.set(bound.map(Arc::new));
    });
    if start.is_err() {
        let _ = made.set(Err(Outcome::NoMemory));
    }
    made
}

fn bound(source: &Source) -> Result<Bound, Outcome> {
    let plan = planned(source).ok_or(Outcome::PlanRefused)?;
    let memory = Ours::new(plan.bytes.len().next_multiple_of(PAGE)).ok_or(Outcome::NoMemory)?;
    // SAFETY: fresh memory of ours, as long as that at least.
    unsafe { std::ptr::copy_nonoverlapping(plan.bytes.as_ptr(), memory.at, plan.bytes.len()) };
    let model = &source.model;
    Ok(Bound {
        plan: memory,
        weights: model.key.weights,
        inputs: model.inputs,
        outputs: model.outputs,
        trial: Default::default(),
    })
}

/// What the next job of the model `key` does; to be asked once a job.
pub fn find(key: &Key) -> Way<State> {
    let Ok(mut known) = KNOWN.try_lock() else { return Way::Title(Outcome::ModelsBusy) };
    match known.find(key, made) {
        Found::Unknown => Way::Unknown,
        Found::Left(why) => Way::Title(why),
        Found::Ready(bound) => match bound.trial.next() {
            Next::Ours => Way::Ours(State(bound)),
            Next::Check => Way::Check(State(bound)),
            Next::Title(why) => Way::Title(why),
        },
    }
}

/// Forgets the models whose weight slots changed; `asset` gives what a slot holds now. False: they were in use and
/// nothing was looked at.
pub fn keep_live(asset: impl Fn(u32) -> u64) -> bool {
    KNOWN.try_lock().map(|mut known| known.keep_live(crate::frame::current(), asset)).is_ok()
}

/// Whether `list` is one of our direct Metal lists.
///
/// # Safety
/// `list` is null or a live command list object.
pub unsafe fn takes(list: usize) -> bool {
    // SAFETY: the caller's promise.
    unsafe { list_side::takes(list as This) }
}

/// Records the copy of a new model's tables into `list`.
///
/// # Safety
/// `list` is a list that [`takes`] says yes to, open, and recorded by this thread.
pub unsafe fn first_sight(list: usize, model: Model) -> Outcome {
    let Ok(mut known) = KNOWN.try_lock() else { return Outcome::ModelsBusy };
    known.first_sight(model, |source, split| {
        let memory = Ours::new((split.bytes() + MARK_BYTES).next_multiple_of(PAGE)).ok_or(Outcome::CopyNoMemory)?;
        let bytes = split.bytes();
        let copy = TableCopy { memory, bytes, source: source.clone() };
        let key = &source.model.key;
        let from = [(key.table.address, split.table as u64), (key.weights.address, split.picks as u64)];
        if from.iter().any(|(at, _)| !at.is_multiple_of(4)) {
            return Err(Outcome::TooShort);
        }
        list_side::copy_tables(list as This, copy, from).then_some(()).ok_or(Outcome::TablesNotMapped)
    })
}

/// The jobs of a frame that ours takes, everything they need at hand.
pub struct Prepared {
    pub(crate) jobs: Vec<list_side::Work>,
    pub(crate) trunk: Trunk,
}

/// Takes what the jobs need and looks up their memory: nothing after this but the list itself can refuse them.
///
/// # Safety
/// As [`first_sight`].
pub unsafe fn prepare(list: usize, jobs: &[(State, Job)]) -> Result<Prepared, Outcome> {
    if jobs.is_empty() || jobs.len() > JOBS {
        return Err(Outcome::TooManyJobs);
    }
    let jobs = jobs.iter().map(list_side::Work::new).collect::<Result<Vec<_>, _>>()?;
    if !list_side::mapped(list as This, &jobs) {
        return Err(Outcome::NotMapped);
    }
    Ok(Prepared { jobs, trunk: Trunk::take().ok_or(Outcome::NoTrunk)? })
}

/// Records the prepared jobs into `list`. False: nothing was recorded.
///
/// # Safety
/// As [`first_sight`]; the title's own work on these jobs so far is recorded.
pub unsafe fn record(list: usize, prepared: Prepared) -> bool {
    list_side::record(list as This, prepared)
}

/// Records ours beside the title's own steps, which `list` already has: into memory of ours, to be compared once both
/// have run. Whether it did; if not, the next job is asked again.
///
/// # Safety
/// As [`first_sight`].
pub unsafe fn record_check(list: usize, jobs: &[(State, Job)]) -> bool {
    // SAFETY: the caller's promise.
    let Ok(prepared) = (unsafe { prepare(list, jobs) }) else { return false };
    let checks: Option<Vec<_>> = jobs.iter().map(|(State(bound), job)| Check::new(bound, job.key.identity)).collect();
    checks.is_some_and(|checks| list_side::record_check(list as This, prepared, checks))
}

/// The memory a frame's jobs hand over in, back in the pool when dropped: with the segment that names it.
pub(crate) struct Trunk(Option<Ours>);

impl Trunk {
    fn take() -> Option<Self> {
        let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(memory) = idle.0.pop() {
            return Some(Self(Some(memory)));
        }
        if idle.1 == TRUNKS {
            return None;
        }
        let memory = Ours::new((TRUNK_BYTES as usize * JOBS).next_multiple_of(PAGE))?;
        idle.1 += 1;
        Some(Self(Some(memory)))
    }

    pub(crate) fn gpu(&self, job: usize) -> u64 {
        self.0.as_ref().map_or(0, |memory| memory.gpu + TRUNK_BYTES * job as u64)
    }
}

impl Drop for Trunk {
    fn drop(&mut self) {
        if let Some(memory) = self.0.take() {
            IDLE.lock().unwrap_or_else(|e| e.into_inner()).0.push(memory);
        }
    }
}

/// A model's tables on their way back.
pub(crate) struct TableCopy {
    pub(crate) memory: Ours,
    pub(crate) bytes: usize,
    source: Arc<Source>,
}

/// Our output and the title's on their way back.
pub(crate) struct Check {
    pub(crate) memory: Ours,
    /// Bytes of one of the two outputs: ours first, the title's behind it.
    pub(crate) bytes: usize,
    identity: u64,
    asked: Mutex<Option<Asked>>,
}

impl Check {
    fn new(bound: &Bound, identity: u64) -> Option<Self> {
        let bytes = bound.outputs as usize * 2;
        let memory = Ours::new((bytes * 2 + MARK_BYTES).next_multiple_of(PAGE))?;
        // SAFETY: fresh memory of ours that nothing else has.
        unsafe { std::slice::from_raw_parts_mut(memory.at.cast::<u16>(), bound.outputs as usize) }.fill(UNWRITTEN);
        Some(Self { memory, bytes, identity, asked: Mutex::new(Some(bound.trial.ask())) })
    }

    fn finished(&self) {
        let Some(asked) = self.asked.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        if !marked(&self.memory, self.bytes * 2) {
            return;
        }
        let half = self.bytes / 2;
        // SAFETY: two outputs inside our memory; the GPU is done with it.
        let both = unsafe { std::slice::from_raw_parts(self.memory.at.cast::<u16>(), half * 2) };
        let compared = compare(&both[..half], &both[half..]);
        let change = asked.answer(compared.verdict);
        if let Some(line) = line(&compared, change) {
            let model = self.identity;
            tracing::info!(model = format_args!("{model:#x}"), "character graph: {line}");
        }
    }
}

/// Whether the GPU wrote the mark at byte `at`, and so everything before it.
fn marked(memory: &Ours, at: usize) -> bool {
    // SAFETY: the mark's bytes, inside our memory; the GPU is done with it.
    unsafe { std::slice::from_raw_parts(memory.at.add(at), MARK_BYTES) }.iter().all(|&b| b == MARK)
}

/// What a segment keeps for the passes it records.
#[derive(Default)]
pub(crate) struct Kept {
    pub(crate) copies: Vec<TableCopy>,
    pub(crate) checks: Vec<Check>,
    pub(crate) trunks: Vec<Trunk>,
    pub(crate) models: Vec<Arc<Bound>>,
}

impl Kept {
    /// The GPU has run the segment.
    pub(crate) fn finished(&self) {
        for copy in &self.copies {
            if marked(&copy.memory, copy.bytes) {
                // SAFETY: the copied bytes, inside our memory; the GPU is done with it.
                let bytes = unsafe { std::slice::from_raw_parts(copy.memory.at, copy.bytes) };
                let _ = copy.source.tables.set(bytes.to_vec());
            }
        }
        self.checks.iter().for_each(Check::finished);
    }
}
