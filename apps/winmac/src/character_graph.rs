//! The title's side of `WINMAC_CHARACTER_GRAPH` (`winmac_gpu::character_graph` says what it is for): one call in the
//! phase that runs the characters' network is sent here. The jobs waiting there are read; where ours can stand in for all
//! of them it goes into the title's list in their place, else the title's own function runs as ever. Adapted from earlier
//! GPL-3.0-or-later projects (see NOTICE).
//!
//! Off unless `WINMAC_CHARACTER_GRAPH=1`, and then only with `WINMAC_GPU=metal` on the supported build: the phase has to
//! hold exactly one call of the network's function, which is all that is changed.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use winmac_gpu::character_graph::{self as fused, JOBS, Job, Key, Model, Outcome, Range, Slot, Way, count};

/// The phase, how much of it is looked through for the call, and the function called.
const PHASE: usize = 0xd3_ac60;
const PHASE_BYTES: usize = 0x800;
const GRAPH: usize = 0x4e7_f410;

/// Two banks of jobs, filled and run by turns, with the count of each, the bank being filled, and the one running.
const JOB_BANKS: usize = 0x98f_c320;
const JOB_BANK_BYTES: usize = 0x1_a000;
const JOB_BYTES: usize = 0x68;
const JOB_COUNTS: usize = 0x993_0320;
const JOB_WRITER: usize = 0x993_032c;
const RUNNING_BANK: usize = 0x993_0330;
const RUNNING_COUNT: usize = 0x993_0334;
const RUNNING_ASYNC: usize = 0x993_0500;
/// In a job: whether the title has started it.
const STARTED: usize = 0x64;

const WEIGHT_SLOTS: usize = 0x98f_b700;
const WEIGHT_SLOT_BYTES: usize = 0x30;
const WEIGHT_SLOTS_MOST: u32 = 0x40;
const WEIGHTS_A_JOB: usize = 4;
/// Jobs of a frame whose memory is kept in mind, ours and the title's.
const SPANS_MOST: usize = 2 * JOBS;

const VIEW_TRANSITIONS: usize = 0x3ef_c9f0;
/// In the thread's static data: the title's GPU context.
const CONTEXT: usize = 0x12a8;
/// In the context: its kind, its list's holder and the list.
const CONTEXT_KIND: usize = 0x1_2295;
const LIST_HOLDER: usize = 0x1_2780;
const LIST: usize = 0x1_27c8;

const PROGRAM_MOST: usize = 1 << 16;
/// Input and output both half floats.
const HALVES: u32 = 0x7_0007;

/// The title's image; 0 until the call is ours.
static BASE: AtomicUsize = AtomicUsize::new(0);
/// Times the title came to run its networks.
static RUNS: AtomicU64 = AtomicU64::new(0);

unsafe fn read<T: Copy>(at: usize) -> T {
    unsafe { (at as *const T).read_unaligned() }
}

unsafe fn write<T>(at: usize, value: T) {
    unsafe { (at as *mut T).write_unaligned(value) }
}

/// Where in `code`, which lies at `at`, the one direct call of `target` is, and its bytes.
fn only_call(code: &[u8], at: usize, target: usize) -> Result<(usize, [u8; 5]), &'static str> {
    let mut calls = code.windows(5).enumerate().filter_map(|(offset, bytes)| {
        let bytes: [u8; 5] = bytes.try_into().ok()?;
        let [0xe8, by @ ..] = bytes else { return None };
        let to = (at + offset + 5).wrapping_add_signed(i32::from_le_bytes(by) as isize);
        (to == target).then_some((offset, bytes))
    });
    match (calls.next(), calls.next()) {
        (Some(call), None) => Ok(call),
        (None, _) => Err("the title's code is not as expected (no call of the network)"),
        _ => Err("the title's code is not as expected (more than one call of the network)"),
    }
}

/// Sends the title's call here, if it is asked for and possible, and says which.
///
/// # Safety
/// `base` is the mapped title image, `size` bytes long; no title thread runs yet.
#[cfg(windows)]
pub unsafe fn install(base: usize, size: usize) {
    let line = if !fused::asked(std::env::var(fused::SWITCH).ok().as_deref()) {
        return;
    } else if !fused::available() {
        "left out: it needs the native Metal backend (WINMAC_GPU=metal)".to_owned()
    } else {
        // SAFETY: the caller's promise.
        match unsafe { take_call(base, size) } {
            Ok(()) => "on (the main characters' network as two GPU jobs, once ours was compared with the title's)".to_owned(),
            Err(why) => format!("left out: {why}"),
        }
    };
    println!("char graph     {line}");
    tracing::info!("character graph: {line}");
}

#[cfg(not(windows))]
pub unsafe fn install(_base: usize, _size: usize) {}

/// # Safety
/// As [`install`].
#[cfg(windows)]
unsafe fn take_call(base: usize, size: usize) -> Result<(), String> {
    if size < RUNNING_ASYNC + 1 {
        return Err("the title's image is too small".to_owned());
    }
    // SAFETY: inside the mapped image.
    let code = unsafe { std::slice::from_raw_parts((base + PHASE) as *const u8, PHASE_BYTES) };
    let (offset, old) = only_call(code, PHASE, GRAPH)?;
    // SAFETY: the call just found, with a stand-in of the same signature; no title thread runs.
    unsafe { winmac_loader::detour::call_site(base + PHASE + offset, &old, graph as *const () as usize) }
        .map_err(|e| format!("the call could not be changed: {e}"))?;
    BASE.store(base, Relaxed);
    Ok(())
}

/// The title's functions used here.
#[derive(Clone, Copy)]
struct Calls {
    /// Runs the waiting jobs; its argument is whether on the async queue.
    graph: unsafe extern "system" fn(u8),
    /// Readies a list's holder, and gives it a list if it has none.
    ready: unsafe extern "system" fn(usize),
    new_list: unsafe extern "system" fn(usize),
    commands: unsafe extern "system" fn(usize) -> usize,
    /// Makes the running bank's views ready to be used.
    views: unsafe extern "system" fn(usize, *const usize, usize),
    /// Starts one job; 0: it did not.
    start: unsafe extern "system" fn(usize, usize, *mut u32, *mut u32) -> u8,
    /// The context's bound state is not what it was.
    changed: unsafe extern "system" fn(usize),
}

impl Calls {
    /// # Safety
    /// `base` is the mapped title image of the supported build.
    unsafe fn of(base: usize) -> Self {
        // SAFETY: the functions there, with their signatures.
        unsafe {
            Self {
                graph: std::mem::transmute::<usize, _>(base + GRAPH),
                ready: std::mem::transmute::<usize, _>(base + 0x4e3_4020),
                new_list: std::mem::transmute::<usize, _>(base + 0x18_8430),
                commands: std::mem::transmute::<usize, _>(base + 0x4e6_b090),
                views: std::mem::transmute::<usize, _>(base + 0x8c_f630),
                start: std::mem::transmute::<usize, _>(base + 0x4e8_9820),
                changed: std::mem::transmute::<usize, _>(base + 0x5_75f0),
            }
        }
    }
}

/// What the GPU's side does (`winmac_gpu::character_graph`, whose functions these are); the tests have another.
trait Gpu {
    type State;
    type Prepared;
    fn keep_live(&self, asset: impl Fn(u32) -> u64) -> bool;
    unsafe fn takes(&self, list: usize) -> bool;
    fn find(&self, key: &Key) -> Way<Self::State>;
    unsafe fn first_sight(&self, list: usize, model: Model) -> Outcome;
    unsafe fn prepare(&self, list: usize, jobs: &[(Self::State, Job)]) -> Result<Self::Prepared, Outcome>;
    unsafe fn record(&self, list: usize, prepared: Self::Prepared) -> bool;
    unsafe fn record_check(&self, list: usize, jobs: &[(Self::State, Job)]) -> bool;
}

#[cfg(windows)]
struct Metal;

#[cfg(windows)]
impl Gpu for Metal {
    type State = fused::State;
    type Prepared = fused::Prepared;
    fn keep_live(&self, asset: impl Fn(u32) -> u64) -> bool {
        fused::keep_live(asset)
    }
    unsafe fn takes(&self, list: usize) -> bool {
        unsafe { fused::takes(list) }
    }
    fn find(&self, key: &Key) -> Way<Self::State> {
        fused::find(key)
    }
    unsafe fn first_sight(&self, list: usize, model: Model) -> Outcome {
        unsafe { fused::first_sight(list, model) }
    }
    unsafe fn prepare(&self, list: usize, jobs: &[(Self::State, Job)]) -> Result<Self::Prepared, Outcome> {
        unsafe { fused::prepare(list, jobs) }
    }
    unsafe fn record(&self, list: usize, prepared: Self::Prepared) -> bool {
        unsafe { fused::record(list, prepared) }
    }
    unsafe fn record_check(&self, list: usize, jobs: &[(Self::State, Job)]) -> bool {
        unsafe { fused::record_check(list, jobs) }
    }
}

/// In place of the phase's call of the network's function.
#[cfg(windows)]
extern "system" fn graph(asynchronous: u8) {
    let base = BASE.load(Relaxed);
    // SAFETY: the image the call was found in, on the thread and at the place where the title makes that call.
    unsafe {
        let calls = Calls::of(base);
        // The thread's block of the title's static data.
        match winmac_loader::title_tls_index() {
            Some(_) => run(&Metal, base, read(crate::mips::title_tls_block() + CONTEXT), &calls, asynchronous),
            None => (calls.graph)(asynchronous),
        }
    }
    let runs = RUNS.fetch_add(1, Relaxed) + 1;
    if fused::summary_due(runs) {
        tracing::info!(runs, "character graph: jobs so far: {}", fused::summary());
    }
}

/// The waiting jobs, ours or the title's way.
///
/// # Safety
/// `base` is the title's image or a made-up one, `context` its GPU context on this thread; the title is about to run its
/// networks.
unsafe fn run<G: Gpu>(gpu: &G, base: usize, context: usize, calls: &Calls, asynchronous: u8) {
    // SAFETY: the caller's promise.
    unsafe {
        let checks = match fuse(gpu, base, context, calls, asynchronous) {
            Left::Nothing => return,
            Left::Title { checks } => checks,
        };
        // It passes over the jobs that are started already.
        (calls.graph)(asynchronous);
        if checks.is_empty() {
            return;
        }
        let list = open(calls, context);
        let recorded = gpu.takes(list) && gpu.record_check(list, &checks);
        count(if recorded { Outcome::Compared } else { Outcome::NotRecorded }, checks.len() as u32);
    }
}

/// What the title still has to do.
enum Left<S> {
    Nothing,
    /// Its own function, and these jobs compared after it.
    Title {
        checks: Vec<(S, Job)>,
    },
}

unsafe fn fuse<G: Gpu>(gpu: &G, base: usize, context: usize, calls: &Calls, asynchronous: u8) -> Left<G::State> {
    let title = || Left::Title { checks: Vec::new() };
    // SAFETY: the caller's promise.
    unsafe {
        let looked = gpu.keep_live(|index| read(weight_slot(base, index) + 0x10));
        let bank = read::<u32>(base + JOB_WRITER) ^ 1;
        if bank > 1 {
            return title();
        }
        let jobs: u32 = read(base + JOB_COUNTS + bank as usize * 4);
        if jobs == 0 {
            return title();
        }
        let refused = if asynchronous != 0 {
            Some(Outcome::AsyncList)
        } else if context == 0 || !matches!(read::<u8>(context + CONTEXT_KIND), 1 | 2) {
            Some(Outcome::OtherContext)
        } else if jobs as usize > JOB_BANK_BYTES / JOB_BYTES {
            Some(Outcome::TooManyJobs)
        } else {
            (!looked).then_some(Outcome::ModelsBusy)
        };
        if let Some(outcome) = refused {
            count(outcome, jobs);
            return title();
        }
        let first = base + JOB_BANKS + bank as usize * JOB_BANK_BYTES;
        let taken = take(base, first, jobs as usize, |shape, key| known(gpu, context, calls, shape, key));
        let (mut ours, mut places, mut checks) = (Vec::new(), Vec::new(), Vec::new());
        for Taken { way, job, place } in taken {
            match way {
                Doing::Ours(state) => {
                    ours.push((state, job));
                    places.push(place);
                }
                Doing::Check(state) => checks.push((state, job)),
            }
        }
        if !checks.is_empty() {
            count(Outcome::BesideACheck, ours.len() as u32);
            return Left::Title { checks };
        }
        if ours.is_empty() {
            return title();
        }
        let outcome = record(gpu, base, context, calls, [bank, jobs], &ours, &places);
        count(outcome, ours.len() as u32);
        if outcome == Outcome::Ours && ours.len() == jobs as usize { Left::Nothing } else { title() }
    }
}

enum Doing<S> {
    Ours(S),
    Check(S),
}

struct Taken<M> {
    way: M,
    job: Job,
    place: usize,
}

/// The jobs that ours can take, in their order: those that share no memory with an earlier one, ours or not. `find` is
/// asked once for each of these.
unsafe fn take<M>(
    base: usize,
    first: usize,
    jobs: usize,
    mut find: impl FnMut(&Shape, Key) -> Result<M, Outcome>,
) -> Vec<Taken<M>> {
    let mut taken = Vec::with_capacity(jobs.min(JOBS));
    let mut earlier = Earlier::new();
    for place in (0..jobs).map(|at| first + at * JOB_BYTES) {
        // SAFETY: jobs of the bank, by contract.
        if let Some(outcome) = unsafe { passed_over(place) } {
            count(outcome, 1);
            continue;
        }
        let spans = unsafe { Spans::of(base, place) };
        let clear = spans.as_ref().is_some_and(|spans| earlier.apart_from(spans));
        let full = taken.len() == JOBS;
        let find_when_clear = |shape: &Shape, key| match (full, clear) {
            (true, _) => Err(Outcome::TooManyJobs),
            (_, false) => Err(Outcome::Overlaps),
            _ => find(shape, key),
        };
        match unsafe { resolve(base, place, find_when_clear) } {
            Ok((way, job)) => taken.push(Taken { way, job, place }),
            Err(outcome) => count(outcome, 1),
        }
        earlier.add(spans);
    }
    taken
}

/// Why the title won't run the job either, if so.
unsafe fn passed_over(job: usize) -> Option<Outcome> {
    // SAFETY: a job, by contract.
    unsafe {
        if read::<usize>(job) == 0 {
            Some(Outcome::NoModel)
        } else if read::<u8>(job + STARTED) != 0 {
            Some(Outcome::AlreadyStarted)
        } else if read::<usize>(job + 0x10) == 0 || read::<usize>(job + 0x28) == 0 {
            Some(Outcome::MissingViews)
        } else {
            None
        }
    }
}

/// The memory a job uses.
#[derive(Clone, Copy, Default)]
struct Spans {
    input: Range,
    weights: [Range; WEIGHTS_A_JOB],
    output: Range,
}

impl Spans {
    /// `None`: it can't be told.
    unsafe fn of(base: usize, job: usize) -> Option<Self> {
        // SAFETY: a job with a model and both views, by contract.
        unsafe {
            let model: usize = read(job);
            let used = |view: usize, declared: usize| {
                let mut range = place(view)?;
                let bytes = u64::from(read::<[u32; 2]>(model + declared).into_iter().max()?);
                range.bytes = if bytes == 0 { range.bytes } else { range.bytes.min(bytes) };
                Some(range)
            };
            let mut spans = Self { input: used(job + 0x10, 0x40)?, output: used(job + 0x28, 0x48)?, ..Self::default() };
            let ids: usize = read(model + 0x98);
            let count = read::<u32>(model + 0x60) as usize;
            for (at, weights) in spans.weights.get_mut(..count)?.iter_mut().enumerate() {
                *weights = weights_of(base, (ids != 0).then(|| read(ids + at * 4))?).ok()?.1;
            }
            Some(spans)
        }
    }

    fn apart(&self, other: &Self) -> bool {
        let touches =
            |output: &Range, job: &Self| job.weights.iter().chain([&job.input, &job.output]).any(|range| range.overlaps(output));
        !touches(&self.output, other) && !touches(&other.output, self)
    }
}

struct Earlier {
    jobs: [Spans; SPANS_MOST],
    count: usize,
    unclear: bool,
}

impl Earlier {
    fn new() -> Self {
        Self { jobs: [Spans::default(); SPANS_MOST], count: 0, unclear: false }
    }

    fn apart_from(&self, spans: &Spans) -> bool {
        !self.unclear && self.jobs[..self.count].iter().all(|earlier| earlier.apart(spans))
    }

    fn add(&mut self, spans: Option<Spans>) {
        match (spans, self.jobs.get_mut(self.count)) {
            (Some(spans), Some(to)) => {
                *to = spans;
                self.count += 1;
            }
            _ => self.unclear = true,
        }
    }
}

/// Does for `jobs` what the title's function does around its steps, with ours in place of these. Anything but
/// [`Outcome::Ours`]: nothing of ours is recorded and the title's function takes the jobs as they were.
unsafe fn record<G: Gpu>(
    gpu: &G,
    base: usize,
    context: usize,
    calls: &Calls,
    [bank, count]: [u32; 2],
    jobs: &[(G::State, Job)],
    places: &[usize],
) -> Outcome {
    // SAFETY: the caller's promise; the order of the title's own calls.
    unsafe {
        let list = open(calls, context);
        if !gpu.takes(list) {
            return Outcome::NoList;
        }
        let prepared = match gpu.prepare(list, jobs) {
            Ok(prepared) => prepared,
            Err(outcome) => return outcome,
        };
        write(base + RUNNING_ASYNC, 0u8);
        write(base + RUNNING_BANK, bank);
        write(base + RUNNING_COUNT, count);
        let commands = (calls.commands)(context);
        let banks = base + JOB_BANKS;
        (calls.views)(context, &raw const banks, base + VIEW_TRANSITIONS);
        let started = places.iter().all(|&job| {
            let (mut scratch, mut small) = (0u32, 0u32);
            (calls.start)(commands, job, &raw mut scratch, &raw mut small) != 0
        });
        let list = if started { open(calls, context) } else { 0 };
        if !started || !gpu.takes(list) || !gpu.record(list, prepared) {
            places.iter().for_each(|job| write(job + STARTED, 0u8));
            return if started { Outcome::NotRecorded } else { Outcome::TitleRefused };
        }
        (calls.changed)(context);
        Outcome::Ours
    }
}

/// The context's open list.
unsafe fn open(calls: &Calls, context: usize) -> usize {
    // SAFETY: the title's context, by contract.
    unsafe {
        (calls.ready)(context + LIST_HOLDER);
        if read::<usize>(context + LIST) == 0 {
            (calls.new_list)(context + LIST_HOLDER);
        }
        read(context + LIST)
    }
}

/// The memory a view names: its buffer's from the view's offset on.
unsafe fn place(view: usize) -> Option<Range> {
    // SAFETY: a view of the title's, by contract.
    unsafe {
        let object: usize = read(view);
        if object == 0 {
            return None;
        }
        let buffer: usize = read(object + 8);
        if buffer == 0 {
            return None;
        }
        let offset = u64::from(read::<u32>(view + 0x10) & 0x3fff_ffff);
        let bytes = u64::from(read::<u32>(buffer + 8)) * u64::from(read::<u16>(buffer + 0xc));
        let address: u64 = read(buffer + 0x18);
        let left = bytes.checked_sub(offset).filter(|left| *left != 0 && address != 0)?;
        Some(Range { address: address + offset, bytes: left })
    }
}

fn weight_slot(base: usize, index: u32) -> usize {
    base + WEIGHT_SLOTS + index as usize * WEIGHT_SLOT_BYTES
}

unsafe fn weights_of(base: usize, index: u32) -> Result<(Slot, Range), Outcome> {
    if index >= WEIGHT_SLOTS_MOST {
        return Err(Outcome::WeightIdOutOfRange);
    }
    let slot = weight_slot(base, index);
    // SAFETY: inside the title's table.
    let (asset, range) = unsafe { (read(slot + 0x10), place(slot + 0x18)) };
    match range {
        Some(range) if asset != 0 => Ok((Slot { index, asset }, range)),
        _ => Err(Outcome::MissingViews),
    }
}

unsafe fn resolve<M>(base: usize, job: usize, find: impl FnOnce(&Shape, Key) -> Result<M, Outcome>) -> Result<(M, Job), Outcome> {
    // SAFETY: a job with a model and both views, by contract.
    unsafe {
        let input = place(job + 0x10).ok_or(Outcome::MissingViews)?;
        let output = place(job + 0x28).ok_or(Outcome::MissingViews)?;
        let shape = Shape::of(read(job)).ok_or(Outcome::OtherShape)?;
        let (features, table) = weights_of(base, shape.weights[0])?;
        let (matrices, weights) = weights_of(base, shape.weights[1])?;
        let key = Key { identity: read(shape.program + 0x48), slots: [features, matrices], weights, table };
        Ok((find(&shape, key)?, Job { key, input, output }))
    }
}

/// The job's model, if it is ready; one never seen is noted, the copy of its tables put in the title's list.
unsafe fn known<G: Gpu>(gpu: &G, context: usize, calls: &Calls, shape: &Shape, key: Key) -> Result<Doing<G::State>, Outcome> {
    match gpu.find(&key) {
        Way::Ours(state) => Ok(Doing::Ours(state)),
        Way::Check(state) => Ok(Doing::Check(state)),
        Way::Title(outcome) => Err(outcome),
        // SAFETY: the title's context and its model, by contract.
        Way::Unknown => unsafe {
            let list = open(calls, context);
            if !gpu.takes(list) {
                return Err(Outcome::NoList);
            }
            Err(gpu.first_sight(list, shape.model(key).ok_or(Outcome::OtherShape)?))
        },
    }
}

/// What a model has to look like: two steps lists, the input's and the rest, over two weight buffers.
struct Shape {
    features: usize,
    program: usize,
    weights: [u32; 2],
    scratch_bytes: u32,
    input_bytes: u32,
    output_bytes: u32,
}

impl Shape {
    unsafe fn of(model: usize) -> Option<Self> {
        // SAFETY: a model of the title's, by contract.
        unsafe {
            let nodes = model + 0x10;
            let last: usize = read(nodes + 0x20);
            if last == 0 || read::<usize>(last + 0x20) != 0 {
                return None;
            }
            let [features, program]: [usize; 2] = [read(nodes), read(last)];
            let halves = read::<u32>(model + 0x50) == HALVES;
            if features == 0 || program == 0 || !halves || read::<u32>(model + 0x60) != 2 {
                return None;
            }
            let (scratch, weights): (usize, usize) = (read(model + 0x80), read(model + 0x98));
            if scratch == 0 || weights == 0 || read::<[u32; 2]>(scratch) != [u32::MAX; 2] {
                return None;
            }
            Some(Self {
                features,
                program,
                weights: read(weights),
                scratch_bytes: read(model + 0x54),
                input_bytes: read(model + 0x40),
                output_bytes: read(model + 0x48),
            })
        }
    }

    unsafe fn model(&self, key: Key) -> Option<Model> {
        // SAFETY: two blobs of the title's, by contract.
        unsafe {
            Some(Model {
                key,
                features: bytes_of(self.features)?,
                program: bytes_of(self.program)?,
                scratch_halves: self.scratch_bytes as usize / 2,
                inputs: self.input_bytes / 2,
                outputs: self.output_bytes / 2,
            })
        }
    }
}

unsafe fn bytes_of(blob: usize) -> Option<Vec<u8>> {
    // SAFETY: a blob of the title's: its length and where it is.
    unsafe {
        let bytes = read::<u32>(blob + 0x10) as usize;
        let from: usize = read(blob + 0x18);
        (from != 0 && bytes <= PROGRAM_MOST).then(|| std::slice::from_raw_parts(from as *const u8, bytes).to_vec())
    }
}

#[cfg(test)]
mod tests;
