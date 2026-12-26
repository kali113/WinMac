//! Fewer meetings of the two halves around LDS (`lower::lds_waits`, `Options::lds_waits`). The outcomes are compared
//! on a model of two host waves that run in any order between their barriers.

use std::collections::BTreeSet;

use super::halves_local_tests::native;
use super::lower::{self, HalvesLocal, Mac, lds_waits};
use crate::{io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;
const READ: [u32; 2] = [0xD8D8_0000, 0x0400_0000]; // ds_read_b32 v4, v0
const STORE: [u32; 2] = [0xD834_0000, 0x0000_0300]; // ds_write_b32 v0, v3
const ADD: [u32; 2] = [0xD800_0000, 0x0000_0300]; // ds_add_u32 v0, v3
const SUB: [u32; 2] = [0xD804_0000, 0x0000_0300]; // ds_sub_u32 v0, v3
const OR: [u32; 2] = [0xD828_0000, 0x0000_0300]; // ds_or_b32 v0, v3
const ADD_RETURNS: [u32; 2] = [0xD880_0000, 0x0500_0300]; // ds_add_rtn_u32 v5, v0, v3
const ALL: [[u32; 2]; 6] = [READ, STORE, ADD, SUB, OR, ADD_RETURNS];
const BARRIER: u32 = 0xBF8A_0000;

type At = std::collections::BTreeSet<(usize, usize)>;

fn built(words: &[u32]) -> (ir::Program, structure::Structured) {
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let p = ir::build(&code, true, 16).unwrap();
    let st = structure::structure(&p).unwrap();
    (p, st)
}

/// A line of `accesses`.
fn line(accesses: &[[u32; 2]]) -> Vec<u32> {
    [accesses.as_flattened(), &[S_ENDPGM]].concat()
}

/// `before`, a loop of three rounds around `body`, `after`, one block each.
fn looped(before: &[[u32; 2]], body: &[u32], after: &[[u32; 2]]) -> Vec<u32> {
    let mut words = before.as_flattened().to_vec();
    words.push(0xBE80_0380); // s_mov_b32 s0, 0
    words.extend(body);
    words.push(0x8000_8100); // s_add_u32 s0, s0, 1
    words.push(0xBF0A_8300); // s_cmp_lt_u32 s0, 3
    words.push(0xBF85_0000 | u32::from(-(body.len() as i16 + 3) as u16)); // s_cbranch_scc1 body
    words.extend(after.as_flattened());
    words.push(S_ENDPGM);
    words
}

/// The barriers a program gets without the switch, and with it.
fn barriers(p: &ir::Program, st: &structure::Structured) -> (At, At) {
    let step = lower::barriers::in_step(p, st);
    let had = lower::barriers::split_wave_barriers(p, st).expect("ordered");
    let new = lds_waits::search(p, &step, &had).unwrap_or_else(|| had.clone());
    (had.into_iter().collect(), new.into_iter().collect())
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Do(&'static str, usize),
    Meet,
}

/// What a half runs in order, every loop three rounds.
fn trace(p: &ir::Program, at: &At) -> Vec<Step> {
    let (mut out, mut b, mut rounds) = (Vec::new(), 0, 0);
    loop {
        let insts = &p.blocks[b].insts;
        for i in 0..=insts.len() {
            let name = insts.get(i).map_or("", |inst| inst.name());
            if at.contains(&(b, i)) || name == "s_barrier" {
                out.push(Step::Meet);
            }
            if name.starts_with("ds_") {
                out.push(Step::Do(name, b * 100 + i));
            }
        }
        b = match p.blocks[b].exit.successors()[..] {
            [] => return out,
            [next] => next,
            [x, y, ..] => {
                rounds += 1;
                if rounds < 3 { x.min(y) } else { x.max(y) }
            }
        };
    }
}

fn meetings(p: &ir::Program, at: &At) -> usize {
    trace(p, at).iter().filter(|s| matches!(s, Step::Meet)).count()
}

/// The dword all accesses share, and what each half's reads and returning atomics took.
type State = (u32, [Vec<u32>; 2]);

fn run((word, taken): &mut State, half: usize, name: &str, at: usize) {
    let own = half as u32 + 1;
    match name {
        "ds_read_b32" => taken[half].push(*word),
        "ds_write_b32" => *word = 1000 * own + at as u32,
        "ds_add_u32" => *word = word.wrapping_add(own),
        "ds_sub_u32" => *word = word.wrapping_sub(10 * own),
        "ds_or_b32" => *word |= own << 16,
        "ds_add_rtn_u32" => {
            taken[half].push(*word);
            *word = word.wrapping_add(own);
        }
        _ => unreachable!("{name}"),
    }
}

/// All that the two halves may compute.
fn outcomes(trace: &[Step]) -> BTreeSet<State> {
    let mut states = BTreeSet::from([(77, [Vec::new(), Vec::new()])]);
    for stretch in trace.split(|s| matches!(s, Step::Meet)) {
        let mut open: Vec<(State, [usize; 2])> = states.into_iter().map(|s| (s, [0, 0])).collect();
        let (mut seen, mut done) = (BTreeSet::new(), BTreeSet::new());
        while let Some((state, at)) = open.pop() {
            if at == [stretch.len(); 2] {
                done.insert(state);
                continue;
            }
            for half in 0..2 {
                if let Some(&Step::Do(name, site)) = stretch.get(at[half]) {
                    let (mut state, mut at) = (state.clone(), at);
                    run(&mut state, half, name, site);
                    at[half] += 1;
                    if seen.insert((state.clone(), at)) {
                        open.push((state, at));
                    }
                }
            }
        }
        states = done;
    }
    states
}

fn sequences(longest: usize) -> Vec<Vec<[u32; 2]>> {
    let mut all: Vec<Vec<[u32; 2]>> = vec![Vec::new()];
    let mut from = 0;
    for _ in 0..longest {
        let to = all.len();
        for i in from..to {
            all.extend(ALL.map(|a| [&all[i][..], &[a]].concat()));
        }
        from = to;
    }
    all
}

/// Nothing comes out that could not come out before, and no program meets more often.
fn no_worse(words: &[u32]) -> (usize, usize) {
    let (p, st) = built(words);
    let (had, new) = barriers(&p, &st);
    let (before, after) = (meetings(&p, &had), meetings(&p, &new));
    assert!(after <= before, "{:?} for {:?}", trace(&p, &new), trace(&p, &had));
    if new != had {
        let (now, then) = (outcomes(&trace(&p, &new)), outcomes(&trace(&p, &had)));
        assert!(now.is_subset(&then), "{:?} for {:?}", trace(&p, &new), trace(&p, &had));
    }
    (before, after)
}

#[test]
fn a_line_of_accesses_computes_what_it_did() {
    let (mut before, mut after) = (0, 0);
    for accesses in sequences(5) {
        let (b, a) = no_worse(&line(&accesses));
        (before, after) = (before + b, after + a);
    }
    assert!(after < before);
}

#[test]
fn a_loop_computes_what_it_did() {
    let short = sequences(1);
    for body in sequences(2) {
        for (before, after) in short.iter().flat_map(|b| short.iter().map(move |a| (b, a))) {
            no_worse(&looped(before, body.as_flattened(), after));
        }
    }
}

/// Counters cleared, counted in a loop and added up behind it: two meetings, where there were three and one more for
/// every count.
#[test]
fn counting_takes_two_meetings() {
    let (p, st) = built(&looped(&[STORE, STORE], [ADD, SUB, ADD].as_flattened(), &[READ, READ]));
    let (had, new) = barriers(&p, &st);
    assert_eq!((meetings(&p, &had), meetings(&p, &new)), (10, 2));
    // Two operations, or one that hands the old count back, keep theirs.
    for body in [[ADD, OR], [ADD_RETURNS, ADD]] {
        let (p, st) = built(&looped(&[STORE], body.as_flattened(), &[READ]));
        let (had, new) = barriers(&p, &st);
        assert_eq!(meetings(&p, &new), meetings(&p, &had));
    }
}

/// The program's own barrier counts: no second one beside it.
#[test]
fn the_programs_own_barriers_are_met_too() {
    let words = [&STORE[..], &[BARRIER], &ADD, &ADD, &[BARRIER], &READ, &[S_ENDPGM]].concat();
    let (p, st) = built(&words);
    let (had, new) = barriers(&p, &st);
    assert_eq!((had.len(), new.len()), (1, 0));
}

/// Counts under a branch only some lanes take, in a loop: no barrier can go beside them, and none is needed in the
/// rounds. What the branch reads or stores otherwise keeps the barrier ahead of it.
#[test]
fn counts_under_a_branch_need_no_meeting_in_the_rounds() {
    let under = |access: [u32; 2]| {
        let mut body = vec![
            0xBE82_047E,   // s_mov_b64 s[2:3], exec
            0x7DA4_0080,   // v_cmpx_eq_u32 exec, 0, v0
            0xBF88_0002,   // s_cbranch_execz over the access
        ];
        body.extend(access);
        body.push(0xBEFE_0402); // s_mov_b64 exec, s[2:3]
        looped(&[STORE], &body, &[READ])
    };
    let (p, st) = built(&under(ADD));
    let step = lower::barriers::in_step(&p, &st);
    let had = lower::barriers::split_wave_barriers(&p, &st).expect("ordered");
    let new = lds_waits::search(&p, &step, &had).expect("fewer");
    let depth_one: Vec<usize> = (0..p.blocks.len()).filter(|&b| p.blocks[b].insts.iter().any(|i| i.name() == "s_add_u32")).collect();
    assert!(new.len() == 2 && new.iter().all(|at| step[at.0] && !depth_one.contains(&at.0)), "{new:?} for {had:?}");
    // A returning atomic there: the coarse rule finds no order, and this is not asked.
    let (p, st) = built(&under(ADD_RETURNS));
    if let Some(had) = lower::barriers::split_wave_barriers(&p, &st) {
        assert!(lds_waits::search(&p, &lower::barriers::in_step(&p, &st), &had).is_none());
    }
}

/// `words` lowered for a host of 32-lane waves, as a group of one row of 64 threads: its barriers for the halves.
fn lowered(words: &[u32], lds_waits: bool) -> usize {
    let native = native(words, 64, 512);
    let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
    let st = structure::structure(&p).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let io = io::raise(&p, &native).unwrap();
    lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
        view_marks: false,
        atomic_locks: false,
        atomic_lock_rounds: false,
        atomic_umax: false,
        bias_as_gradients: false,
        narrow_waves: true,
        halves_local: HalvesLocal::default(),
        mac: Mac { lds_waits, ..Mac::default() },
        host_wave32: true,
    })
    .expect("lower")
    .split_barriers
}

#[test]
fn only_the_switch_changes_a_translation() {
    let words = line(&[STORE, ADD, ADD, ADD, READ]);
    assert_eq!((lowered(&words, false), lowered(&words, true)), (4, 2));
    let plain = line(&[STORE, READ, STORE]);
    assert_eq!((lowered(&plain, false), lowered(&plain, true)), (2, 2));
}
