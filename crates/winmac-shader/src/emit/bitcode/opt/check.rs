//! Mac, tests only: checks of the clean-up passes ([`super`]) on whole
//! translated programs (the recorded game containers, `capture_scan`'s
//! `shader_clean_scan`), not only on the made-up programs of its own tests.
//!
//! - [`ssa`]: every value a reached block reads is defined where it
//!   dominates the read (a join's value: at the end of the block it comes
//!   from), and every join has a value for each edge into its block.
//! - [`run`]: the module run by a small interpreter on made-up inputs. Pure
//!   calls give a hash of their arguments; reads of memory and wave
//!   operations a hash of their arguments and of the writes (and, for wave
//!   operations, the blocks) since the start; groupshared memory is kept
//!   exactly. What it does is the list of its effects in order (stores,
//!   atomics, calls with an effect, with their operands' values) and how it
//!   ended. The passes must leave that list as it was for every input.
//!
//! [`Shader::finish`](crate::emit::shader) runs both before and after the
//! passes when [`arm`] asked for it, and keeps the result for [`take`].
//!
//! One thread is not enough for [`MEET`](super::MEET): what goes there is what
//! a thread does for the others. [`before`] runs it first, as `optimise`
//! does; [`super::group`] then compares what whole thread groups do before
//! and after all passes, and [`run`] what the other passes changed.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use super::super::{Bin, Cast, Const, Inst, Op, Term, Ty, TypeDef, V, for_each_operand, pred};
use super::group::{Did, Group, differs};
use super::{Effect, LANES, MEET, Module, RANGE, Tree, mask, signed};

/// The blocks run before [`run`] stops a program (loops whose count comes
/// from made-up values run long).
const MAX_BLOCKS: u32 = 4000;

/// Made-up inputs a program is run on.
pub(crate) const SEEDS: [u64; 3] = [1, 0x9E37_79B9_7F4A_7C15, 0xDEAD_BEEF_0BAD_F00D];

/// A seed bit: values read are mostly small.
pub(in crate::emit::bitcode) const SMALL: u64 = 1 << 63;
pub(in crate::emit::bitcode) fn small(seed: u64, x: u64) -> u64 {
    if seed & SMALL == 0 || SEEDS.contains(&seed) {
        return x;
    }
    match x >> 60 {
        0..=5 => 0,
        6..=8 => x >> 20 & 1,
        9..=11 => x >> 20 & 7,
        12 => 0x3F80_0000,
        13 => 0xFFFF_FFFF,
        _ => x,
    }
}
fn ext16(x: u64) -> f32 {
    let (s, e, m) = (((x as u32) & 0x8000) << 16, x as u32 >> 10 & 31, x as u32 & 0x3FF);
    if e == 31 {
        return f32::from_bits(s | 0x7F80_0000 | m << 13);
    }
    let v = if e == 0 { m as f32 / 16_777_216.0 } else { f32::from_bits((e + 112) << 23 | m << 13) };
    if s != 0 { -v } else { v }
}
fn rne16(x: f32) -> u16 {
    let b = x.to_bits();
    let s = (b >> 16 & 0x8000) as u16;
    let a = b & 0x7FFF_FFFF;
    if a > 0x7F80_0000 {
        return s | 0x7C00 | (b >> 13 & 0x3FF) as u16;
    }
    if a >= 0x4780_0000 {
        return s | 0x7C00;
    }
    let v = f32::from_bits(a);
    if a < 0x3880_0000 {
        let q = (v as f64 * 16_777_216.0).round_ties_even() as u16;
        return s | q;
    }
    let m = a - 0x3800_0000;
    let mut q = m >> 13;
    let rest = m & 0x1FFF;
    if rest > 0x1000 || rest == 0x1000 && q & 1 != 0 {
        q += 1;
    }
    s | q as u16
}

/// What [`Shader::finish`](crate::emit::shader) found for one module.
#[derive(Debug, Clone, Default)]
pub(crate) struct Report {
    /// Written blocks, instructions (joins included) and conditional
    /// branches, without and with the passes (`Module::written_shape`).
    pub before: (usize, usize, usize),
    pub after: (usize, usize, usize),
    /// The bitcode's bytes without the passes.
    pub bytes_before: usize,
    /// [`ssa`] of the module without and with the passes.
    pub ssa_before: Option<String>,
    pub ssa_after: Option<String>,
    /// The first input whose effects differ, and how (`None`: the same for
    /// every input of [`SEEDS`]).
    pub differs: Option<String>,
    /// Whether some run stopped at [`MAX_BLOCKS`] (the effects then compare
    /// up to there).
    pub cut: bool,
    /// The bitcode's length and hash, to find the report of a container.
    pub bitcode: (usize, u64),
    /// The buffer stores the first input's run made.
    pub stores: usize,
}

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static REPORTS: RefCell<Vec<Report>> = const { RefCell::new(Vec::new()) };
}

/// Asks [`Shader::finish`](crate::emit::shader) on this thread to check the
/// passes (or not) from now on.
pub(crate) fn arm(on: bool) {
    ARMED.with(|a| a.set(on));
    REPORTS.with(|r| r.borrow_mut().clear());
}

pub(crate) fn armed() -> bool {
    ARMED.with(Cell::get)
}

pub(crate) fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// A module as it was written, to run beside another translation of the same program ([`same`]).
pub(crate) struct Kept {
    m: Module,
    size: Option<[u32; 3]>,
    bitcode: (usize, u64),
}

impl Kept {
    /// Written blocks, instructions (joins included) and conditional branches.
    pub(crate) fn shape(&self) -> (usize, usize, usize) {
        self.m.written_shape()
    }

    /// How many calls of the DXIL operation `name` are written.
    pub(crate) fn calls(&self, name: &str) -> usize {
        self.m.written_calls(name)
    }
}

thread_local! {
    static KEEPING: Cell<bool> = const { Cell::new(false) };
    static KEPT: RefCell<Vec<Kept>> = const { RefCell::new(Vec::new()) };
}

/// Runs `make`, which translates a program, and gives what it gave with the module it wrote into the container
/// `dxil` names.
pub(crate) fn keeping<T>(make: impl FnOnce() -> T, dxil: impl FnOnce(&T) -> Option<&[u8]>) -> (T, Option<Kept>) {
    KEPT.with(|k| k.borrow_mut().clear());
    KEEPING.with(|k| k.set(true));
    let made = make();
    KEEPING.with(|k| k.set(false));
    let all = KEPT.with(|k| std::mem::take(&mut *k.borrow_mut()));
    let kept = dxil(&made).and_then(|dxil| {
        let at = dxil.windows(4).position(|w| w == b"BC\xC0\xDE")?;
        all.into_iter().rev().find(|k| dxil.get(at..at + k.bitcode.0).is_some_and(|b| fnv(b) == k.bitcode.1))
    });
    (made, kept)
}

/// Keeps the module `m` written as `bitcode`, if [`keeping`] asks.
pub(crate) fn keep(m: Module, size: Option<[u32; 3]>, bitcode: &[u8]) {
    if KEEPING.with(Cell::get) {
        let kept = Kept { m, size, bitcode: (bitcode.len(), fnv(bitcode)) };
        KEPT.with(|k| k.borrow_mut().push(kept));
    }
}

/// What [`same`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Compared {
    /// Every thread did the same in every run; the effects compared.
    Same(usize),
    Differs(String),
    /// Not a compute program, a group too large to run in a test, or one the interpreter cannot run.
    NotRun(String),
}

/// Runs whole thread groups of two translations of one compute program on the same made-up inputs, and compares what
/// each thread stores outside group-shared memory, in order.
pub(crate) fn same(want: &Kept, got: &Kept) -> Compared {
    let Some(size) = want.size.filter(|s| (1..=256).contains(&s.iter().product::<u32>())) else {
        return Compared::NotRun("not a compute program of at most 256 threads".into());
    };
    if got.size != Some(size) {
        return Compared::Differs(format!("groups of {size:?} became {:?}", got.size));
    }
    if ssa(&want.m).is_ok()
        && let Err(why) = ssa(&got.m)
    {
        return Compared::Differs(why);
    }
    let mut effects = 0;
    // More inputs than [`GROUPS`]: user data must often be small for two lanes to name two views of the heap.
    for n in 0..12u64 {
        let (seed, back) = (n * 2 + 3 | if n % 4 == 3 { 0 } else { SMALL }, n % 2 == 1);
        let a = Group::run(&want.m, seed, size, back);
        if let Some(why) = a.fault {
            return Compared::NotRun(why);
        }
        let b = Group::run(&got.m, seed, size, back);
        if let Some(why) = differs(&a, &b) {
            return Compared::Differs(format!("group {n}: {why}"));
        }
        effects += a.threads.iter().map(Vec::len).sum::<usize>();
    }
    Compared::Same(effects)
}

/// The state of a module before the passes, for [`after`].
pub(crate) struct Before {
    shape: (usize, usize, usize),
    bytes: usize,
    ssa: Option<String>,
    runs: Vec<(Vec<Event>, bool)>,
    /// Its thread groups' runs, where it has any that hand something over.
    groups: Vec<Did>,
    size: [u32; 3],
    /// Whether [`RANGE`] runs: the one thread's numbers in its group are then real ones ([`run_in`]).
    ids: bool,
    /// See [`run_in`].
    own: bool,
}

/// The groups run: the input, and whether the waves run last to first.
const GROUPS: [(u64, bool); 4] = [(3 | SMALL, false), (5 | SMALL, true), (7, false), (9 | SMALL, true)];

fn groups(m: &Module, size: [u32; 3]) -> Vec<Did> {
    GROUPS.iter().map(|&(seed, back)| Group::run(m, seed, size, back)).collect()
}

/// One effect of a run: what (a function's name, or the instruction's
/// kind) and its operands' values; or how the run ended.
pub(crate) type Event = (String, Vec<u64>);

/// Notes what `m` does, of thread groups of `size` (a compute program), and runs [`MEET`] over it if `passes` has it.
pub(crate) fn before(m: &mut Module, passes: u32, size: Option<[u32; 3]>) -> Before {
    note(m, size);
    let (shape, bytes, ssa) = (m.written_shape(), if armed() { m.write().len() } else { 0 }, ssa(m).err());
    let meets = passes & MEET != 0 && !m.meetings.is_empty();
    // (The smaller groups: one of 1024 threads takes seconds.)
    let own = passes & LANES != 0;
    let ids = passes & RANGE != 0;
    let shares = ids && m.globals.iter().any(|g| g.space == 3);
    let size = size.filter(|s| (meets || shares || own) && s.iter().product::<u32>() <= 256);
    let groups = size.map_or(Vec::new(), |s| groups(m, s));
    if meets {
        m.optimise(MEET);
        m.meetings.clear();
    }
    let runs = SEEDS.iter().map(|&s| run_in(m, s, ids, own, &|_, _| None)).collect();
    Before { shape, bytes, ssa, runs, groups, size: size.unwrap_or_default(), ids, own }
}

/// Compares `m` (after the passes) with what [`before`] found, and keeps the
/// report for [`take`] under the written `bitcode`. `strict`: a module the
/// passes changed what it does, or left out of SSA form, is a panic.
pub(crate) fn after(m: &Module, before: Before, bitcode: &[u8], strict: bool) {
    let mut report = Report {
        before: before.shape,
        after: m.written_shape(),
        bytes_before: before.bytes,
        ssa_before: before.ssa,
        ssa_after: ssa(m).err(),
        bitcode: (bitcode.len(), fnv(bitcode)),
        ..Report::default()
    };
    for (n, (&seed, (want, cut))) in SEEDS.iter().zip(&before.runs).enumerate() {
        let (got, cut_after) = run_in(m, seed, before.ids, before.own, &|_, _| None);
        report.cut |= *cut || cut_after;
        if n == 0 {
            report.stores = got.iter().filter(|e| e.0.starts_with("dx.op.rawBufferStore") || e.0.starts_with("dx.op.bufferStore")).count();
        }
        // (More blocks on the way, and a run ends earlier in the program.)
        let n = if before.own && (*cut || cut_after) { want.len().min(got.len()) } else { usize::MAX };
        let (want, got) = (&want[..n.min(want.len())], &got[..n.min(got.len())]);
        if got != want || *cut != cut_after && n == usize::MAX {
            let at = want
                .iter()
                .zip(got)
                .position(|(a, b)| a != b)
                .unwrap_or(want.len().min(got.len()));
            report.differs = Some(format!(
                "input {n}: effect {at} of {}/{}: {:?} became {:?}",
                want.len(),
                got.len(),
                want.get(at),
                got.get(at)
            ));
            break;
        }
    }
    if report.differs.is_none() && !before.groups.is_empty() {
        let got = groups(m, before.size);
        let differ = before.groups.iter().zip(&got).enumerate().find_map(|(n, (a, b))| Some((n, differs(a, b)?)));
        report.differs = differ.map(|(n, d)| format!("group {n}: {d}"));
    }
    if strict {
        assert!(
            report.differs.is_none(),
            "the clean-up changed what a program does: {report:?}"
        );
        assert!(
            report.ssa_after.is_none() || report.ssa_before.is_some(),
            "the clean-up left a program out of SSA form: {report:?}"
        );
    }
    if armed() {
        REPORTS.with(|r| r.borrow_mut().push(report));
    }
}

/// The report of the module the container `dxil` holds, if this thread
/// wrote it since [`arm`] or the last call (which forgets the others).
pub(crate) fn take(dxil: &[u8]) -> Option<Report> {
    let reports = REPORTS.with(|r| std::mem::take(&mut *r.borrow_mut()));
    let at = dxil.windows(4).position(|w| w == b"BC\xC0\xDE")?;
    reports.into_iter().rev().find(|r| {
        dxil.get(at..at + r.bitcode.0)
            .is_some_and(|b| fnv(b) == r.bitcode.1)
    })
}

thread_local! {
    static RAN: RefCell<Vec<Vec<Event>>> = const { RefCell::new(Vec::new()) };
}

/// Where this thread checks ([`arm`]), runs one whole group of the compute program `m` (at most 256 threads)
/// for [`ran`].
fn note(m: &Module, size: Option<[u32; 3]>) {
    if let Some(size) = size.filter(|s| armed() && s.iter().product::<u32>() <= 256) {
        let did = Group::run(m, 3 | SMALL, size, false);
        assert!(did.fault.is_none(), "{:?}", did.fault);
        RAN.with(|r| *r.borrow_mut() = did.threads);
    }
}

/// What each thread of one group of the last compute program written on this thread did, before the passes.
pub(crate) fn ran() -> Vec<Vec<Event>> {
    RAN.with(|r| std::mem::take(&mut *r.borrow_mut()))
}

/// Whether `m` is in SSA form over the blocks reached from its entry.
pub(crate) fn ssa(m: &Module) -> Result<(), String> {
    if m.blocks.is_empty() {
        return Ok(());
    }
    let tree: Tree = m.dominator_tree();
    let n = m.blocks.len();
    // Dominance by the tree's preorder and postorder numbers.
    let (mut pre, mut post) = (vec![usize::MAX; n], vec![usize::MAX; n]);
    let mut clock = 0;
    let mut stack = vec![(0usize, false)];
    while let Some((b, done)) = stack.pop() {
        if done {
            post[b] = clock;
            clock += 1;
            continue;
        }
        pre[b] = clock;
        clock += 1;
        stack.push((b, true));
        for &c in tree.children[b].iter().rev() {
            stack.push((c, false));
        }
    }
    let reached = |b: usize| pre[b] != usize::MAX;
    // What `Module::write` writes: a value nothing reads is not checked.
    let live = m.live();
    let dominates = |a: usize, b: usize| pre[a] <= pre[b] && post[b] <= post[a];
    // Where each instruction of a reached block is: its block, and its place
    // (joins 0, the body from 1).
    let mut at: HashMap<u32, (usize, usize)> = HashMap::new();
    for b in (0..n).filter(|&b| reached(b)) {
        let blk = &m.blocks[b];
        for &p in &blk.phis {
            if at.insert(p, (b, 0)).is_some() {
                return Err(format!("%{p} is in two places"));
            }
        }
        for (k, &i) in blk.body.iter().enumerate() {
            if at.insert(i, (b, k + 1)).is_some() {
                return Err(format!("%{i} is in two places"));
            }
        }
    }
    let defined_before = |v: V, b: usize, k: usize| -> Result<(), String> {
        let V::Inst(j) = v else { return Ok(()) };
        match at.get(&j) {
            None => Err(format!(
                "block {b} reads %{j}, which no reached block defines"
            )),
            Some(&(bj, kj)) if bj == b && kj < k => Ok(()),
            Some(&(bj, _)) if bj != b && dominates(bj, b) => Ok(()),
            Some(&(bj, kj)) => Err(format!(
                "block {b} (place {k}) reads %{j} of block {bj} (place {kj}), which does not dominate it"
            )),
        }
    };
    for b in (0..n).filter(|&b| reached(b)) {
        let blk = &m.blocks[b];
        for (k, &i) in blk
            .body
            .iter()
            .enumerate()
            .filter(|(_, i)| live[**i as usize])
        {
            let mut err = Ok(());
            for_each_operand(&m.insts[i as usize].op, |v| {
                if err.is_ok() {
                    err = defined_before(v, b, k + 1);
                }
            });
            err?;
        }
        if let Some(Term::CondBr(c, ..)) = blk.term {
            defined_before(c, b, usize::MAX)?;
        }
        // Each edge into the block, once.
        let mut from: Vec<usize> = tree.preds[b].clone();
        from.sort_unstable();
        from.dedup();
        for &p in blk.phis.iter().filter(|p| live[**p as usize]) {
            let Op::Phi(incoming) = &m.insts[p as usize].op else {
                return Err(format!("%{p} among the joins is no join"));
            };
            for &e in &from {
                // An edge through blocks that only branch on, each with one
                // way in, has its value under the block it starts from:
                // `Module::write` folds those blocks away.
                let Some(x) = through(m, &tree.preds, e, |x| incoming.iter().any(|y| y.1 == x))
                else {
                    return Err(format!(
                        "join %{p} of block {b} has no value from block {e}"
                    ));
                };
                for &(v, _) in incoming.iter().filter(|y| y.1 == x) {
                    defined_before(v, x, usize::MAX)?;
                }
            }
        }
    }
    Ok(())
}

/// The block an edge from `e` into a join's block starts from, as
/// `Module::write` sees it: `e`, or while `e` only branches on (no joins,
/// one way in, an unconditional branch), its predecessor; the first for
/// which `has` holds.
fn through(
    m: &Module,
    preds: &[Vec<usize>],
    mut e: usize,
    has: impl Fn(usize) -> bool,
) -> Option<usize> {
    for _ in 0..m.blocks.len() {
        if has(e) {
            return Some(e);
        }
        let blk = &m.blocks[e];
        let mut p = preds[e].clone();
        p.dedup();
        match (&p[..], blk.term) {
            ([q], Some(Term::Br(_))) if blk.phis.is_empty() => e = *q,
            _ => return None,
        }
    }
    None
}

/// A 64-bit mix of `words` under `seed` (splitmix64 steps).
pub(in crate::emit::bitcode) fn hash(seed: u64, words: &[u64]) -> u64 {
    let mut h = seed ^ 0x6A09_E667_F3BC_C908;
    for &w in words {
        h ^= w;
        h = h.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = h;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        h = z ^ (z >> 31);
    }
    h
}

pub(in crate::emit::bitcode) fn name_word(name: &str) -> u64 {
    fnv(name.as_bytes())
}

/// What an operation without memory, calls or joins gives for the operands `args`.
pub(in crate::emit::bitcode) fn pure(m: &Module, seed: u64, inst: &Inst, args: &[u64]) -> u64 {
    let bits = |ty: Ty| match m.types[ty.0 as usize] {
        TypeDef::Int(b) => Some(b),
        _ => None,
    };
    let is_float = |ty: Ty| matches!(m.types[ty.0 as usize], TypeDef::Float);
    let ty = inst.ty;
    match &inst.op {
        Op::Bin(op, ..) => {
            let (x, y) = (args[0], args[1]);
            match bits(ty) {
                Some(w) => {
                    let r = match op {
                        Bin::Add => x.wrapping_add(y),
                        Bin::Sub => x.wrapping_sub(y),
                        Bin::Mul => x.wrapping_mul(y),
                        Bin::UDiv => x.checked_div(y).unwrap_or(0),
                        Bin::SDiv => {
                            let (sx, sy) = (signed(w, x), signed(w, y));
                            sx.checked_div(sy).unwrap_or(0) as u64
                        }
                        Bin::URem => x.checked_rem(y).unwrap_or(0),
                        Bin::Shl => {
                            if y < u64::from(w) {
                                x << y
                            } else {
                                0
                            }
                        }
                        Bin::LShr => {
                            if y < u64::from(w) {
                                x >> y
                            } else {
                                0
                            }
                        }
                        Bin::AShr => (signed(w, x) >> y.min(u64::from(w) - 1)) as u64,
                        Bin::And => x & y,
                        Bin::Or => x | y,
                        Bin::Xor => x ^ y,
                    };
                    r & mask(w)
                }
                None if is_float(ty) => {
                    let (x, y) = (f32::from_bits(x as u32), f32::from_bits(y as u32));
                    let r = match op {
                        Bin::Add => x + y,
                        Bin::Sub => x - y,
                        Bin::Mul => x * y,
                        Bin::SDiv => x / y,
                        _ => f32::from_bits(hash(
                            seed,
                            &[3, *op as u64, x.to_bits().into(), y.to_bits().into()],
                        ) as u32),
                    };
                    u64::from(r.to_bits())
                }
                None if matches!(m.types[ty.0 as usize], TypeDef::Half) => {
                    let (x, y) = (ext16(x), ext16(y));
                    u64::from(rne16(match op {
                        Bin::Add => x + y,
                        Bin::Sub => x - y,
                        Bin::Mul => x * y,
                        _ => x / y,
                    }))
                }
                None => hash(seed, &[4, *op as u64, x, y]),
            }
        }
        Op::Cmp(p, a, _) => {
            let (x, y) = (args[0], args[1]);
            let holds = match bits(m.type_of(*a)) {
                Some(w) => {
                    let (sx, sy) = (signed(w, x), signed(w, y));
                    match *p {
                        pred::EQ => x == y,
                        pred::NE => x != y,
                        pred::IUGT => x > y,
                        pred::IUGE => x >= y,
                        pred::IULT => x < y,
                        pred::IULE => x <= y,
                        pred::SGT => sx > sy,
                        pred::SGE => sx >= sy,
                        pred::SLT => sx < sy,
                        _ => sx <= sy,
                    }
                }
                None => {
                    let half = matches!(m.types[m.type_of(*a).0 as usize], TypeDef::Half);
                    let of = |v: u64| if half { ext16(v) } else { f32::from_bits(v as u32) };
                    let (x, y) = (of(x), of(y));
                    if x.is_nan() || y.is_nan() {
                        p & 8 != 0
                    } else {
                        (p & 1 != 0 && x == y)
                            || (p & 2 != 0 && x > y)
                            || (p & 4 != 0 && x < y)
                    }
                }
            };
            u64::from(holds)
        }
        Op::Select(..) => {
            if args[0] & 1 != 0 {
                args[1]
            } else {
                args[2]
            }
        }
        Op::Cast(op, x) => {
            let from_ty = m.type_of(*x);
            let x = args[0];
            let f = || f32::from_bits(x as u32);
            let r = match op {
                Cast::Trunc | Cast::ZExt | Cast::Bitcast => x,
                Cast::SExt => signed(bits(from_ty).unwrap_or(64), x) as u64,
                Cast::FpToUi => f() as u64,
                Cast::FpToSi => f() as i64 as u64,
                Cast::FpTrunc => u64::from(rne16(f())),
                Cast::FpExt => {
                    let h = x as u16;
                    let s = u32::from(h & 0x8000) << 16;
                    let e = u32::from((h >> 10) & 0x1F);
                    let m = u32::from(h & 0x3FF);
                    let bits = if e == 0 {
                        if m == 0 { s } else {
                            let shift = m.leading_zeros() - 21;
                            s | ((127 - 14 - shift) << 23) | ((m << shift) & 0x3FF) << 13
                        }
                    } else if e == 31 {
                        s | 0x7F80_0000 | (m << 13)
                    } else {
                        s | ((e + 112) << 23) | (m << 13)
                    };
                    u64::from(bits)
                }
                Cast::UiToFp => u64::from((x as f32).to_bits()),
                Cast::SiToFp => {
                    u64::from((signed(bits(from_ty).unwrap_or(64), x) as f32).to_bits())
                }
            };
            fit(m, ty, r)
        }
        Op::Extract(_, n) => fit(m, ty, small(seed, hash(seed, &[5, args[0], u64::from(*n)]))),
        Op::Gep(t, ..) => {
            let mut w = vec![6, type_word(m, *t)];
            w.extend(args);
            hash(seed, &w)
        }
        _ => unreachable!("not a pure operation"),
    }
}

/// The address of global `g`: by its name, as [`type_word`].
pub(super) fn global(m: &Module, g: u32, seed: u64) -> u64 {
    hash(seed, &[1, name_word(&m.globals[g as usize].name)])
}

/// `x` as a value of type `ty` holds it.
pub(in crate::emit::bitcode) fn fit(m: &Module, ty: Ty, x: u64) -> u64 {
    match m.types[ty.0 as usize] {
        TypeDef::Int(b) => x & mask(b),
        TypeDef::Float => x & 0xFFFF_FFFF,
        TypeDef::Half => x & 0xFFFF,
        _ => x,
    }
}

/// Type `ty` as a word that does not depend on when a module made it, so that runs of two translations of one
/// program compare.
pub(super) fn type_word(m: &Module, ty: Ty) -> u64 {
    match &m.types[ty.0 as usize] {
        TypeDef::Int(b) => hash(0, &[1, u64::from(*b)]),
        TypeDef::Half => 2,
        TypeDef::Float => 3,
        TypeDef::Struct(Some(name), _) => hash(0, &[4, name_word(name)]),
        TypeDef::Struct(None, of) => {
            hash(0, &[5].into_iter().chain(of.iter().map(|&t| type_word(m, t))).collect::<Vec<_>>())
        }
        TypeDef::Array(n, of) => hash(0, &[6, u64::from(*n), type_word(m, *of)]),
        TypeDef::Ptr(of, space) => hash(0, &[7, u64::from(*space), type_word(m, *of)]),
        TypeDef::Void | TypeDef::Func(..) => 8,
    }
}

/// The value of constant `c`.
pub(in crate::emit::bitcode) fn constant(m: &Module, c: u32, seed: u64) -> u64 {
    let (ty, k) = &m.consts[c as usize];
    match k {
        Const::Int(x) => match m.types[ty.0 as usize] {
            TypeDef::Int(b) => *x as u64 & mask(b),
            _ => *x as u64,
        },
        Const::Float(b) => u64::from(*b),
        Const::Undef => {
            let x = hash(seed, &[0xBAD, type_word(m, *ty)]);
            match m.types[ty.0 as usize] {
                TypeDef::Int(b) => x & mask(b),
                TypeDef::Float => x & 0xFFFF_FFFF,
                _ => x,
            }
        }
        Const::Aggregate(fields) => {
            let f: Vec<u64> = fields.iter().map(|&f| constant(m, f, seed)).collect();
            hash(
                seed,
                &[type_word(m, *ty)].into_iter().chain(f).collect::<Vec<_>>(),
            )
        }
    }
}

/// Field `n` of the structure `x`, as [`run`] has it.
pub(crate) fn field(seed: u64, x: u64, n: u32) -> u64 {
    small(seed, hash(seed, &[5, x, u64::from(n)]))
}

/// Whether `ptr` points into the spill memory of `WINMAC_TGSM_SPILL`.
fn private(m: &Module, ptr: V) -> bool {
    let V::Inst(i) = ptr else { return false };
    let Op::Gep(_, V::Global(g), _) = m.insts[i as usize].op else { return false };
    m.globals[g as usize].name == super::tgsm_spill::SPILL
}

/// Runs `m` with the made-up inputs of `seed`: its effects in order, and
/// whether it was stopped at [`MAX_BLOCKS`].
pub(crate) fn run(m: &Module, seed: u64) -> (Vec<Event>, bool) {
    run_in(m, seed, false, false, &|_, _| None)
}

/// [`run`], with the calls `given` knows (by name and arguments) giving what it says.
pub(crate) fn run_given(m: &Module, seed: u64, given: &dyn Fn(&str, &[u64]) -> Option<u64>) -> (Vec<Event>, bool) {
    run_in(m, seed, false, false, given)
}

/// [`run`]; with `ids`, the thread's ids and lane lie within its group ([`Module::group`]) and its wave, and it is the
/// wave's first lane: what [`RANGE`] takes for granted. `own`: for comparing programs whose lanes go round work by
/// themselves in one and not in the other ([`super::LANES`]). They meet again right behind it, so a wave operation is told
/// the effects before it and not the blocks entered; which lanes it sees is for the whole groups to show ([`groups`]).
fn run_in(m: &Module, seed: u64, ids: bool, own: bool, given: &dyn Fn(&str, &[u64]) -> Option<u64>) -> (Vec<Event>, bool) {
    let group = m.group.filter(|_| ids);
    let mut trace: Vec<Event> = Vec::new();
    if m.blocks.is_empty() {
        return (trace, false);
    }
    let effects = m.effects();
    // A join nothing reads may lack values (`Module::write` leaves it out).
    let live = m.live();
    let bits = |ty: Ty| match m.types[ty.0 as usize] {
        TypeDef::Int(b) => Some(b),
        _ => None,
    };
    let is_float = |ty: Ty| matches!(m.types[ty.0 as usize], TypeDef::Float);
    let fit = |ty: Ty, x: u64| fit(m, ty, x);
    let mut vals: Vec<Option<u64>> = vec![None; m.insts.len()];
    let mut memory: HashMap<u64, u64> = HashMap::new();
    let mut reads = Reads::default();
    // Bumped by every effect: what reads of memory see.
    let mut writes = 0u64;
    // Bumped by every effect and every block entered: what wave operations
    // see (the lanes running them).
    let mut lanes = 0u64;
    let eval = |vals: &[Option<u64>], v: V| -> Result<u64, String> {
        match v {
            V::Inst(i) => vals[i as usize].ok_or_else(|| format!("%{i} read before it ran")),
            V::Const(c) => Ok(constant(m, c, seed)),
            V::Global(g) => Ok(global(m, g, seed)),
            V::Func(f) => Ok(hash(seed, &[2, u64::from(f)])),
        }
    };
    let fail = |trace: &mut Vec<Event>, why: String| {
        trace.push((format!("error: {why}"), Vec::new()));
    };
    let (mut b, mut from) = (0usize, usize::MAX);
    // The blocks run since the last one that did more than branch on (no
    // joins, an unconditional branch): where a join's value is looked up
    // when the block it came from has none (`through`).
    let mut path: Vec<usize> = Vec::new();
    for _ in 0..MAX_BLOCKS {
        let blk = &m.blocks[b];
        lanes += u64::from(!own);
        // Joins take their values together, before any is assigned.
        let mut joined = Vec::with_capacity(blk.phis.len());
        for &p in &blk.phis {
            let Op::Phi(incoming) = &m.insts[p as usize].op else {
                fail(&mut trace, format!("%{p} among the joins is no join"));
                return (trace, false);
            };
            let found = path
                .iter()
                .rev()
                .find_map(|&q| incoming.iter().find(|x| x.1 == q));
            let Some(&(v, _)) = found else {
                if !live[p as usize] {
                    joined.push((p, None));
                    continue;
                }
                fail(
                    &mut trace,
                    format!("join %{p} has no value from block {from}"),
                );
                return (trace, false);
            };
            match eval(&vals, v) {
                Ok(x) => joined.push((p, Some(x))),
                Err(_) if !live[p as usize] => joined.push((p, None)),
                Err(e) => {
                    fail(&mut trace, e);
                    return (trace, false);
                }
            }
        }
        for (p, x) in joined {
            vals[p as usize] = x;
        }
        // What `Module::write` writes: an instruction nothing reads that
        // has no effect is not run.
        for &i in blk.body.iter().filter(|i| live[**i as usize]) {
            let inst = &m.insts[i as usize];
            let mut args = Vec::new();
            let mut err = None;
            for_each_operand(&inst.op, |v| match eval(&vals, v) {
                Ok(x) => args.push(x),
                Err(e) => err = err.take().or(Some(e)),
            });
            if let Some(e) = err {
                fail(&mut trace, e);
                return (trace, false);
            }
            let ty = inst.ty;
            let r = match &inst.op {
                Op::Extract(_, n) => (reads.dword(m, ty, seed, args[0], *n)).unwrap_or_else(|| pure(m, seed, inst, &args)),
                Op::Bin(..) | Op::Cmp(..) | Op::Select(..) | Op::Cast(..) | Op::Gep(..) => pure(m, seed, inst, &args),
                Op::Load(_) => {
                    let p = args[0];
                    let x = memory
                        .get(&p)
                        .copied()
                        .unwrap_or_else(|| hash(seed, &[7, p]));
                    fit(ty, x)
                }
                // A thread's own place (`super::tgsm_spill`): nothing else sees it.
                Op::Store(p, _) if private(m, *p) => {
                    memory.insert(args[0], args[1]);
                    0
                }
                Op::Store(..) => {
                    memory.insert(args[0], args[1]);
                    trace.push(("store".into(), args.clone()));
                    writes += 1;
                    lanes += 1;
                    0
                }
                Op::AtomicRmw(op, ..) => {
                    let p = args[0];
                    let old = memory
                        .get(&p)
                        .copied()
                        .unwrap_or_else(|| fit(ty, hash(seed, &[7, p])));
                    let new = fit(ty, hash(seed, &[8, *op as u64, old, args[1]]));
                    memory.insert(p, new);
                    trace.push(("atomicrmw".into(), args.clone()));
                    writes += 1;
                    lanes += 1;
                    old
                }
                Op::CmpXchg(..) => {
                    let p = args[0];
                    let old = memory
                        .get(&p)
                        .copied()
                        .unwrap_or_else(|| hash(seed, &[7, p]) & 0xFFFF_FFFF);
                    if old == args[1] {
                        memory.insert(p, args[2]);
                    }
                    trace.push(("cmpxchg".into(), args.clone()));
                    writes += 1;
                    lanes += 1;
                    hash(seed, &[9, old, u64::from(old == args[1])])
                }
                Op::Call(f, operands) => {
                    let func = &m.funcs[*f as usize];
                    let mut w = vec![10, name_word(&func.name)];
                    w.extend(&args);
                    match effects[*f as usize] {
                        Effect::Pure => {}
                        // A host table reads the same whatever the program stores (`opt::TABLES`).
                        Effect::Reads if operands.len() > 1 && m.host_tables.contains(&operands[1]) => {}
                        Effect::Reads => w.push(writes),
                        Effect::Lanes => w.push(lanes),
                        Effect::Writes => {
                            trace.push((func.name.clone(), args.clone()));
                            writes += 1;
                            lanes += 1;
                            w.push(writes);
                        }
                    }
                    if let Some(x) = given(&func.name, &args) {
                        vals[i as usize] = Some(fit(ty, x));
                        continue;
                    }
                    let x = match (func.name.as_str(), &args[..]) {
                        ("dx.op.unary.f32", &[6, x]) => x & 0x7FFF_FFFF,
                        ("dx.op.unary.f16", &[6, x]) => x & 0x7FFF,
                        ("dx.op.unary.f32", &[7, x]) => u64::from(f32::from_bits(x as u32).max(0.0).min(1.0).to_bits()),
                        ("dx.op.unary.f16", &[7, x]) => u64::from(rne16(ext16(x).max(0.0).min(1.0))),
                        // The lowest set bit, all ones for none.
                        ("dx.op.unaryBits.i32", &[32, x]) => match x as u32 {
                            0 => 0xFFFF_FFFF,
                            x => u64::from(x.trailing_zeros()),
                        },
                        _ => hash(seed, &w),
                    };
                    let x = match (group, func.name.as_str()) {
                        (Some(size), "dx.op.threadIdInGroup.i32") => x % u64::from(size[args[1] as usize]),
                        (Some(size), "dx.op.flattenedThreadIdInGroup.i32") => x % u64::from(size.iter().product::<u32>()),
                        (Some(_), "dx.op.waveGetLaneIndex") => x % 32,
                        (Some(_), "dx.op.waveReadLaneFirst.i32") => args[1],
                        _ => x,
                    };
                    let read = matches!(effects[*f as usize], Effect::Reads | Effect::Lanes);
                    if reads.note(m, &func.name, operands, &args, x, writes) {
                        x
                    } else {
                        fit(ty, if read { small(seed, x) } else { x })
                    }
                }
                Op::Phi(_) => {
                    fail(&mut trace, format!("join %{i} in a block's body"));
                    return (trace, false);
                }
            };
            vals[i as usize] = Some(r);
        }
        from = b;
        let passes_on = blk.phis.is_empty() && matches!(blk.term, Some(Term::Br(_)));
        if !passes_on {
            path.clear();
        }
        path.push(b);
        b = match blk.term {
            None => {
                fail(&mut trace, format!("block {b} has no terminator"));
                return (trace, false);
            }
            Some(Term::Ret) => {
                trace.push(("ret".into(), Vec::new()));
                return (trace, false);
            }
            Some(Term::Br(t)) => t,
            Some(Term::CondBr(c, t, f)) => match eval(&vals, c) {
                Ok(x) if x & 1 != 0 => t,
                Ok(_) => f,
                Err(e) => {
                    fail(&mut trace, e);
                    return (trace, false);
                }
            },
        };
    }
    (trace, true)
}

/// The raw buffer reads a run has made: one of several dwords gives the dwords the single reads of their places give,
/// so that a pass may join reads ([`super::join_reads`]). A read's place is 32 bits, and dwords after its first
/// don't go round there.
#[derive(Default)]
pub(super) struct Reads(HashMap<u64, (u64, u64, u64)>);

impl Reads {
    /// Notes the call `operands` of function `name`, run on `args`, that gave `result` after `writes` writes, if it is
    /// one.
    pub(super) fn note(&mut self, m: &Module, name: &str, operands: &[V], args: &[u64], result: u64, writes: u64) -> bool {
        if !name.starts_with("dx.op.rawBufferLoad.") || args.len() != 6 {
            return false;
        }
        let whole = matches!(operands[3], V::Const(c) if matches!(m.consts[c as usize].1, Const::Undef));
        let (index, place) = if whole { (1 << 40, args[2]) } else { (args[2], args[3]) };
        self.0.insert(result, (hash(13, &[name_word(name), args[1], index, writes]), place & 0xFFFF_FFFF, args[4]));
        true
    }

    /// Dword `n` of the read that gave `result`, if that was one.
    pub(super) fn dword(&self, m: &Module, ty: Ty, seed: u64, result: u64, n: u32) -> Option<u64> {
        let &(view, place, mask) = self.0.get(&result).filter(|_| n < 4)?;
        let there = if mask >> n & 1 != 0 { place + 4 * u64::from(n) } else { u64::MAX };
        Some(fit(m, ty, small(seed, hash(seed, &[14, view, there]))))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ALL, Attr};
    use super::*;

    /// The interpreter tells a program that stores another value from one
    /// that stores the same, and [`ssa`] a read its definition does not
    /// dominate.
    #[test]
    fn the_checks_see_a_changed_effect_and_a_read_out_of_place() {
        let mut m = Module::default();
        let i32t = m.int(32);
        let void = m.void();
        let fty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(fty);
        let input = m.function("dx.op.loadInput.i32", fty, Some(Attr::ReadNone), false);
        let store = m.function("dx.op.bufferStore.i32", fty, Some(Attr::NoUnwind), false);
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let b = m.new_block();
        let (zero, one) = (m.i32(0), m.i32(1));
        let x = m.call(b, input, vec![zero, one]);
        let y = m.bin(b, Bin::Add, x, zero);
        let c = m.cmp(b, super::pred::IULT, y, one);
        let (t, f, j) = (m.new_block(), m.new_block(), m.new_block());
        m.terminate(b, Term::CondBr(c, t, f));
        let in_t = m.bin(t, Bin::Mul, y, y);
        m.call(t, store, vec![in_t, one]);
        m.terminate(t, Term::Br(j));
        m.terminate(f, Term::Br(j));
        m.call(j, store, vec![y, zero]);
        m.terminate(j, Term::Ret);
        assert_eq!(ssa(&m), Ok(()));
        let want: Vec<_> = SEEDS.iter().map(|&s| run(&m, s)).collect();
        let mut opt = m;
        opt.optimise(ALL);
        assert_eq!(ssa(&opt), Ok(()));
        let got: Vec<_> = SEEDS.iter().map(|&s| run(&opt, s)).collect();
        assert_eq!(got, want);
        // A store of another value is seen.
        let Op::Call(_, args) = &mut opt.insts[opt.blocks[j].body[0] as usize].op else {
            panic!("the store")
        };
        args[1] = one;
        let changed: Vec<_> = SEEDS.iter().map(|&s| run(&opt, s)).collect();
        assert_ne!(changed, want);
        // The join block reading the `then` side's value: not dominated.
        let Op::Call(_, args) = &mut opt.insts[opt.blocks[j].body[0] as usize].op else {
            panic!("the store")
        };
        args[1] = in_t;
        assert!(ssa(&opt).is_err());
    }
}
