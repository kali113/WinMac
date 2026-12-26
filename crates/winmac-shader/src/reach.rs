//! What title memory a translated compute program reads and writes, as data a
//! host can work out for one dispatch (mac, `emit::Options::reach`).
//!
//! The program's own address arithmetic, from its user data on, is kept as a
//! list of [`Node`]s. [`Reach::touch`] runs it over the user data a dispatch
//! binds with every value an interval that holds what any lane of any group
//! may compute, so each access comes out as a range of bytes that holds all of
//! it. What the arithmetic does not bound (an index read from memory, a loop's
//! counter) is every value there is, and an access that takes its place from
//! such a value is [`Where::Any`], with why. Nothing here is a guess: a range
//! may be too wide, never too narrow.
//!
//! Plain std: made by `emit`'s lowering (`emit/bitcode/reach.rs`), run by the
//! host's planner of waits.

/// Most nodes and accesses kept of a program; past either nothing is known.
pub const MAX_NODES: usize = 4096;
pub const MAX_ACCESSES: usize = 256;

/// Why a value has no bound, as bits (a value made of several has all theirs).
pub mod why {
    /// A dword of a constant buffer in title memory.
    pub const CONSTANTS: u8 = 1;
    /// A dword of another buffer, or a texel.
    pub const DATA: u8 = 2;
    /// A value a loop carries.
    pub const LOOP: u8 = 4;
    /// Another lane's value, or group-shared memory.
    pub const LANES: u8 = 8;
    /// Arithmetic not followed here (a float's conversion, say).
    pub const OTHER: u8 = 16;
    /// Followed, but it may wrap past 32 bits.
    pub const WRAPS: u8 = 32;
    pub const NAMES: [&str; 6] = ["constant buffer", "data", "loop", "lanes", "other", "wraps"];
}

/// An operation on two values, as DXIL has them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Bin {
    Add,
    Sub,
    Mul,
    UDiv,
    URem,
    Shl,
    LShr,
    AShr,
    And,
    Or,
    Xor,
    UMin,
    UMax,
}

const BINS: [Bin; 13] =
    [Bin::Add, Bin::Sub, Bin::Mul, Bin::UDiv, Bin::URem, Bin::Shl, Bin::LShr, Bin::AShr, Bin::And, Bin::Or, Bin::Xor, Bin::UMin, Bin::UMax];

/// A 32-bit value (a condition: 0 or 1). Operands are places of earlier nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Node {
    Const(u32),
    /// Dword n of the user data the host binds.
    User(u32),
    /// The group's id, a lane's place in its group and in the whole dispatch,
    /// in dimension 0 to 2; and the place in the group as one number.
    Group(u8),
    Local(u8),
    Global(u8),
    Flat,
    Bin(Bin, u32, u32),
    /// An LLVM integer predicate (32 to 41).
    Cmp(u8, u32, u32),
    Select(u32, u32, u32),
    /// Either of two values (paths that meet).
    Either(u32, u32),
    /// Any value from the first to the second.
    Within(u32, u32),
    /// Any value, for the reasons in [`why`].
    Any(u8),
}

/// What an access reads or writes through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Buffer,
    Texture,
}

/// Where the bytes of an access start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    /// The address root parameter n holds.
    Root(u8),
    /// The view in this slot of the resource heap.
    Heap(u32),
    /// The title address whose low and high dwords these are.
    Title(u32, u32),
}

/// One access, as the program is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Access {
    pub write: bool,
    pub kind: Kind,
    pub place: Place,
    /// The byte offset from there and the bytes from that on; `None`: any of
    /// what the place names.
    pub span: Option<(u32, u32)>,
}

/// A program's accesses. `complete` is false where one could not be told at
/// all: it may then touch anything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reach {
    pub nodes: Vec<Node>,
    pub accesses: Vec<Access>,
    /// Threads of a group in each dimension.
    pub threads: [u32; 3],
    pub complete: bool,
}

/// Every value from `lo` to `hi`; `why` it is not one value (0 where only the
/// lanes' and groups' places make it several).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub lo: u32,
    pub hi: u32,
    pub why: u8,
}

impl Span {
    const fn one(x: u32) -> Span {
        Span { lo: x, hi: x, why: 0 }
    }
    const fn to(lo: u32, hi: u32) -> Span {
        Span { lo, hi, why: 0 }
    }
    const fn any(why: u8) -> Span {
        Span { lo: 0, hi: u32::MAX, why }
    }
    fn exact(self) -> Option<u32> {
        (self.lo == self.hi).then_some(self.lo)
    }
    fn whole(self) -> bool {
        self.lo == 0 && self.hi == u32::MAX
    }
}

/// Where an access of one dispatch goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Where {
    /// Bytes `from..to` past the address of root parameter `slot`; `to` is
    /// `None` where the program sets no end.
    Root { slot: u8, from: u64, to: Option<u64> },
    /// Bytes `from..to` of the views in heap slots `first..=last`; all of each
    /// with no span.
    Heap { first: u32, last: u32, span: Option<(u64, u64)> },
    /// Title addresses `from..to`.
    Title { from: u64, to: u64 },
    /// Any of the kind, for the reasons in [`why`].
    Any(u8),
}

/// One access of one dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Touched {
    pub write: bool,
    pub kind: Kind,
    pub at: Where,
}

/// What a dispatch runs with.
#[derive(Debug, Clone, Copy)]
pub struct Dispatch<'a> {
    /// The user data the host binds, by dword (one it lacks reads 0).
    pub user: &'a [u32],
    /// Thread groups in each dimension; `None` where the GPU says.
    pub groups: Option<[u32; 3]>,
}

/// The most groups in each dimension of a dispatch the GPU counts: in x what
/// the host's clamp lets through at its widest (the title's tile passes ask
/// for 67,440 at 2560x1440), 65,535 in the others.
pub const MOST_GROUPS: [u32; 3] = [1 << 20, 65_535, 65_535];
/// Most heap slots one access is followed to; an index that may be more is
/// [`Where::Any`].
pub const MAX_SLOTS: u32 = 64;
/// The widest range of title addresses taken as a range: past it a pointer is
/// not told.
pub const MAX_TITLE: u64 = 1 << 32;

/// The mask of the bits any number up to `x` may have.
fn bits_of(x: u32) -> u32 {
    if x == 0 { 0 } else { u32::MAX >> x.leading_zeros() }
}

fn bin(op: Bin, a: Span, b: Span) -> Span {
    let why = a.why | b.why;
    let wide = |lo: u64, hi: u64| -> Span {
        const TOP: u64 = 1 << 32;
        if hi < TOP {
            Span { lo: lo as u32, hi: hi as u32, why }
        } else if lo >> 32 == hi >> 32 {
            // Every value wraps as often: still a run of values.
            Span { lo: lo as u32, hi: hi as u32, why }
        } else {
            Span::any(why | why::WRAPS)
        }
    };
    let (al, ah, bl, bh) = (u64::from(a.lo), u64::from(a.hi), u64::from(b.lo), u64::from(b.hi));
    if let (Some(x), Some(y)) = (a.exact(), b.exact())
        && let Some(r) = exact(op, x, y)
    {
        return Span { lo: r, hi: r, why };
    }
    match op {
        Bin::Add => wide(al + bl, ah + bh),
        // 2^32 more on both ends keeps the difference positive.
        Bin::Sub => wide((1 << 32) + al - bh, (1 << 32) + ah - bl),
        Bin::Mul => match (al.checked_mul(bl), ah.checked_mul(bh)) {
            (Some(lo), Some(hi)) => wide(lo, hi),
            _ => Span::any(why | why::WRAPS),
        },
        Bin::UDiv if b.lo > 0 => Span { lo: a.lo / b.hi, hi: a.hi / b.lo, why },
        Bin::URem if b.lo > 0 => Span { lo: 0, hi: a.hi.min(b.hi - 1), why },
        Bin::Shl if b.hi < 32 => wide(al << b.lo, ah << b.hi),
        Bin::LShr if b.hi < 32 => Span { lo: a.lo >> b.hi, hi: a.hi >> b.lo, why },
        Bin::AShr if b.hi < 32 && a.hi <= i32::MAX as u32 => Span { lo: a.lo >> b.hi, hi: a.hi >> b.lo, why },
        Bin::And => {
            let (x, m) = if b.exact().is_some() { (a, b) } else { (b, a) };
            match m.exact() {
                // The low bits cleared: order is kept.
                Some(m) if m != 0 && m.leading_ones() + m.trailing_zeros() == 32 => {
                    Span { lo: x.lo & m, hi: x.hi & m, why }
                }
                // The low bits kept, of values that share the others.
                Some(m) if m.wrapping_add(1) & m == 0 && x.lo & !m == x.hi & !m => Span { lo: x.lo & m, hi: x.hi & m, why },
                _ => Span { lo: 0, hi: a.hi.min(b.hi), why },
            }
        }
        Bin::Or => {
            // Of values with no bit in common, their sum.
            let low = |x: Span, y: Span| y.exact().is_some_and(|y| y & bits_of(x.hi) == 0);
            if low(a, b) || low(b, a) {
                return wide(al + bl, ah + bh);
            }
            Span { lo: a.lo.max(b.lo), hi: bits_of(a.hi) | bits_of(b.hi), why }
        }
        Bin::Xor => Span { lo: 0, hi: bits_of(a.hi) | bits_of(b.hi), why },
        Bin::UMin => Span { lo: a.lo.min(b.lo), hi: a.hi.min(b.hi), why },
        Bin::UMax => Span { lo: a.lo.max(b.lo), hi: a.hi.max(b.hi), why },
        _ => Span::any(why | why::OTHER),
    }
}

/// `a op b`; `None` where a GPU's answer is its own.
pub(crate) fn exact(op: Bin, a: u32, b: u32) -> Option<u32> {
    Some(match op {
        Bin::Add => a.wrapping_add(b),
        Bin::Sub => a.wrapping_sub(b),
        Bin::Mul => a.wrapping_mul(b),
        Bin::UDiv => a.checked_div(b)?,
        Bin::URem => a.checked_rem(b)?,
        // What a GPU makes of a shift past 31 is its own.
        Bin::Shl => a.checked_shl(b)?,
        Bin::LShr => a.checked_shr(b)?,
        Bin::AShr => (a as i32).checked_shr(b)? as u32,
        Bin::And => a & b,
        Bin::Or => a | b,
        Bin::Xor => a ^ b,
        Bin::UMin => a.min(b),
        Bin::UMax => a.max(b),
    })
}

fn compare(pred: u8, a: Span, b: Span) -> Span {
    let why = a.why | b.why;
    let known = |x: bool| Span { lo: u32::from(x), hi: u32::from(x), why };
    let below = |a: Span, b: Span, or: bool| {
        // a < b (or <=): always, never, or either.
        if a.hi < b.lo || or && a.hi <= b.lo {
            Some(true)
        } else if a.lo > b.hi || !or && a.lo >= b.hi {
            Some(false)
        } else {
            None
        }
    };
    // Signed order is unsigned order with the top bit turned, where the span
    // does not run across it.
    let turned = |x: Span| (x.lo >> 31 == x.hi >> 31).then_some(Span { lo: x.lo ^ 1 << 31, hi: x.hi ^ 1 << 31, why: x.why });
    let answer = match pred {
        32 | 33 => {
            let same = match (a.exact(), b.exact()) {
                (Some(x), Some(y)) => Some(x == y),
                _ if a.hi < b.lo || b.hi < a.lo => Some(false),
                _ => None,
            };
            same.map(|s| s == (pred == 32))
        }
        34 => below(b, a, false),
        35 => below(b, a, true),
        36 => below(a, b, false),
        37 => below(a, b, true),
        38..=41 => turned(a).zip(turned(b)).and_then(|(a, b)| match pred {
            38 => below(b, a, false),
            39 => below(b, a, true),
            40 => below(a, b, false),
            _ => below(a, b, true),
        }),
        _ => None,
    };
    answer.map_or(Span { lo: 0, hi: 1, why }, known)
}

fn either(a: Span, b: Span) -> Span {
    Span { lo: a.lo.min(b.lo), hi: a.hi.max(b.hi), why: a.why | b.why }
}

impl Reach {
    /// Every node's values in dispatch `d`.
    pub fn spans(&self, d: &Dispatch<'_>, out: &mut Vec<Span>) {
        out.clear();
        for &n in &self.nodes {
            let at = |i: u32| out[i as usize];
            let dim = |c: u8| usize::from(c.min(2));
            let groups = |c: u8| d.groups.unwrap_or(MOST_GROUPS)[dim(c)].max(1);
            let span = match n {
                Node::Const(x) => Span::one(x),
                Node::User(i) => Span::one(d.user.get(i as usize).copied().unwrap_or(0)),
                Node::Group(c) => Span::to(0, groups(c) - 1),
                Node::Local(c) => Span::to(0, self.threads[dim(c)].max(1) - 1),
                Node::Global(c) => {
                    let lanes = u64::from(groups(c)) * u64::from(self.threads[dim(c)].max(1));
                    Span::to(0, u32::try_from(lanes - 1).unwrap_or(u32::MAX))
                }
                Node::Flat => {
                    let lanes: u64 = self.threads.iter().map(|&t| u64::from(t.max(1))).product();
                    Span::to(0, u32::try_from(lanes - 1).unwrap_or(u32::MAX))
                }
                Node::Bin(op, a, b) => bin(op, at(a), at(b)),
                Node::Cmp(p, a, b) => compare(p, at(a), at(b)),
                Node::Select(c, t, f) => match at(c).exact() {
                    Some(0) => at(f),
                    Some(_) => at(t),
                    None => either(at(t), at(f)),
                },
                Node::Either(a, b) => either(at(a), at(b)),
                Node::Within(a, b) => Span::to(a, b),
                Node::Any(why) => Span::any(why),
            };
            out.push(span);
        }
    }

    /// What dispatch `d` touches, each access once, into `out`; `spans` is
    /// room to work in. False where the program may touch anything.
    pub fn touch(&self, d: &Dispatch<'_>, spans: &mut Vec<Span>, out: &mut Vec<Touched>) -> bool {
        out.clear();
        if !self.complete {
            return false;
        }
        self.spans(d, spans);
        for a in &self.accesses {
            let range = a.span.map(|(offset, bytes)| {
                let o = spans[offset as usize];
                (o, u64::from(o.lo), u64::from(o.hi) + u64::from(bytes))
            });
            let at = match a.place {
                Place::Root(slot) => match range {
                    // No bound: from the address on, as far as what is there goes.
                    Some((o, ..)) if o.whole() => Where::Root { slot, from: 0, to: None },
                    Some((_, from, to)) => Where::Root { slot, from, to: Some(to) },
                    None => Where::Root { slot, from: 0, to: None },
                },
                Place::Heap(index) => {
                    let i = spans[index as usize];
                    if i.hi - i.lo >= MAX_SLOTS {
                        Where::Any(if i.why == 0 { why::OTHER } else { i.why })
                    } else {
                        let span = range.filter(|(o, ..)| !o.whole()).map(|(_, from, to)| (from, to));
                        Where::Heap { first: i.lo, last: i.hi, span }
                    }
                }
                Place::Title(lo, hi) => {
                    let (l, h) = (spans[lo as usize], spans[hi as usize]);
                    let (o, start, end) = range.unwrap_or((Span::any(why::OTHER), 0, 0));
                    // An access takes whole dwords.
                    let from = ((u64::from(h.lo) << 32 | u64::from(l.lo)) & !3) + start;
                    let to = (u64::from(h.hi) << 32 | u64::from(l.hi)) + end;
                    if l.whole() || o.whole() || to - from > MAX_TITLE {
                        let why = l.why | h.why | o.why;
                        Where::Any(if why == 0 { why::OTHER } else { why })
                    } else {
                        Where::Title { from, to }
                    }
                }
            };
            let t = Touched { write: a.write, kind: a.kind, at };
            if !out.contains(&t) {
                out.push(t);
            }
        }
        true
    }

    /// As words, for a cache.
    pub fn encode(&self) -> Vec<u32> {
        let [x, y, z] = self.threads;
        let mut w = vec![u32::from(self.complete), x, y, z, self.nodes.len() as u32, self.accesses.len() as u32];
        for &n in &self.nodes {
            let [t, a, b, c] = match n {
                Node::Const(x) => [0, x, 0, 0],
                Node::User(x) => [1, x, 0, 0],
                Node::Group(c) => [2, u32::from(c), 0, 0],
                Node::Local(c) => [3, u32::from(c), 0, 0],
                Node::Global(c) => [4, u32::from(c), 0, 0],
                Node::Flat => [5, 0, 0, 0],
                Node::Bin(op, a, b) => [6 | (op as u32) << 8, a, b, 0],
                Node::Cmp(p, a, b) => [7 | u32::from(p) << 8, a, b, 0],
                Node::Select(c, t, f) => [8, c, t, f],
                Node::Either(a, b) => [9, a, b, 0],
                Node::Within(a, b) => [10, a, b, 0],
                Node::Any(y) => [11, u32::from(y), 0, 0],
            };
            w.extend([t, a, b, c]);
        }
        for a in &self.accesses {
            let (p, x, y) = match a.place {
                Place::Root(s) => (0, u32::from(s), 0),
                Place::Heap(i) => (1, i, 0),
                Place::Title(l, h) => (2, l, h),
            };
            let flags = p | u32::from(a.write) << 8 | u32::from(a.kind == Kind::Texture) << 9 | u32::from(a.span.is_some()) << 10;
            let (o, b) = a.span.unwrap_or((0, 0));
            w.extend([flags, x, y, o, b]);
        }
        w
    }

    /// [`Reach::encode`]'s words back; `None` for anything it does not write.
    pub fn decode(w: &[u32]) -> Option<Reach> {
        let [complete, x, y, z, nodes, accesses, rest @ ..] = w else { return None };
        let (nodes, accesses) = (*nodes as usize, *accesses as usize);
        if *complete > 1 || nodes > MAX_NODES || accesses > MAX_ACCESSES || rest.len() != nodes * 4 + accesses * 5 {
            return None;
        }
        let (n, a) = rest.split_at(nodes * 4);
        let mut out = Reach { complete: *complete == 1, threads: [*x, *y, *z], ..Reach::default() };
        for (i, w) in n.chunks_exact(4).enumerate() {
            let earlier = |x: u32| ((x as usize) < i).then_some(x);
            let dim = |x: u32| (x < 3).then_some(x as u8);
            out.nodes.push(match (w[0] & 0xff, w[0] >> 8) {
                (0, 0) => Node::Const(w[1]),
                (1, 0) => Node::User(w[1]),
                (2, 0) => Node::Group(dim(w[1])?),
                (3, 0) => Node::Local(dim(w[1])?),
                (4, 0) => Node::Global(dim(w[1])?),
                (5, 0) => Node::Flat,
                (6, op) => Node::Bin(*BINS.get(op as usize)?, earlier(w[1])?, earlier(w[2])?),
                (7, p @ 32..=41) => Node::Cmp(p as u8, earlier(w[1])?, earlier(w[2])?),
                (8, 0) => Node::Select(earlier(w[1])?, earlier(w[2])?, earlier(w[3])?),
                (9, 0) => Node::Either(earlier(w[1])?, earlier(w[2])?),
                (10, 0) => Node::Within(w[1], w[2]),
                (11, 0) => Node::Any(u8::try_from(w[1]).ok()?),
                _ => return None,
            });
        }
        for w in a.chunks_exact(5) {
            let node = |x: u32| ((x as usize) < nodes).then_some(x);
            let place = match w[0] & 0xff {
                0 => Place::Root(u8::try_from(w[1]).ok()?),
                1 => Place::Heap(node(w[1])?),
                2 => Place::Title(node(w[1])?, node(w[2])?),
                _ => return None,
            };
            let flag = |b: u32| w[0] >> b & 1 != 0;
            out.accesses.push(Access {
                write: flag(8),
                kind: if flag(9) { Kind::Texture } else { Kind::Buffer },
                place,
                span: if flag(10) { Some((node(w[3])?, w[4])) } else { None },
            });
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rng(seed: &mut u64) -> u32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 11) as u32
    }

    /// A number of the kinds that break interval arithmetic: small, a power
    /// of two or beside one, near the top, or any.
    fn number(seed: &mut u64) -> u32 {
        let x = rng(seed);
        match x % 6 {
            0 => rng(seed) % 9,
            1 => 1u32.wrapping_shl(rng(seed)),
            2 => 1u32.wrapping_shl(rng(seed)).wrapping_sub(1),
            3 => u32::MAX - rng(seed) % 9,
            4 => !(1u32.wrapping_shl(rng(seed)).wrapping_sub(1)),
            _ => rng(seed),
        }
    }

    /// Every operation's span holds what the operation gives for values of
    /// its operands' spans: 400,000 random spans, eight values of each.
    #[test]
    fn a_span_holds_every_value_its_operands_give() {
        let mut seed = 0x9E37_79B9_7F4A_7C15;
        for round in 0..400_000u32 {
            let mut span = |seed: &mut u64| {
                let (a, b) = (number(seed), if rng(seed) % 3 == 0 { None } else { Some(rng(seed) % 200) });
                match b {
                    None => {
                        let c = number(seed);
                        Span::to(a.min(c), a.max(c))
                    }
                    Some(n) => Span::to(a, a.saturating_add(n)),
                }
            };
            let (a, b) = (span(&mut seed), span(&mut seed));
            let op = BINS[round as usize % BINS.len()];
            let (r, p) = (bin(op, a, b), 32 + (round % 10) as u8);
            let c = compare(p, a, b);
            for k in 0..8 {
                let mut pick = |s: Span| match k {
                    0 => s.lo,
                    1 => s.hi,
                    _ => s.lo + ((u64::from(rng(&mut seed)) * (u64::from(s.hi - s.lo) + 1)) >> 32) as u32,
                };
                let (x, y) = (pick(a), pick(b));
                if let Some(v) = exact(op, x, y) {
                    assert!(r.lo <= v && v <= r.hi, "{op:?} {x:#x} {y:#x} = {v:#x} outside {r:x?} of {a:x?} {b:x?}");
                } else {
                    // A division by 0 or a shift past 31: the GPU's own answer.
                    assert!(r.whole(), "{op:?} {x:#x} {y:#x} has no answer, {r:x?}");
                }
                let holds = match p {
                    32 => x == y,
                    33 => x != y,
                    34 => x > y,
                    35 => x >= y,
                    36 => x < y,
                    37 => x <= y,
                    38 => x as i32 > y as i32,
                    39 => x as i32 >= y as i32,
                    40 => (x as i32) < y as i32,
                    _ => x as i32 <= y as i32,
                };
                assert!(c.lo <= u32::from(holds) && u32::from(holds) <= c.hi, "{p} {x:#x} {y:#x} {holds} outside {c:?}");
            }
        }
    }

    fn touched(r: &Reach, user: &[u32], groups: Option<[u32; 3]>) -> Vec<Touched> {
        let (mut spans, mut out) = (Vec::new(), Vec::new());
        assert!(r.touch(&Dispatch { user, groups }, &mut spans, &mut out));
        out
    }

    /// A pointer in root constants plus 16 bytes a lane, as `add` with its
    /// carry: the range is told, also where every sum carries into the high
    /// dword; one that may or may not carry is not.
    #[test]
    fn a_pointer_plus_a_lanes_offset_is_a_range() {
        let r = Reach {
            nodes: vec![
                Node::User(0),
                Node::User(1),
                Node::Global(0),
                Node::Const(16),
                Node::Bin(Bin::Mul, 2, 3),
                Node::Bin(Bin::Add, 0, 4),
                Node::Cmp(36, 5, 0),
                Node::Bin(Bin::Add, 1, 6),
                Node::Const(0),
            ],
            accesses: vec![Access { write: true, kind: Kind::Buffer, place: Place::Title(5, 7), span: Some((8, 16)) }],
            threads: [8, 8, 1],
            complete: true,
        };
        let one = |user: &[u32], groups| touched(&r, user, groups)[0].at;
        assert_eq!(one(&[0x1000, 7], Some([4, 1, 1])), Where::Title { from: 0x7_0000_1000, to: 0x7_0000_1000 + 32 * 16 });
        // The range runs across a 4 GiB line: the low dword may be anything.
        assert_eq!(one(&[0xFFFF_FF00, 7], Some([4, 1, 1])), Where::Any(why::WRAPS));
        // The GPU says how many groups: as many as the host lets through.
        assert_eq!(one(&[0x1000, 7], None), Where::Title { from: 0x7_0000_1000, to: 0x7_0000_1000 + (1 << 20) * 8 * 16 });
    }

    #[test]
    fn what_no_arithmetic_bounds_is_any() {
        let nodes = vec![Node::Any(why::DATA), Node::Const(63), Node::Bin(Bin::And, 0, 1), Node::Const(4), Node::Bin(Bin::Add, 2, 3)];
        let access = |place| Access { write: false, kind: Kind::Texture, place, span: None };
        let r = Reach { nodes, accesses: vec![access(Place::Heap(0)), access(Place::Heap(4)), Access { write: true, ..access(Place::Title(0, 1)) }], threads: [1; 3], complete: true };
        let t = touched(&r, &[], None);
        assert_eq!(t[0].at, Where::Any(why::DATA));
        assert_eq!(t[1].at, Where::Heap { first: 4, last: 67, span: None }, "a masked index is a few slots");
        assert!(matches!(t[2].at, Where::Any(w) if w & why::DATA != 0));
        let mut out = vec![t[0]];
        assert!(!Reach::default().touch(&Dispatch { user: &[], groups: None }, &mut Vec::new(), &mut out));
        assert!(out.is_empty());
    }

    #[test]
    fn words_come_back_as_they_were_and_others_do_not() {
        let mut r = Reach {
            nodes: vec![Node::Const(9), Node::User(3), Node::Group(1), Node::Local(2), Node::Global(0), Node::Flat, Node::Within(1, 5), Node::Any(3)],
            accesses: vec![
                Access { write: true, kind: Kind::Texture, place: Place::Heap(1), span: None },
                Access { write: false, kind: Kind::Buffer, place: Place::Root(7), span: Some((2, 12)) },
                Access { write: false, kind: Kind::Buffer, place: Place::Title(1, 2), span: Some((0, 4)) },
            ],
            threads: [8, 8, 1],
            complete: true,
        };
        r.nodes.extend(BINS.map(|b| Node::Bin(b, 1, 2)));
        r.nodes.extend([Node::Cmp(36, 1, 2), Node::Select(8, 1, 2), Node::Either(1, 2)]);
        let w = r.encode();
        assert_eq!(Reach::decode(&w), Some(r));
        assert_eq!(Reach::decode(&w[..w.len() - 1]), None);
        // An operand that is no earlier node.
        let bad = Reach { nodes: vec![Node::Either(0, 0)], accesses: vec![], threads: [1; 3], complete: true };
        assert_eq!(Reach::decode(&bad.encode()), None);
    }
}
