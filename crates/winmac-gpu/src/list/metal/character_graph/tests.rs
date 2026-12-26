use super::*;
use crate::character_graph::example::{Character, INPUTS, OUTPUTS, Random};
use crate::character_graph::{
    Key, Model, Slot, Way, find, first_sight, prepare, record as put, record_check as compare_with, takes as is_ours,
};
use crate::object::S_OK;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const DIRECT: u32 = 0;
const COMPUTE: u32 = 2;

fn list(kind: u32) -> This {
    let (mut allocator, mut list) = (std::ptr::null(), std::ptr::null());
    assert_eq!(crate::list::create_allocator(std::ptr::null(), kind, &crate::list::ALLOCATOR_IIDS[0], &mut allocator), S_OK);
    assert_eq!(
        crate::list::create_list(std::ptr::null(), 0, kind, allocator, std::ptr::null(), &crate::list::LIST_IIDS[0], &mut list),
        S_OK
    );
    list
}

/// Runs what `list` holds so far, and tells it so, as the queue does.
fn run(list: This) {
    let m = crate::metal::metal().expect("bridge");
    with(list, |r| {
        r.end_pass();
        let mut segment = std::mem::take(&mut r.current);
        let serial = m.submit(&mut segment.stream).expect("submit");
        assert!(m.wait(serial, Duration::from_secs(5)) >= serial);
        segment.finish_downloads();
    });
}

/// Committed memory, known as the title's.
struct Memory(*mut u8);

const WEIGHTS: usize = 0x1_0100;
const INPUT: usize = 0x100_0040;
const OUTPUT: usize = 0x101_0010;
const MEMORY: usize = 0x120_0000;

impl Memory {
    fn new() -> Self {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        // SAFETY: a plain allocation of fresh pages.
        let at = unsafe { VirtualAlloc(std::ptr::null(), MEMORY, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }.cast::<u8>();
        assert!(!at.is_null());
        crate::metal::memory::wrap(at as usize, MEMORY);
        Self(at)
    }

    fn put(&self, at: usize, bytes: &[u8]) {
        assert!(at + bytes.len() <= MEMORY);
        // SAFETY: inside the committed pages; the GPU is idle.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.0.add(at), bytes.len()) };
    }

    fn halves(&self, at: usize, count: usize) -> Vec<u16> {
        // SAFETY: as above.
        unsafe { std::slice::from_raw_parts(self.0.add(at).cast::<u16>(), count) }.to_vec()
    }

    fn range(&self, at: usize, bytes: usize) -> Range {
        Range { address: self.0 as u64 + at as u64, bytes: bytes as u64 }
    }
}

fn bytes(halves: &[u16]) -> Vec<u8> {
    halves.iter().flat_map(|h| h.to_le_bytes()).collect()
}

struct Made {
    memory: Memory,
    character: Character,
    inputs: Vec<u16>,
    right: Vec<u16>,
    key: Key,
}

impl Made {
    fn new(size: usize, identity: u64) -> Self {
        let mut random = Random(0x1000 + identity);
        let character = Character::new(size, &mut random);
        let inputs = Character::inputs(&mut random);
        let right = character.follow(&inputs);
        let memory = Memory::new();
        let table = character.table();
        assert!(table.len() < WEIGHTS && character.weights.len() < INPUT - WEIGHTS);
        memory.put(0, &table);
        memory.put(WEIGHTS, &character.weights);
        memory.put(INPUT, &bytes(&inputs));
        let slots = [0, 1].map(|index| Slot { index, asset: 0x7000 + identity });
        let table = memory.range(0, table.len().next_multiple_of(4));
        let key = Key { identity, slots, weights: memory.range(WEIGHTS, character.weights.len()), table };
        Self { memory, character, inputs, right, key }
    }

    fn model(&self) -> Model {
        Model {
            key: self.key,
            features: self.character.features(),
            program: self.character.program().to_vec(),
            scratch_halves: self.character.scratch_halves(),
            inputs: INPUTS as u32,
            outputs: OUTPUTS,
        }
    }

    fn job(&self) -> Job {
        Job { key: self.key, input: self.memory.range(INPUT, 4096), output: self.memory.range(OUTPUT, OUTPUTS as usize * 2 + 64) }
    }

    fn output(&self) -> Vec<u16> {
        self.memory.halves(OUTPUT, OUTPUTS as usize)
    }

    /// Asks until the model's plan is made.
    fn asked(&self) -> Way<State> {
        let start = Instant::now();
        loop {
            match find(&self.key) {
                Way::Title(Outcome::PlanWaits) if start.elapsed() < Duration::from_secs(20) => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                way => return way,
            }
        }
    }

    /// One frame with a comparison, the title's own steps giving `title`.
    fn compared(&self, list: This, title: &[u16]) {
        let Way::Check(state) = self.asked() else { panic!("no comparison was asked for") };
        self.memory.put(OUTPUT, &bytes(title));
        // SAFETY: an open list of this thread.
        assert!(unsafe { compare_with(list as usize, &[(state, self.job())]) });
        assert!(matches!(find(&self.key), Way::Title(Outcome::CheckWaits)));
        assert_eq!(self.output(), title, "nothing ran yet");
        run(list);
        assert_eq!(self.output(), title, "the title's own output stands");
    }
}

/// The bridge, for one test at a time: a model asked for by two at once is the title's.
fn bridge(name: &str) -> Option<MutexGuard<'static, ()>> {
    static ONE: Mutex<()> = Mutex::new(());
    let there = crate::metal::metal().is_some() && crate::metal::on();
    if !there {
        println!("SKIPPED {name}: no Metal bridge (WINMAC_GPU=metal, WINMAC_METAL_DLL, WINEDLLPATH)");
    }
    there.then(|| ONE.lock().unwrap_or_else(|e| e.into_inner()))
}

#[test]
fn only_direct_metal_lists_are_taken() {
    let Some(_one) = bridge("only_direct_metal_lists_are_taken") else { return };
    // SAFETY: null, and two lists just made.
    unsafe {
        assert!(!is_ours(0));
        assert!(is_ours(list(DIRECT) as usize));
        assert!(!is_ours(list(COMPUTE) as usize));
    }
}

/// From the first sight to ours alone, on the GPU: the tables' copy, the plan, three comparisons, then the title's memory
/// written by ours.
#[test]
fn a_character_goes_from_first_sight_to_ours_alone() {
    let Some(_one) = bridge("a_character_goes_from_first_sight_to_ours_alone") else { return };
    for (size, identity) in [(0, 101), (1, 102)] {
        let made = Made::new(size, identity);
        let list = list(DIRECT);
        assert!(matches!(find(&made.key), Way::Unknown));
        // SAFETY: an open list of this thread, here and below.
        assert_eq!(unsafe { first_sight(list as usize, made.model()) }, Outcome::CopyAsked);
        assert!(matches!(find(&made.key), Way::Title(Outcome::CopyWaits)));
        run(list);
        for _ in 0..crate::character_graph::GOOD_NEEDED {
            made.compared(list, &made.right);
        }
        let Way::Ours(state) = made.asked() else { panic!("three good comparisons") };
        made.memory.put(OUTPUT, &vec![0xa5; OUTPUTS as usize * 2 + 64]);
        let prepared = unsafe { prepare(list as usize, &[(state, made.job())]) }.ok().expect("prepared");
        assert!(unsafe { put(list as usize, prepared) });
        run(list);
        assert!(made.output() == made.right, "ours is the steps followed in turn");
        assert_eq!(made.memory.halves(OUTPUT + OUTPUTS as usize * 2, 32), [0xa5a5; 32], "nothing past the end");
        assert_eq!(made.memory.halves(INPUT, made.inputs.len()), made.inputs);
    }
}

#[test]
fn a_comparison_that_fails_leaves_the_titles_way() {
    let Some(_one) = bridge("a_comparison_that_fails_leaves_the_titles_way") else { return };
    let made = Made::new(0, 103);
    let list = list(DIRECT);
    // SAFETY: an open list of this thread.
    assert_eq!(unsafe { first_sight(list as usize, made.model()) }, Outcome::CopyAsked);
    run(list);
    made.compared(list, &made.right);
    let mut wrong = made.right.clone();
    wrong[7_000] ^= 0x4000;
    made.compared(list, &wrong);
    assert!(matches!(find(&made.key), Way::Title(Outcome::CheckGap)));
}

#[test]
fn a_list_thrown_away_before_it_ran_answers_nothing() {
    let Some(_one) = bridge("a_list_thrown_away_before_it_ran_answers_nothing") else { return };
    let made = Made::new(1, 104);
    let list = list(DIRECT);
    let thrown_away = || with(list, |r| drop(std::mem::take(&mut r.current)));
    // SAFETY: an open list of this thread, here and below.
    assert_eq!(unsafe { first_sight(list as usize, made.model()) }, Outcome::CopyAsked);
    thrown_away();
    assert!(matches!(find(&made.key), Way::Unknown), "the copy is asked for again");
    assert_eq!(unsafe { first_sight(list as usize, made.model()) }, Outcome::CopyAsked);
    run(list);
    let Way::Check(state) = made.asked() else { panic!() };
    assert!(unsafe { compare_with(list as usize, &[(state, made.job())]) });
    thrown_away();
    assert!(matches!(find(&made.key), Way::Check(_)), "the comparison is asked for again");
}

#[test]
fn memory_the_gpu_does_not_have_is_refused_before_anything_is_recorded() {
    let Some(_one) = bridge("memory_the_gpu_does_not_have_is_refused_before_anything_is_recorded") else { return };
    let made = Made::new(0, 105);
    let list = list(DIRECT);
    // SAFETY: an open list of this thread, here and below.
    assert_eq!(unsafe { first_sight(list as usize, made.model()) }, Outcome::CopyAsked);
    run(list);
    let Way::Check(state) = made.asked() else { panic!() };
    let nowhere = Job { output: Range { address: 0x7f00_0000_0000, bytes: 1 << 20 }, ..made.job() };
    let short = Job { output: made.memory.range(MEMORY - 0x1000, 1 << 20), ..made.job() };
    for job in [nowhere, short] {
        assert_eq!(unsafe { prepare(list as usize, &[(state.clone(), job)]) }.err(), Some(Outcome::NotMapped));
        assert!(!unsafe { compare_with(list as usize, &[(state.clone(), job)]) });
    }
    with(list, |r| assert!(r.current.stream.is_empty()));
}
