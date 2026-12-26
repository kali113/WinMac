//! Mac, tests only: one thread of a translated program run on buffer views
//! of given addresses and lengths, with every byte it reads noted. For what
//! the made-up memory of [`super::check`] cannot tell: that two ways to read
//! a view give the same numbers at and past its end, and that neither reads
//! memory that is not there (`lower::constants`).
//!
//! The heap as Apple's converter reads it: an entry is an address and a byte
//! count. A raw read checks the count, a dword at a time; a constant buffer
//! read of 16 bytes does not.

use std::cell::RefCell;

use super::super::{Const, Module, Op, Term, TypeDef, V, pred};
use super::super::{Bin, Cast};
use super::{mask, signed};

/// The page Metal's memory comes in: a view's memory is there up to the end
/// of its last one.
pub(crate) const PAGE: u64 = 1 << 14;

/// A heap entry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Entry {
    pub at: u64,
    pub bytes: u32,
}

/// What a program is run on: its user data, and the entry of a heap index.
pub(crate) struct Input {
    pub user: Vec<u32>,
    pub heap: fn(&[u32], u64) -> Entry,
}

/// What it did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Did {
    /// The dwords stored, by the byte they went to.
    pub stored: Vec<(u64, u64)>,
    /// The ranges read by constant buffer reads: address and byte count.
    pub rows: Vec<(u64, u64)>,
    /// Raw dwords read from views.
    pub raw: usize,
}

/// The dword the made-up memory holds at `at`: never 0.
pub(crate) fn dword(at: u64) -> u32 {
    (at as u32).wrapping_mul(0x9E37_79B1) | 1
}

thread_local! {
    static INPUTS: RefCell<Option<Vec<Input>>> = const { RefCell::new(None) };
    static DID: RefCell<Vec<Vec<Did>>> = const { RefCell::new(Vec::new()) };
}

/// Runs every program this thread finishes while `f` runs on each of
/// `inputs`: what each did, before the clean-up passes and after them.
pub(crate) fn watch<T>(inputs: Vec<Input>, f: impl FnOnce() -> T) -> (T, Vec<Vec<Did>>) {
    INPUTS.set(Some(inputs));
    DID.take();
    let out = f();
    INPUTS.set(None);
    (out, DID.take())
}

/// Called by [`Shader::finish`](crate::emit::shader), twice.
pub(crate) fn note(m: &Module) {
    INPUTS.with_borrow(|inputs| {
        if let Some(inputs) = inputs {
            let did = inputs.iter().map(|x| run(m, x)).collect();
            DID.with_borrow_mut(|d| d.push(did));
        }
    });
}

#[derive(Clone, Debug)]
enum Val {
    Int(u64),
    Fields(Vec<u64>),
    User,
    View(Entry),
}

fn run(m: &Module, input: &Input) -> Did {
    let mut did = Did::default();
    let mut vals: Vec<Option<Val>> = vec![None; m.insts.len()];
    let bits = |v: V| match m.types[m.type_of(v).0 as usize] {
        TypeDef::Int(b) => b,
        _ => 32,
    };
    fn get(m: &Module, vals: &[Option<Val>], v: V) -> Val {
        match v {
            V::Inst(i) => vals[i as usize].clone().expect("a value before it is made"),
            V::Const(c) => match &m.consts[c as usize].1 {
                Const::Int(x) => Val::Int(*x as u64),
                Const::Float(x) => Val::Int(u64::from(*x)),
                Const::Undef => Val::Int(0),
                Const::Aggregate(_) => Val::Fields(Vec::new()),
            },
            V::Global(_) | V::Func(_) => panic!("shared memory"),
        }
    }
    let (mut b, mut from) = (0usize, usize::MAX);
    for _ in 0..1000 {
        let int = |vals: &[Option<Val>], v: V| match get(m, vals, v) {
            Val::Int(x) => x & mask(bits(v)),
            other => panic!("{other:?} as a number"),
        };
        for &p in &m.blocks[b].phis {
            let Op::Phi(incoming) = &m.insts[p as usize].op else { panic!("a join") };
            let v = incoming.iter().find(|x| x.1 == from).expect("a join's value").0;
            vals[p as usize] = Some(get(m, &vals, v));
        }
        for &i in &m.blocks[b].body {
            let n = m.insts[i as usize].clone();
            let out = match &n.op {
                Op::Bin(op, x, y) => {
                    let w = bits(*x);
                    let (x, y) = (int(&vals, *x), int(&vals, *y));
                    Val::Int(mask(w) & match op {
                        Bin::Add => x.wrapping_add(y),
                        Bin::Sub => x.wrapping_sub(y),
                        Bin::Mul => x.wrapping_mul(y),
                        Bin::And => x & y,
                        Bin::Or => x | y,
                        Bin::Xor => x ^ y,
                        Bin::Shl => x << y,
                        Bin::LShr => x >> y,
                        Bin::AShr => (signed(w, x) >> y) as u64,
                        _ => panic!("a division"),
                    })
                }
                Op::Cmp(p, x, y) => {
                    let w = bits(*x);
                    let (x, y) = (int(&vals, *x), int(&vals, *y));
                    let (sx, sy) = (signed(w, x), signed(w, y));
                    Val::Int(u64::from(match *p {
                        pred::EQ => x == y,
                        pred::NE => x != y,
                        pred::IUGT => x > y,
                        pred::IUGE => x >= y,
                        pred::IULT => x < y,
                        pred::IULE => x <= y,
                        pred::SGT => sx > sy,
                        pred::SGE => sx >= sy,
                        pred::SLT => sx < sy,
                        pred::SLE => sx <= sy,
                        p => panic!("compare {p}"),
                    }))
                }
                Op::Select(c, x, y) => get(m, &vals, if int(&vals, *c) != 0 { *x } else { *y }),
                Op::Cast(Cast::Bitcast | Cast::ZExt | Cast::Trunc, x) => Val::Int(int(&vals, *x)),
                Op::Extract(x, k) => match get(m, &vals, *x) {
                    Val::Fields(f) => Val::Int(f[*k as usize]),
                    other => panic!("a field of {other:?}"),
                },
                Op::Call(f, args) => {
                    let name = m.funcs[*f as usize].name.strip_prefix("dx.op.").expect("an operation");
                    match name.split('.').next().unwrap() {
                        "createHandleFromBinding" => Val::User,
                        "createHandleFromHeap" => Val::View((input.heap)(&input.user, int(&vals, args[1]))),
                        "annotateHandle" => get(m, &vals, args[1]),
                        "getDimensions" => match get(m, &vals, args[1]) {
                            Val::View(e) => Val::Fields(vec![u64::from(e.bytes), 0, 0, 0]),
                            other => panic!("the size of {other:?}"),
                        },
                        "cbufferLoadLegacy" => {
                            let row = int(&vals, args[2]);
                            Val::Fields(match get(m, &vals, args[1]) {
                                Val::User => (0..4)
                                    .map(|k| input.user.get((row * 4 + k) as usize).map_or(0, |&x| u64::from(x)))
                                    .collect(),
                                Val::View(e) => {
                                    let at = e.at + 16 * row;
                                    did.rows.push((at, 16));
                                    (0..4).map(|k| u64::from(dword(at + 4 * k))).collect()
                                }
                                other => panic!("constants from {other:?}"),
                            })
                        }
                        "rawBufferLoad" => {
                            let Val::View(e) = get(m, &vals, args[1]) else { panic!("a raw read") };
                            let off = int(&vals, args[2]);
                            did.raw += int(&vals, args[4]).count_ones() as usize;
                            Val::Fields(
                                (0..4)
                                    .map(|k| (off + 4 * k) & 0xFFFF_FFFF)
                                    .map(|o| if o + 4 <= u64::from(e.bytes) { u64::from(dword(e.at + o)) } else { 0 })
                                    .collect(),
                            )
                        }
                        "rawBufferStore" => {
                            did.stored.push((int(&vals, args[2]), int(&vals, args[4])));
                            Val::Int(0)
                        }
                        // One thread, the first of its group.
                        "threadId" | "groupId" | "threadIdInGroup" | "flattenedThreadIdInGroup" => Val::Int(0),
                        "waveGetLaneIndex" => Val::Int(0),
                        other => panic!("{other}"),
                    }
                }
                other => panic!("{other:?}"),
            };
            vals[i as usize] = Some(out);
        }
        from = b;
        b = match m.blocks[b].term.expect("a block's end") {
            Term::Br(to) => to,
            Term::CondBr(c, yes, no) => {
                if int(&vals, c) != 0 {
                    yes
                } else {
                    no
                }
            }
            Term::Ret => return did,
        };
    }
    panic!("a program without an end")
}
