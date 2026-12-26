//! Tests only: a program's [`Reach`] held against what the program does.
//!
//! The module is run for one lane at a time on made-up user data, memory
//! and places in a dispatch (`opt::check`'s interpreter gives the plain
//! operations), and every access it makes to the title's memory must lie in
//! what [`Reach::touch`] says the dispatch touches.

use std::cell::RefCell;

use super::super::opt::check::{constant, fit, hash, name_word, pure, small};
use super::super::{Term, for_each_operand};
use super::*;
use crate::reach::{Dispatch, Touched, Where};

const MAX_BLOCKS: usize = 3000;
/// Dispatches made up for a program.
const RUNS: u64 = 12;

/// What [`hold`] saw on this thread: programs, programs whose reach is
/// complete, accesses checked, and those in a range (not `Where::Any`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Seen {
    pub programs: usize,
    pub complete: usize,
    pub accesses: usize,
    pub ranged: usize,
}

thread_local! {
    static SEEN: RefCell<Seen> = RefCell::default();
}

pub(crate) fn seen() -> Seen {
    SEEN.with(|s| *s.borrow())
}

/// One access of one lane.
#[derive(Debug, Clone, Copy)]
struct Did {
    write: bool,
    kind: Kind,
    at: At,
}

#[derive(Debug, Clone, Copy)]
enum At {
    Root(u8, u32, u32),
    Heap(u32),
    Title(u64, u32),
}

fn covers(t: &Touched, d: &Did) -> bool {
    if t.kind != d.kind || t.write != d.write {
        return false;
    }
    match (t.at, d.at) {
        (Where::Any(_), At::Heap(_) | At::Title(..)) => true,
        (Where::Root { slot, from, to }, At::Root(s, x, n)) => {
            slot == s && from <= u64::from(x) && to.is_none_or(|to| u64::from(x) + u64::from(n) <= to)
        }
        (Where::Heap { first, last, .. }, At::Heap(i)) => (first..=last).contains(&i),
        (Where::Title { from, to }, At::Title(x, n)) => from <= x && x + u64::from(n) <= to,
        _ => false,
    }
}

/// Panics where `m` makes an access its `reach` does not have.
pub(crate) fn hold(m: &Module, reach: &Reach, user: &[UserData]) {
    assert_eq!(Reach::decode(&reach.encode()).as_ref(), Some(reach), "the words come back");
    let mut n = Seen { programs: 1, complete: usize::from(reach.complete), ..Seen::default() };
    let words = user.iter().map(|u| u.index + 1).max().unwrap_or(0);
    let (mut spans, mut touched) = (Vec::new(), Vec::new());
    for seed in 0..if reach.complete { RUNS } else { 0 } {
        let r = |k: u64| hash(seed, &[0x5EED, k]);
        // Small numbers, addresses near a 4 GiB line, and any number.
        let data: Vec<u32> = (0..words)
            .map(|k| match r(u64::from(k)) {
                x if x % 8 < 3 => (x >> 32) as u32 % 4096,
                x if x % 8 == 3 => u32::MAX - (x >> 32) as u32 % 8192,
                x => (x >> 32) as u32 & if x % 8 == 4 { u32::MAX } else { 0x0FFF_FFFC },
            })
            .collect();
        let told = seed % 4 != 3;
        let groups = [0, 1, 2].map(|c| (r(100 + c as u64) >> 9) as u32 % if told { 40 } else { crate::reach::MOST_GROUPS[c] } + 1);
        let d = Dispatch { user: &data, groups: told.then_some(groups) };
        assert!(reach.touch(&d, &mut spans, &mut touched));
        for lane in 0..4u64 {
            let pick = |k: u64, n: u32| match lane {
                0 => 0,
                1 => n - 1,
                _ => (r(200 + 8 * lane + k) >> 9) as u32 % n,
            };
            let group = [0, 1, 2].map(|c| pick(c as u64, groups[c]));
            let local = [0, 1, 2].map(|c| pick(3 + c as u64, reach.threads[c].max(1)));
            for did in run(m, hash(seed, &[lane]), user, &data, group, local, reach.threads) {
                n.accesses += 1;
                let holds = |t: &&Touched| covers(t, &did);
                let all = touched.iter().filter(holds).count();
                assert!(all > 0, "{did:x?} is outside {touched:x?}\nuser data {data:x?} {user:?}\n{reach:?}");
                n.ranged += usize::from(touched.iter().filter(holds).any(|t| !matches!(t.at, Where::Any(_))));
            }
        }
    }
    SEEN.with(|s| {
        let mut s = s.borrow_mut();
        s.programs += n.programs;
        s.complete += n.complete;
        s.accesses += n.accesses;
        s.ranged += n.ranged;
    });
}

fn run(m: &Module, seed: u64, user: &[UserData], data: &[u32], group: [u32; 3], local: [u32; 3], threads: [u32; 3]) -> Vec<Did> {
    let mut out = Vec::new();
    if m.blocks.is_empty() {
        return out;
    }
    let live = m.live();
    let w = Walk {
        m,
        user,
        out: Reach::default(),
        ids: HashMap::new(),
        known: HashMap::new(),
        on_path: HashSet::new(),
        handed: m.meetings.iter().filter_map(|x| x.first).map(|f| (f.value, f.own)).collect(),
    };
    let mut vals: Vec<Option<u64>> = vec![None; m.insts.len()];
    let mut writes = 0u64;
    let eval = |vals: &[Option<u64>], v: V| match w.handed.get(&v).copied().unwrap_or(v) {
        V::Inst(i) => vals[i as usize].unwrap_or(0),
        V::Const(c) => constant(m, c, seed),
        V::Global(g) => hash(seed, &[1, u64::from(g)]),
        V::Func(f) => hash(seed, &[2, u64::from(f)]),
    };
    let flat = local[0] + threads[0] * (local[1] + threads[1] * local[2]);
    let (mut b, mut path) = (0usize, Vec::new());
    for _ in 0..MAX_BLOCKS {
        let blk = &m.blocks[b];
        let joined: Vec<(u32, u64)> = blk
            .phis
            .iter()
            .filter_map(|&p| {
                let Op::Phi(from) = &m.insts[p as usize].op else { return None };
                let v = path.iter().rev().find_map(|&q| from.iter().find(|x| x.1 == q))?.0;
                Some((p, eval(&vals, v)))
            })
            .collect();
        for (p, x) in joined {
            vals[p as usize] = Some(x);
        }
        for &i in blk.body.iter().filter(|i| live[**i as usize]) {
            let inst = &m.insts[i as usize];
            let mut args = Vec::new();
            for_each_operand(&inst.op, |v| args.push(eval(&vals, v)));
            let v = V::Inst(i);
            let x = if let Some(k) = w.user_dword(v) {
                u64::from(data.get(k as usize).copied().unwrap_or(0))
            } else {
                match &inst.op {
                    Op::Bin(..) | Op::Cmp(..) | Op::Select(..) | Op::Cast(..) | Op::Extract(..) | Op::Gep(..) => pure(m, seed, inst, &args),
                    Op::Call(f, operands) => {
                        let name = m.funcs[*f as usize].name.strip_prefix("dx.op.").unwrap_or("");
                        access(&w, name, operands, &args, &|v| eval(&vals, v), data, &mut out);
                        let (a, c) = (|k: usize| args[k] as u32, args.get(1).map_or(0, |&c| c as usize % 3));
                        match (name, args.first().copied().unwrap_or(0)) {
                            ("threadId.i32", _) => u64::from(group[c] * threads[c] + local[c]),
                            ("groupId.i32", _) => u64::from(group[c]),
                            ("threadIdInGroup.i32", _) => u64::from(local[c]),
                            ("flattenedThreadIdInGroup.i32", _) => u64::from(flat),
                            ("waveGetLaneIndex", _) => u64::from(flat % 32),
                            ("waveGetLaneCount", _) => 32,
                            ("waveReadLaneFirst.i32" | "waveReadLaneAt.i32", _) => args[1],
                            ("binary.i32", 37) => u64::from((a(1) as i32).max(a(2) as i32) as u32),
                            ("binary.i32", 38) => u64::from((a(1) as i32).min(a(2) as i32) as u32),
                            ("binary.i32", 39) => u64::from(a(1).max(a(2))),
                            ("binary.i32", 40) => u64::from(a(1).min(a(2))),
                            ("tertiary.i32", 48 | 49) => u64::from(a(1).wrapping_mul(a(2)).wrapping_add(a(3))),
                            ("tertiary.i32", 52) => u64::from(match (a(1) & 31, a(2) & 31) {
                                (0, _) => 0,
                                (w, at) => a(3) >> at & ((1 << w) - 1),
                            }),
                            ("unaryBits.i32", 31) => u64::from(a(1).count_ones()),
                            _ => {
                                writes += 1;
                                let mut h = vec![10, name_word(name), writes];
                                h.extend(&args);
                                fit(m, inst.ty, small(hash(seed, &[3]) | super::super::opt::check::SMALL, hash(seed, &h)))
                            }
                        }
                    }
                    _ => {
                        writes += 1;
                        fit(m, inst.ty, small(seed | super::super::opt::check::SMALL, hash(seed, &[7, writes])))
                    }
                }
            };
            vals[i as usize] = Some(x);
        }
        if !(blk.phis.is_empty() && matches!(blk.term, Some(Term::Br(_)))) {
            path.clear();
        }
        path.push(b);
        b = match blk.term {
            None | Some(Term::Ret) => return out,
            Some(Term::Br(t)) => t,
            Some(Term::CondBr(c, t, f)) => {
                if eval(&vals, c) & 1 != 0 { t } else { f }
            }
        };
    }
    // A loop on made-up values, cut.
    out
}

/// Notes the title's memory a call reads or writes, worked out from the
/// values its arguments have.
fn access(w: &Walk<'_>, name: &str, operands: &[V], args: &[u64], value: &dyn Fn(V) -> u64, data: &[u32], out: &mut Vec<Did>) {
    if ["createHandle", "annotateHandle", "getDimensions", "calculateLOD"].iter().any(|p| name.starts_with(p)) {
        return;
    }
    let m = w.m;
    for &h in operands {
        if !m.is_handle(m.type_of(h)) {
            continue;
        }
        let Some((_, a)) = m.dx_op(h) else { panic!("a handle from nowhere") };
        let kind = match m.props(a[2]).expect("properties") & 0xFF {
            14 | 16 => continue,
            1..=9 => Kind::Texture,
            _ => Kind::Buffer,
        };
        let write = name.contains("Store") || name.starts_with("atomic");
        // The byte offset and bytes, for calls on raw buffers.
        let n = |at: usize| (32 - (args[at] as u32 & 0xF).leading_zeros()) * 4;
        let (x, bytes) = match name.split('.').next().unwrap_or("") {
            "cbufferLoadLegacy" => (args[2] as u32, 16),
            "rawBufferLoad" => (args[2] as u32, n(4)),
            "rawBufferStore" => (args[2] as u32, n(8)),
            "atomicBinOp" => (args[3] as u32, 4),
            "atomicCompareExchange" => (args[2] as u32, 4),
            _ => (0, 0),
        };
        let index = |v: V| value(v) as u32;
        let at = match w.source(h, a[1]) {
            Source::Host => continue,
            Source::Unknown => panic!("complete, with an unknown handle"),
            // (A row past the 4096 a constant buffer has is no memory.)
            Source::Root(s) if name.starts_with("cbuffer") => match x {
                0..4096 => At::Root(s, x * 16, 16),
                _ => continue,
            },
            Source::Root(s) => At::Root(s, x, bytes),
            Source::Heap(i) => {
                let slot = index(i);
                if (NULL_STRUCTURE_VIEW..HEAP_VIEWS).contains(&slot) {
                    continue;
                }
                let mut leaves = Vec::new();
                w.leaves(i, &mut leaves);
                match leaves.iter().filter(|&&l| index(l) == slot).find_map(|&l| w.root_view(l)) {
                    Some(RootView { slot, offset: Some(super::Term::User(k)) }) => {
                        let base = data.get(k as usize).copied().unwrap_or(0);
                        At::Root(slot, x.wrapping_sub(base), bytes)
                    }
                    _ => At::Heap(slot),
                }
            }
            Source::Pointer(p) => {
                let v = |v: V| u64::from(index(v));
                // (Back by up to three bytes, to the dword a smaller field is in.)
                let title = (v(p.hi) << 32 | v(p.lo)).wrapping_add_signed((x.wrapping_sub(index(p.given)) as i32).into());
                At::Title(title & !3, bytes)
            }
        };
        out.push(Did { write, kind, at });
    }
}
