use std::cell::{Cell, RefCell};

use super::*;

fn at<T>(held: &T) -> usize {
    std::ptr::from_ref(held) as usize
}

/// `code` with a call of `target` at each of `calls`, the code lying at `from`.
fn code(from: usize, bytes: usize, target: usize, calls: &[usize]) -> Vec<u8> {
    let mut code = vec![0x90; bytes];
    for &call in calls {
        code[call] = 0xe8;
        let by = target.wrapping_sub(from + call + 5) as u32;
        code[call + 1..call + 5].copy_from_slice(&by.to_le_bytes());
    }
    code
}

#[test]
fn the_call_is_found_only_when_it_is_the_only_one() {
    let found = |calls: &[usize]| only_call(&code(PHASE, PHASE_BYTES, GRAPH, calls), PHASE, GRAPH).map(|(offset, _)| offset);
    assert!(found(&[]).unwrap_err().contains("no call"));
    assert_eq!(found(&[0x123]), Ok(0x123));
    assert!(found(&[0x123, 0x400]).unwrap_err().contains("more than one"));
    assert_eq!(found(&[0]), Ok(0));
    assert_eq!(found(&[PHASE_BYTES - 5]), Ok(PHASE_BYTES - 5));
}

#[test]
fn a_call_cut_off_by_the_end_and_calls_of_other_functions_are_not_it() {
    let whole = code(PHASE, PHASE_BYTES + 8, GRAPH, &[PHASE_BYTES - 4]);
    assert!(only_call(&whole[..PHASE_BYTES], PHASE, GRAPH).is_err());
    let near = code(PHASE, PHASE_BYTES, GRAPH + 1, &[0x10, 0x20]);
    assert!(only_call(&near, PHASE, GRAPH).is_err());
    // A function before the call, too.
    let back = code(0x5000, 64, 0x1000, &[7]);
    assert_eq!(only_call(&back, 0x5000, 0x1000).unwrap(), (7, back[7..12].try_into().unwrap()));
    assert!(only_call(&[0xe8], 0, 5).is_err());
}

#[test]
fn a_view_is_the_rest_of_its_buffer_from_its_offset() {
    let mut buffer = [0u64, 100 | 2 << 32, 0, 0x5000];
    let object = [0u64, at(&buffer) as u64];
    let view = |offset: u64| [at(&object) as u64, 0, offset | 0xc000_0000];
    assert_eq!(unsafe { place(at(&view(0))) }, Some(Range { address: 0x5000, bytes: 200 }));
    assert_eq!(unsafe { place(at(&view(64))) }, Some(Range { address: 0x5040, bytes: 136 }));
    assert_eq!(unsafe { place(at(&view(200))) }, None);
    assert_eq!(unsafe { place(at(&view(201))) }, None);
    assert_eq!(unsafe { place(at(&[0u64; 3])) }, None);
    buffer[3] = 0;
    let object = [0u64, at(&buffer) as u64];
    assert_eq!(unsafe { place(at(&[at(&object) as u64, 0, 0])) }, None);
}

fn model(node: &[u64; 5], blob: &[u64; 10], ids: &[[u32; 2]; 2]) -> [u32; 56] {
    let mut model = [0u32; 56];
    let mut long = |at: usize, value: usize| {
        model[at / 4] = value as u32;
        model[at / 4 + 1] = (value as u64 >> 32) as u32;
    };
    long(0x10, at(blob));
    long(0x30, at(node));
    long(0x80, at(&ids[0]));
    long(0x98, at(&ids[1]));
    model[0x40 / 4] = 318;
    model[0x48 / 4] = 30_924;
    model[0x50 / 4] = HALVES;
    model[0x54 / 4] = 95_712;
    model[0x60 / 4] = 2;
    model
}

#[test]
fn a_model_of_another_shape_is_left_to_the_title() {
    let code = [1u32, 2, 3];
    let blob = [0u64, 0, 12, at(&code) as u64, 0, 0, 0, 0, 0, 77];
    let node = [at(&blob) as u64, 0, 0, 0, 0];
    let ids = [[u32::MAX; 2], [0, 5]];
    let right = model(&node, &blob, &ids);
    let shape = unsafe { Shape::of(at(&right)) }.unwrap();
    assert_eq!((shape.weights, shape.program, unsafe { read::<u64>(shape.program + 0x48) }), ([0, 5], at(&blob), 77));
    let made = unsafe { shape.model(Key::default()) }.unwrap();
    assert_eq!((made.scratch_halves, made.inputs, made.outputs), (47_856, 159, 15_462));
    assert_eq!(made.program, code.map(u32::to_le_bytes).concat());
    for (word, value) in [(0x60 / 4, 1), (0x50 / 4, 0x7_0006), (0x30 / 4, 0)] {
        let mut other = right;
        other[word] = value;
        if word == 0x30 / 4 {
            other[word + 1] = 0;
        }
        assert!(unsafe { Shape::of(at(&other)) }.is_none(), "word {word}");
    }
    let longer = [at(&blob) as u64, 0, 0, 0, at(&node) as u64];
    assert!(unsafe { Shape::of(at(&model(&longer, &blob, &ids))) }.is_none());
    let shared = [[3, u32::MAX], [0, 5]];
    assert!(unsafe { Shape::of(at(&model(&node, &blob, &shared))) }.is_none());
}

const PAGE: u64 = 0x10_0000;

struct View {
    _buffer: Box<[u64; 4]>,
    object: Box<[u64; 2]>,
}

impl View {
    fn new(address: u64, bytes: u64) -> Self {
        let buffer = Box::new([0, bytes / 4 | 4 << 32, 0, address]);
        let object = Box::new([0, at(&*buffer) as u64]);
        Self { _buffer: buffer, object }
    }

    fn from(&self, offset: u64) -> [u64; 3] {
        [at(&*self.object) as u64, 0, offset]
    }
}

/// As much of a title as is read here: its slots of weights, and jobs with their models and views.
struct Title {
    image: Vec<u64>,
    shared: View,
    weights: Vec<View>,
    blob: Box<[u64; 10]>,
    node: Box<[u64; 5]>,
    ids: Vec<Box<[[u32; 2]; 2]>>,
    models: Vec<Box<[u32; 56]>>,
    jobs: Vec<[u64; JOB_BYTES / 8]>,
}

const CHARACTER: ([u32; 4], u32) = ([318, 320, 30_924, 30_928], 2);
const OTHER_KIND: ([u32; 4], u32) = ([316, 320, 7_722, 7_744], 1);
const CODE: [u32; 3] = [1, 2, 3];

impl Title {
    fn new() -> Self {
        let blob = Box::new([0u64, 0, 12, at(&CODE) as u64, 0, 0, 0, 0, 0, 77]);
        let mut title = Self {
            image: vec![0; (RUNNING_ASYNC + 8) / 8],
            shared: View::new(PAGE, PAGE),
            weights: (0..4).map(|slot| View::new((10 + slot) * PAGE, 4096)).collect(),
            node: Box::new([at(&*blob) as u64, 0, 0, 0, 0]),
            blob,
            ids: Vec::new(),
            models: Vec::new(),
            jobs: Vec::new(),
        };
        (0..4).for_each(|slot| title.fill(slot, 0x7000 + slot as u64));
        title
    }

    fn base(&self) -> usize {
        self.image.as_ptr() as usize
    }

    fn fill(&mut self, slot: usize, asset: u64) {
        let place = (WEIGHT_SLOTS + slot * WEIGHT_SLOT_BYTES) / 8;
        self.image[place + 2] = asset;
        self.image[place + 3..place + 6].copy_from_slice(&self.weights[slot].from(0));
    }

    fn job(&mut self, (sizes, count): ([u32; 4], u32), weights: [u32; 2], input: u64, output: u64) {
        self.ids.push(Box::new([[u32::MAX; 2], weights]));
        let mut made = Box::new(model(&self.node, &self.blob, &self.ids[self.ids.len() - 1]));
        for (word, size) in [0x40, 0x44, 0x48, 0x4c].into_iter().zip(sizes) {
            made[word / 4] = size;
        }
        made[0x60 / 4] = count;
        let mut job = [0u64; JOB_BYTES / 8];
        job[0] = at(&*made) as u64;
        job[2..5].copy_from_slice(&self.shared.from(input));
        job[5..8].copy_from_slice(&self.shared.from(output));
        self.models.push(made);
        self.jobs.push(job);
    }

    fn taken(&self) -> Vec<usize> {
        let first = self.jobs.as_ptr() as usize;
        let taken = unsafe { take(self.base(), first, self.jobs.len(), |_, _| Ok(())) };
        taken.iter().map(|taken| (taken.place - first) / JOB_BYTES).collect()
    }

    fn asked_for(&self) -> usize {
        let (first, mut asked) = (self.jobs.as_ptr() as usize, 0);
        let find = |_: &Shape, _| {
            asked += 1;
            Err::<(), _>(Outcome::CopyAsked)
        };
        assert!(unsafe { take(self.base(), first, self.jobs.len(), find) }.is_empty());
        asked
    }

    fn resolved(&self, job: usize) -> Result<Key, Outcome> {
        unsafe { resolve(self.base(), at(&self.jobs[job]), |_, key| Ok(key)) }.map(|(key, _)| key)
    }
}

#[test]
fn jobs_packed_into_one_buffer_are_all_taken_beside_a_job_of_another_kind() {
    let mut title = Title::new();
    title.job(CHARACTER, [0, 1], 0x8_0000, 0);
    title.job(OTHER_KIND, [2, 0], 0x8_0140, 30_928);
    title.job(CHARACTER, [0, 1], 0x8_0280, 38_672);
    assert_eq!(title.taken(), [0, 2]);
    title.jobs.rotate_left(1);
    assert_eq!(title.taken(), [1, 2], "a job of another kind ahead of both");
}

#[test]
fn a_job_that_touches_an_earlier_job_is_left_in_its_place() {
    let far = 0x4_0000;
    for (name, input, output, first, second) in [
        ("both write the same bytes", 0x8_0280, 30_000, CHARACTER, CHARACTER),
        ("reads what the earlier one writes", 30_600, far, CHARACTER, CHARACTER),
        ("writes what the earlier one reads", 0x8_0280, 0x8_0000 - 30_000, CHARACTER, CHARACTER),
        ("writes over the output of a job of the title's", 0x8_0280, 7_000, OTHER_KIND, CHARACTER),
        ("reads the output of a job of the title's", 7_000, far, OTHER_KIND, CHARACTER),
        ("writes over the input of a job of the title's", 0x8_0280, 0x8_0000 - 30_000, OTHER_KIND, CHARACTER),
    ] {
        let mut title = Title::new();
        title.job(first, [2, 3], 0x8_0000, 0);
        title.job(second, [0, 1], input, output);
        title.job(CHARACTER, [0, 1], 0x8_0800, 0x9_0000);
        let earlier = usize::from(first == OTHER_KIND);
        assert_eq!(title.taken(), [0, 2][earlier..], "{name}");
    }
}

#[test]
fn a_job_that_writes_the_weights_of_one_of_the_titles_is_left_in_its_place() {
    let mut title = Title::new();
    title.weights[2] = View::new(PAGE + 0x100, 4096);
    title.fill(2, 0x7002);
    title.job(OTHER_KIND, [2, 0], 0x8_0000, 0x4_0000);
    title.job(CHARACTER, [0, 1], 0x8_0280, 0);
    assert!(title.taken().is_empty());
}

#[test]
fn a_model_is_asked_for_only_where_no_earlier_job_writes_its_tables() {
    for (name, table, earlier_weights, output, asked) in [
        ("writes the input step's table", 0, [2, 3], 0, 0),
        ("writes the matrices", 1, [2, 3], 0, 0),
        ("has buffers that cannot be told", 0, [64, 3], 0x4_0000, 0),
        ("touches neither table", 0, [2, 3], 0x4_0000, 1),
    ] {
        let mut title = Title::new();
        title.weights[table] = View::new(PAGE + 0x100, 4096);
        title.fill(table, 0x7000 + table as u64);
        title.job(OTHER_KIND, earlier_weights, 0x8_0000, output);
        title.job(CHARACTER, [0, 1], 0x8_0280, 0x5_0000);
        assert_eq!(title.asked_for(), asked, "an earlier job {name}");
        title.jobs.remove(0);
        assert_eq!(title.asked_for(), 1, "the next frame, after an earlier job that {name}");
    }
}

#[test]
fn nothing_is_taken_past_a_job_whose_buffers_cannot_be_told() {
    for (job, weights) in [(OTHER_KIND, 64), ((OTHER_KIND.0, WEIGHTS_A_JOB as u32 + 1), 2)] {
        let mut title = Title::new();
        title.job(CHARACTER, [0, 1], 0x8_0000, 0);
        title.job(job, [weights, 0], 0x8_0140, 0x4_0000);
        title.job(CHARACTER, [0, 1], 0x8_0280, 0x5_0000);
        assert_eq!(title.taken(), [0]);
    }
}

#[test]
fn a_job_the_title_passes_over_holds_nothing_back() {
    let mut title = Title::new();
    for _ in 0..4 {
        title.job(CHARACTER, [0, 1], 0x8_0000, 0);
    }
    title.jobs[0][0] = 0;
    title.jobs[1][STARTED / 8] = 1 << 32;
    title.jobs[2][0x28 / 8] = 0;
    let outcomes = [0, 1, 2, 3].map(|job| unsafe { passed_over(at(&title.jobs[job])) });
    assert_eq!(outcomes, [Some(Outcome::NoModel), Some(Outcome::AlreadyStarted), Some(Outcome::MissingViews), None]);
    assert_eq!(title.taken(), [3]);
}

#[test]
fn a_weight_number_outside_the_table_is_refused_before_its_slot_is_read() {
    for ids in [[0, u32::MAX], [0, 64], [u32::MAX, 1], [64, 1]] {
        let mut title = Title::new();
        title.job(CHARACTER, ids, 0x8_0000, 0);
        assert_eq!(title.resolved(0), Err(Outcome::WeightIdOutOfRange), "{ids:?}");
    }
}

#[test]
fn an_empty_weight_slot_is_refused_and_a_filled_one_is_named_by_its_asset() {
    let mut title = Title::new();
    title.job(CHARACTER, [0, 1], 0x8_0000, 0);
    let key = title.resolved(0).unwrap();
    assert_eq!(key.slots, [Slot { index: 0, asset: 0x7000 }, Slot { index: 1, asset: 0x7001 }]);
    assert_eq!((key.table.address, key.weights.address, key.identity), (10 * PAGE, 11 * PAGE, 77));
    title.fill(1, 0);
    assert_eq!(title.resolved(0), Err(Outcome::MissingViews));
    title.fill(1, 0x7009);
    assert_eq!(title.resolved(0), Ok(Key { slots: [key.slots[0], Slot { index: 1, asset: 0x7009 }], ..key }));
}

#[test]
fn thirty_two_jobs_are_taken_and_no_more() {
    let mut title = Title::new();
    title.shared = View::new(PAGE, 64 * PAGE);
    for job in 0..34 {
        title.job(CHARACTER, [0, 1], (32 + job) * 0x4000, (128 + job) * 0x1_0000);
    }
    // Weights elsewhere than the outputs.
    (0..4).for_each(|slot| title.weights[slot] = View::new((200 + slot as u64) * PAGE, 4096));
    (0..4).for_each(|slot| title.fill(slot, 0x7000 + slot as u64));
    assert_eq!(title.taken(), (0..JOBS).collect::<Vec<_>>());
}

// A whole frame, with the title's functions and the GPU's side made up: what is called, in which order.

const LIST_HERE: usize = 0x1157;

thread_local! {
    static CALLED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// How many jobs the title starts before it refuses one, and the frame's jobs.
    static STARTS: Cell<usize> = const { Cell::new(usize::MAX) };
}

fn say(what: impl Into<String>) {
    CALLED.with_borrow_mut(|called| called.push(what.into()));
}

fn called() -> Vec<String> {
    CALLED.take()
}

unsafe extern "system" fn title_graph(asynchronous: u8) {
    say(format!("title {asynchronous}"));
}
unsafe extern "system" fn title_ready(_holder: usize) {
    say("ready");
}
unsafe extern "system" fn title_new_list(holder: usize) {
    say("new list");
    unsafe { write(holder + LIST - LIST_HOLDER, LIST_HERE) };
}
unsafe extern "system" fn title_commands(context: usize) -> usize {
    context + 1
}
unsafe extern "system" fn title_views(_context: usize, _banks: *const usize, _transitions: usize) {
    say("views");
}
unsafe extern "system" fn title_start(_commands: usize, job: usize, _scratch: *mut u32, _small: *mut u32) -> u8 {
    let left = STARTS.get();
    say(if left == 0 { "start refused" } else { "start" });
    STARTS.set(left.saturating_sub(1));
    if left != 0 {
        unsafe { write(job + STARTED, 1u8) };
    }
    u8::from(left != 0)
}
unsafe extern "system" fn title_changed(_context: usize) {
    say("changed");
}

const CALLS: Calls = Calls {
    graph: title_graph,
    ready: title_ready,
    new_list: title_new_list,
    commands: title_commands,
    views: title_views,
    start: title_start,
    changed: title_changed,
};

/// What the GPU's side answers.
struct Side {
    way: fn(usize) -> Way<usize>,
    asked: Cell<usize>,
    takes: bool,
    prepares: bool,
    records: bool,
    looks: bool,
}

const WILLING: Side = Side { way: Way::Ours, asked: Cell::new(0), takes: true, prepares: true, records: true, looks: true };

impl Gpu for Side {
    type State = usize;
    type Prepared = usize;
    fn keep_live(&self, asset: impl Fn(u32) -> u64) -> bool {
        assert_eq!(asset(1), 0x7001);
        self.looks
    }
    unsafe fn takes(&self, list: usize) -> bool {
        assert_eq!(list, LIST_HERE);
        self.takes
    }
    fn find(&self, _key: &Key) -> Way<usize> {
        let job = self.asked.replace(self.asked.get() + 1);
        (self.way)(job)
    }
    unsafe fn first_sight(&self, _list: usize, model: Model) -> Outcome {
        assert_eq!((model.inputs, model.outputs), (159, 15_462));
        say("copy");
        Outcome::CopyAsked
    }
    unsafe fn prepare(&self, _list: usize, jobs: &[(usize, Job)]) -> Result<usize, Outcome> {
        say(format!("prepare {}", jobs.len()));
        self.prepares.then_some(jobs.len()).ok_or(Outcome::NotMapped)
    }
    unsafe fn record(&self, _list: usize, prepared: usize) -> bool {
        say(format!("record {prepared}"));
        self.records
    }
    unsafe fn record_check(&self, _list: usize, jobs: &[(usize, Job)]) -> bool {
        say(format!("check {:?}", jobs.iter().map(|(state, _)| *state).collect::<Vec<_>>()));
        true
    }
}

struct Frame {
    title: Title,
    context: Vec<u64>,
}

impl Frame {
    /// `jobs` characters and `others` jobs of another kind, in the bank that isn't being filled.
    fn new(jobs: usize, others: usize) -> Self {
        let mut title = Title::new();
        for job in 0..jobs as u64 {
            title.job(CHARACTER, [0, 1], 0x8_0000 + job * 0x140, job * 0x8000);
        }
        for job in 0..others as u64 {
            title.job(OTHER_KIND, [2, 0], 0x9_0000 + job * 0x140, 0xa_0000 + job * 0x2000);
        }
        let first = (JOB_BANKS + JOB_BANK_BYTES) / 8;
        for (at, job) in title.jobs.iter().enumerate() {
            title.image[first + at * JOB_BYTES / 8..][..JOB_BYTES / 8].copy_from_slice(job);
        }
        let count = title.jobs.len() as u32;
        // The writer has bank 0, so bank 1 runs.
        unsafe {
            write(title.image.as_mut_ptr() as usize + JOB_COUNTS + 4, count);
            write(title.image.as_mut_ptr() as usize + RUNNING_ASYNC, 9u8);
        }
        let mut context = vec![0u64; 0x1_3000 / 8];
        unsafe { write(context.as_mut_ptr() as usize + CONTEXT_KIND, 1u8) };
        called();
        STARTS.set(usize::MAX);
        Self { title, context }
    }

    fn run(&mut self, gpu: &Side) -> Vec<String> {
        self.run_as(gpu, 0)
    }

    fn run_as(&mut self, gpu: &Side, asynchronous: u8) -> Vec<String> {
        let (base, context) = (self.title.image.as_mut_ptr() as usize, self.context.as_mut_ptr() as usize);
        unsafe { run(gpu, base, context, &CALLS, asynchronous) };
        called()
    }

    /// Which jobs the title counts as started.
    fn started(&self) -> Vec<bool> {
        let first = self.title.base() + JOB_BANKS + JOB_BANK_BYTES;
        (0..self.title.jobs.len()).map(|job| unsafe { read::<u8>(first + job * JOB_BYTES + STARTED) } != 0).collect()
    }

    fn running(&self) -> (u32, u32, u8) {
        let base = self.title.base();
        unsafe { (read(base + RUNNING_BANK), read(base + RUNNING_COUNT), read(base + RUNNING_ASYNC)) }
    }
}

#[test]
fn ours_alone_stands_in_for_the_titles_function() {
    let mut frame = Frame::new(2, 0);
    let order = ["ready", "new list", "prepare 2", "views", "start", "start", "ready", "record 2", "changed"];
    assert_eq!(frame.run(&WILLING), order);
    assert_eq!(frame.running(), (1, 2, 0));
    assert_eq!(frame.started(), [true, true]);
}

#[test]
fn jobs_that_are_not_ours_run_the_titles_way_after_ours() {
    let mut frame = Frame::new(1, 2);
    let order = ["ready", "new list", "prepare 1", "views", "start", "ready", "record 1", "changed", "title 0"];
    assert_eq!(frame.run(&WILLING), order);
    assert_eq!(frame.started(), [true, false, false]);
}

#[test]
fn a_frame_with_a_comparison_runs_the_titles_way_and_ours_beside_it() {
    let mut frame = Frame::new(3, 1);
    let side = Side { way: |job| if job == 1 { Way::Check(job) } else { Way::Ours(job) }, ..WILLING };
    assert_eq!(frame.run(&side), ["title 0", "ready", "new list", "check [1]"]);
    assert_eq!(frame.started(), [false; 4], "every job is left to the title");
}

#[test]
fn a_new_model_is_copied_before_the_title_runs() {
    let mut frame = Frame::new(1, 0);
    assert_eq!(frame.run(&Side { way: |_| Way::Unknown, ..WILLING }), ["ready", "new list", "copy", "title 0"]);
    let waiting = Side { way: |_| Way::Title(Outcome::PlanWaits), ..WILLING };
    assert_eq!(frame.run(&waiting), ["title 0"]);
}

#[test]
fn whatever_fails_the_title_runs_with_its_jobs_as_they_were() {
    let ours = || Frame::new(2, 0);
    let untouched = (0, 0, 9);

    let mut frame = ours();
    assert_eq!(frame.run(&Side { takes: false, ..WILLING }), ["ready", "new list", "title 0"]);
    assert_eq!((frame.started(), frame.running()), (vec![false; 2], untouched));

    let mut frame = ours();
    assert_eq!(frame.run(&Side { prepares: false, ..WILLING }), ["ready", "new list", "prepare 2", "title 0"]);
    assert_eq!((frame.started(), frame.running()), (vec![false; 2], untouched));

    let mut frame = ours();
    let order = ["ready", "new list", "prepare 2", "views", "start", "start", "ready", "record 2", "title 0"];
    assert_eq!(frame.run(&Side { records: false, ..WILLING }), order);
    assert_eq!(frame.started(), [false; 2]);

    let mut frame = ours();
    STARTS.set(1);
    assert_eq!(frame.run(&WILLING), ["ready", "new list", "prepare 2", "views", "start", "start refused", "title 0"]);
    assert_eq!(frame.started(), [false; 2]);
}

#[test]
fn what_is_not_the_usual_frame_is_the_titles_at_once() {
    assert_eq!(Frame::new(2, 0).run_as(&WILLING, 1), ["title 1"]);
    assert_eq!(Frame::new(0, 0).run(&WILLING), ["title 0"]);
    assert_eq!(Frame::new(2, 0).run(&Side { looks: false, ..WILLING }), ["title 0"]);
    let mut frame = Frame::new(2, 0);
    unsafe { write(frame.context.as_mut_ptr() as usize + CONTEXT_KIND, 3u8) };
    assert_eq!(frame.run(&WILLING), ["title 0"]);
    let mut frame = Frame::new(2, 0);
    unsafe { write(frame.title.image.as_mut_ptr() as usize + JOB_WRITER, 7u32) };
    assert_eq!(frame.run(&WILLING), ["title 0"]);
    let mut frame = Frame::new(2, 0);
    unsafe { write(frame.title.image.as_mut_ptr() as usize + JOB_COUNTS + 4, 100_000u32) };
    assert_eq!(frame.run(&WILLING), ["title 0"]);
}
