//! [`Reach`] of a lowered compute program: every access its code makes to a
//! resource of the title, and the arithmetic of where, out of the finished
//! module (`emit::Options::reach`).
//!
//! Resources are touched only by `dx.op` calls that take a handle, so the
//! walk is over those: none can be missed, and one it does not know leaves
//! the program's reach incomplete. The host's own tables and bitmaps
//! (spaces of their own) and samplers are no title memory and are left out,
//! and so are acceleration structures, which no compute program writes.

use std::collections::{HashMap, HashSet};

use super::{Bin, Cast, Const, Module, Op, Ty, TypeDef, V};
use crate::emit::shader::{HEAP_VIEWS, MEMORY_SPACE, NULL_STRUCTURE_VIEW, ROOT_CBV_SPACE, USER_DATA_SPACE, VIEW_STRIDES};
use crate::emit::{ROOT_SRV_VIEW, ROOT_UAV_VIEW, ROOT_VIEW_OFFSET, UserData};
use crate::native::RootType;
use crate::reach::{self, Access, Bin as Do, Kind, MAX_ACCESSES, MAX_NODES, Node, Place, Reach, why};

#[cfg(test)]
pub(crate) mod check;

/// Slots from here on in [`ROOT_CBV_SPACE`] are the host's, not root
/// parameters.
const HOST_SLOTS: u64 = 240;
/// A title address no memory has, which stands for the host's lock words.
const LOCKS: u32 = 4;
/// Most phis followed for the values that reach one, most places one heap
/// index may come from, and the depth of arithmetic followed.
const PHIS: usize = 512;
const LEAVES: usize = 16;
const DEPTH: u32 = 400;

/// An access of title memory at an address of the program's own
/// (`lower::Lower::memory`), by the handle it goes through: the address's
/// dwords and its byte offset in that handle's view.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pointer {
    pub lo: V,
    pub hi: V,
    pub given: V,
}

/// What a handle names.
enum Source {
    /// Nothing of the title's.
    Host,
    /// The view of root parameter `n`, as its descriptor.
    Root(u8),
    /// The resource heap at an index.
    Heap(V),
    Pointer(Pointer),
    Unknown,
}

struct Walk<'a> {
    m: &'a Module,
    user: &'a [UserData],
    out: Reach,
    ids: HashMap<Node, u32>,
    known: HashMap<V, u32>,
    on_path: HashSet<V>,
    /// A hand-over's value, by what each thread handed over itself.
    handed: HashMap<V, V>,
}

impl Module {
    /// An access at title address `(hi:lo)` goes through `handle`, at byte `given` there.
    pub fn points(&mut self, handle: V, lo: V, hi: V, given: V) {
        self.pointers.insert(handle, Pointer { lo, hi, given });
    }

    /// What the module touches as it stands, for a compute program of
    /// `threads` threads a group whose user data is `user`.
    pub fn reach(&self, threads: [u32; 3], user: &[UserData]) -> Reach {
        let handed = self.meetings.iter().filter_map(|m| m.first).map(|f| (f.value, f.own)).collect();
        let mut w = Walk {
            m: self,
            user,
            out: Reach { complete: true, threads, ..Reach::default() },
            ids: HashMap::new(),
            known: HashMap::new(),
            on_path: HashSet::new(),
            handed,
        };
        let live = self.live();
        let mut seen: HashSet<Access> = HashSet::new();
        // Reads and writes of a root view at constant offsets: one range.
        let mut fixed: HashMap<(bool, u8), (u32, u32)> = HashMap::new();
        for b in &self.blocks {
            for &i in b.body.iter().filter(|&&i| live[i as usize]) {
                let Op::Call(f, args) = &self.insts[i as usize].op else { continue };
                let name = self.funcs[*f as usize].name.strip_prefix("dx.op.").unwrap_or("");
                if !w.call(name, args, &mut seen) {
                    w.out.complete = false;
                    return w.out;
                }
            }
        }
        let mut list: Vec<Access> = Vec::new();
        for a in seen {
            if let (Place::Root(slot), Some((offset, bytes))) = (a.place, a.span)
                && let Node::Const(at) = w.out.nodes[offset as usize]
                && let Some(end) = at.checked_add(bytes)
            {
                fixed.entry((a.write, slot)).and_modify(|r| *r = (r.0.min(at), r.1.max(end))).or_insert((at, end));
            } else {
                list.push(a);
            }
        }
        for ((write, slot), (from, to)) in fixed {
            let offset = w.node(Node::Const(from));
            list.push(Access { write, kind: Kind::Buffer, place: Place::Root(slot), span: Some((offset, to - from)) });
        }
        if list.len() > MAX_ACCESSES {
            // Coarser: whole views.
            let whole: HashSet<Access> =
                list.iter().map(|a| if matches!(a.place, Place::Title(..)) { *a } else { Access { span: None, ..*a } }).collect();
            list = whole.into_iter().collect();
        }
        w.out.complete = list.len() <= MAX_ACCESSES;
        list.truncate(MAX_ACCESSES);
        // The same words for the same program.
        list.sort_by_key(|a| {
            let place = match a.place {
                Place::Root(s) => (0, u32::from(s), 0),
                Place::Heap(i) => (1, i, 0),
                Place::Title(l, h) => (2, l, h),
            };
            (a.write, place, a.kind == Kind::Texture, a.span)
        });
        w.out.accesses = list;
        w.out
    }

    /// The `dx.op` call `h` is, by its name without the prefix.
    fn dx_op(&self, v: V) -> Option<(&str, &[V])> {
        let V::Inst(i) = v else { return None };
        let Op::Call(f, args) = &self.insts[i as usize].op else { return None };
        Some((self.funcs[*f as usize].name.strip_prefix("dx.op.")?, args))
    }

    fn is_handle(&self, t: Ty) -> bool {
        matches!(&self.types[t.0 as usize], TypeDef::Struct(Some(n), _) if n == "dx.types.Handle")
    }

    /// The kind and flags an `annotateHandle` gives.
    fn props(&self, v: V) -> Option<u32> {
        let V::Const(i) = v else { return None };
        let Const::Aggregate(fields) = &self.consts[i as usize].1 else { return None };
        self.int_value(V::Const(*fields.first()?)).map(|x| x as u32)
    }
}

impl Walk<'_> {
    /// Notes what one call touches; false where that cannot be told.
    fn call(&mut self, name: &str, args: &[V], seen: &mut HashSet<Access>) -> bool {
        if name.starts_with("createHandle") || name.starts_with("annotateHandle") {
            return true;
        }
        // Sizes and levels are the view's, not the memory's.
        if name.starts_with("getDimensions") || name.starts_with("calculateLOD") {
            return true;
        }
        let handles: Vec<V> = args.iter().copied().filter(|&a| self.m.is_handle(self.m.type_of(a))).collect();
        for h in handles {
            let Some(("annotateHandle", a)) = self.m.dx_op(h) else { return false };
            let Some(props) = a.get(2).and_then(|&p| self.m.props(p)) else { return false };
            let kind = match props & 0xFF {
                // A sampler, an acceleration structure.
                14 | 16 => continue,
                1..=9 => Kind::Texture,
                10..=13 => Kind::Buffer,
                _ => return false,
            };
            let source = self.source(h, a[1]);
            if matches!(source, Source::Host) {
                // The locks of 64-bit atomics are for the lanes of one
                // dispatch: two that take them are kept apart.
                if name.starts_with("atomicCompareExchange") {
                    let (lo, hi) = (self.node(Node::Const(LOCKS)), self.node(Node::Const(0)));
                    seen.insert(Access { write: true, kind: Kind::Buffer, place: Place::Title(lo, hi), span: Some((hi, 4)) });
                }
                continue;
            }
            let word = name.ends_with(".i32") || name.ends_with(".f32");
            let op = name.split('.').next().unwrap_or("");
            // Writes, and where in a raw buffer: the byte offset's argument
            // and how many bytes from there.
            let mask = |w: &Self, at: usize| {
                let bits = args.get(at).and_then(|&m| w.m.int_value(m)).map_or(0xF, |m| m as u32 & 0xF);
                4 * (32 - bits.leading_zeros())
            };
            let (write, at) = match op {
                "cbufferLoadLegacy" => (false, args.get(2).map(|&row| (row, 16, 16))),
                "rawBufferLoad" => (false, args.get(2).map(|&x| (x, 1, mask(self, 4)))),
                "rawBufferStore" => (true, args.get(2).map(|&x| (x, 1, mask(self, 8)))),
                "bufferLoad" | "textureLoad" => (false, None),
                _ if op.starts_with("sample") || op.starts_with("textureGather") => (false, None),
                "bufferStore" | "textureStore" => (true, None),
                "atomicBinOp" => (true, args.get(3).map(|&x| (x, 1, 4))),
                "atomicCompareExchange" => (true, args.get(2).map(|&x| (x, 1, 4))),
                _ => return false,
            };
            // Only raw buffers and constant buffers take bytes.
            let at = at.filter(|_| word && matches!(props & 0xFF, 11 | 13));
            let mut note = |place, span| {
                seen.insert(Access { write, kind, place, span });
                true
            };
            let ok = match source {
                Source::Host => true,
                Source::Unknown => false,
                Source::Root(slot) => {
                    let span = at.map(|(x, scale, bytes)| {
                        let x = self.value(x, 0);
                        if scale == 1 {
                            return (x, bytes);
                        }
                        // A constant buffer's rows: 4096 at most, of 16 bytes.
                        let (last, k) = (self.node(Node::Const(4095)), self.node(Node::Const(scale)));
                        let x = self.bin(Do::UMin, x, last);
                        (self.bin(Do::Mul, x, k), bytes)
                    });
                    note(Place::Root(slot), span)
                }
                Source::Heap(index) => {
                    let mut leaves = Vec::new();
                    self.leaves(index, &mut leaves);
                    for leaf in leaves {
                        // A root view read through the heap: the offset has
                        // the root address's own in it.
                        if let Some(root) = self.root_view(leaf) {
                            let span = at.and_then(|(x, _, bytes)| self.rest_of(x, root.offset).map(|x| (x, bytes)));
                            note(Place::Root(root.slot), span);
                        } else {
                            // The view's own bounds hold every access.
                            let index = self.value(leaf, 0);
                            note(Place::Heap(index), None);
                        }
                    }
                    true
                }
                Source::Pointer(p) => match at.and_then(|(x, _, bytes)| self.rest_of(x, Some(Term::Value(p.given))).map(|x| (x, bytes))) {
                    Some(span) => {
                        let (lo, hi) = (self.value(p.lo, 0), self.value(p.hi, 0));
                        note(Place::Title(lo, hi), Some(span))
                    }
                    None => false,
                },
            };
            if !ok {
                return false;
            }
        }
        true
    }

    fn source(&self, annotated: V, h: V) -> Source {
        if let Some(&p) = self.m.pointers.get(&annotated) {
            return Source::Pointer(p);
        }
        // The dwords of a read that lie on the next page: the read is noted
        // through its first page's handle.
        if self.m.page_tails.contains(&annotated) {
            return Source::Host;
        }
        match self.m.dx_op(h) {
            Some((n, a)) if n.starts_with("createHandleFromHeap") => a.get(1).map_or(Source::Unknown, |&i| Source::Heap(i)),
            Some((n, a)) if n.starts_with("createHandleFromBinding") => match a.get(1).and_then(|&b| self.m.binding(b)) {
                Some([_, _, space, _]) if space == u64::from(USER_DATA_SPACE) || space == u64::from(MEMORY_SPACE) => Source::Host,
                Some([low, high, space, _]) if space == u64::from(ROOT_CBV_SPACE) && low == high => {
                    if low == u64::from(VIEW_STRIDES) {
                        Source::Host
                    } else if low < HOST_SLOTS {
                        Source::Root(low as u8)
                    } else {
                        Source::Unknown
                    }
                }
                _ => Source::Unknown,
            },
            _ => Source::Unknown,
        }
    }

    /// The indices a heap index is picked from. The last slots of the heap
    /// are the host's null views and the slots before them are null: what
    /// the clamp and the guards put in an index's place touches nothing.
    fn leaves(&self, index: V, out: &mut Vec<V>) {
        let null = |v: V| self.m.int_value(v).is_some_and(|x| (i64::from(NULL_STRUCTURE_VIEW)..i64::from(HEAP_VIEWS)).contains(&x));
        let (mut work, mut met) = (vec![index], HashSet::new());
        while let Some(v) = work.pop() {
            if !met.insert(v) || null(v) || self.undef(v) {
                continue;
            }
            let V::Inst(i) = v else {
                out.push(v);
                continue;
            };
            match &self.m.insts[i as usize].op {
                Op::Select(_, t, f) => work.extend([*t, *f]),
                Op::Phi(from) => work.extend(from.iter().map(|x| x.0)),
                _ => out.push(v),
            }
            if out.len() > LEAVES || met.len() > PHIS {
                // Too many to name one by one: all at once.
                *out = vec![index];
                return;
            }
        }
    }

    fn undef(&self, v: V) -> bool {
        matches!(v, V::Const(i) if self.m.consts[i as usize].1 == Const::Undef)
    }

    /// The dword of user data `v` is.
    fn user_dword(&self, v: V) -> Option<u32> {
        let V::Inst(i) = v else { return None };
        let Op::Extract(from, field) = self.m.insts[i as usize].op else { return None };
        let (name, args) = self.m.dx_op(from)?;
        if !name.starts_with("cbufferLoadLegacy.") {
            return None;
        }
        let (_, handle) = self.m.dx_op(args[1]).filter(|(n, _)| n.starts_with("annotateHandle"))?;
        let (n, bound) = self.m.dx_op(handle[1])?;
        let [_, _, space, class] = self.m.binding(*bound.get(1)?)?;
        let row = u32::try_from(self.m.int_value(args[2])?).ok()?;
        (n.starts_with("createHandleFromBinding") && space == u64::from(USER_DATA_SPACE) && class == 2).then_some(row * 4 + field)
    }

    /// The root parameter whose view's heap index `v` is, and its offset's
    /// dword.
    fn root_view(&self, v: V) -> Option<RootView> {
        let k = self.user_dword(v)?;
        let of = |k: u32, view: bool| {
            self.user.iter().find(|u| {
                u.index == k
                    && u.root == RootType::Descriptor
                    && if view { u.dword == ROOT_SRV_VIEW || u.dword == ROOT_UAV_VIEW } else { u.dword == ROOT_VIEW_OFFSET }
            })
        };
        let slot = of(k, true)?.slot;
        let offset = of(k + 1, false).filter(|u| u.slot == slot).map(|u| u.index);
        Some(RootView { slot, offset: offset.map(Term::User) })
    }

    /// The sum `x` without the one term `of` in it; `None` where that term
    /// is not there exactly once.
    fn rest_of(&mut self, x: V, of: Option<Term>) -> Option<u32> {
        let of = of?;
        let (mut work, mut rest, mut met) = (vec![x], Vec::new(), 0);
        while let Some(v) = work.pop() {
            let is = match of {
                Term::Value(t) => v == t,
                Term::User(k) => self.user_dword(v) == Some(k),
            };
            if is {
                met += 1;
                continue;
            }
            if let V::Inst(i) = v {
                match self.m.insts[i as usize].op {
                    Op::Bin(Bin::Add, a, b) => {
                        work.extend([a, b]);
                        if work.len() > 32 {
                            return None;
                        }
                        continue;
                    }
                    // The dword a smaller field lies in.
                    Op::Bin(Bin::And, a, b) if self.m.int_value(b).map(|x| x as u32) == Some(!3) && met == 0 && rest.is_empty() && work.is_empty() => {
                        work.push(a);
                        continue;
                    }
                    _ => {}
                }
            }
            rest.push(v);
        }
        if met != 1 {
            return None;
        }
        let mut sum = self.node(Node::Const(0));
        for v in rest {
            let v = self.value(v, 0);
            sum = self.bin(Do::Add, sum, v);
        }
        Some(sum)
    }

    fn node(&mut self, n: Node) -> u32 {
        if let Some(&i) = self.ids.get(&n) {
            return i;
        }
        // Room is kept for the one value that says nothing is known.
        let n = if self.out.nodes.len() + 1 >= MAX_NODES { Node::Any(why::OTHER) } else { n };
        if let Some(&i) = self.ids.get(&n) {
            return i;
        }
        let i = self.out.nodes.len() as u32;
        self.out.nodes.push(n);
        self.ids.insert(n, i);
        i
    }

    fn bin(&mut self, op: Do, a: u32, b: u32) -> u32 {
        let n = |w: &Self, i: u32| w.out.nodes[i as usize];
        match (op, n(self, a), n(self, b)) {
            (op, Node::Const(x), Node::Const(y)) if let Some(r) = reach::exact(op, x, y) => self.node(Node::Const(r)),
            (Do::Add, Node::Const(0), _) => b,
            (Do::Add, _, Node::Const(0)) => a,
            _ => self.node(Node::Bin(op, a, b)),
        }
    }

    fn any(&mut self, why: u8) -> u32 {
        self.node(Node::Any(why))
    }

    /// The node of value `v`: a 32-bit number, a float's bits or a
    /// condition; any value for what is none of them.
    fn value(&mut self, v: V, depth: u32) -> u32 {
        let v = self.handed.get(&v).copied().unwrap_or(v);
        if let Some(&n) = self.known.get(&v) {
            return n;
        }
        // A value that takes itself in: a loop's. (Phis alone never do, below.)
        if depth > DEPTH || !self.on_path.insert(v) {
            return self.any(if depth > DEPTH { why::OTHER } else { why::LOOP });
        }
        let n = self.make(v, depth + 1);
        self.on_path.remove(&v);
        self.known.insert(v, n);
        n
    }

    fn make(&mut self, v: V, depth: u32) -> u32 {
        let bits = |m: &Module, v: V| match m.types[m.type_of(v).0 as usize] {
            TypeDef::Int(1) => 1,
            TypeDef::Int(32) | TypeDef::Float => 32,
            _ => 0,
        };
        let size = bits(self.m, v);
        if size == 0 {
            return self.any(why::OTHER);
        }
        let i = match v {
            V::Const(c) => {
                return match self.m.consts[c as usize].1 {
                    Const::Int(x) => self.node(Node::Const(if size == 1 { x as u32 & 1 } else { x as u32 })),
                    Const::Float(x) => self.node(Node::Const(x)),
                    _ => self.any(why::OTHER),
                };
            }
            V::Inst(i) => i,
            _ => return self.any(why::OTHER),
        };
        if let Some(k) = self.user_dword(v) {
            return self.node(Node::User(k));
        }
        let m = self.m;
        let int = |v: V| matches!(m.types[m.type_of(v).0 as usize], TypeDef::Int(_));
        match &m.insts[i as usize].op {
            &Op::Bin(op, a, b) if int(v) => {
                let to = match op {
                    Bin::And => Do::And,
                    Bin::Or => Do::Or,
                    Bin::Xor => Do::Xor,
                    // One bit's sums are not 32 bits'.
                    _ if size == 1 => return self.any(why::OTHER),
                    Bin::Add => Do::Add,
                    Bin::Sub => Do::Sub,
                    Bin::Mul => Do::Mul,
                    Bin::UDiv => Do::UDiv,
                    Bin::URem => Do::URem,
                    Bin::Shl => Do::Shl,
                    Bin::LShr => Do::LShr,
                    Bin::AShr => Do::AShr,
                    Bin::SDiv => return self.any(why::OTHER),
                };
                let (a, b) = (self.value(a, depth), self.value(b, depth));
                self.bin(to, a, b)
            }
            &Op::Cmp(p @ 32..=41, a, b) if bits(m, a) == 32 && int(a) => {
                let (a, b) = (self.value(a, depth), self.value(b, depth));
                self.node(Node::Cmp(p, a, b))
            }
            Op::Cmp(..) => self.node(Node::Within(0, 1)),
            &Op::Cast(Cast::Bitcast, a) if bits(m, a) == 32 => self.value(a, depth),
            &Op::Cast(Cast::ZExt, a) if bits(m, a) == 1 && size == 32 => self.value(a, depth),
            &Op::Cast(Cast::SExt, a) if bits(m, a) == 1 && size == 32 => {
                let (a, all, zero) = (self.value(a, depth), self.node(Node::Const(u32::MAX)), self.node(Node::Const(0)));
                self.node(Node::Select(a, all, zero))
            }
            &Op::Select(c, t, f) => {
                // The compare of a minimum or maximum.
                if let V::Inst(k) = c
                    && let Op::Cmp(p @ 34..=37, a, b) = m.insts[k as usize].op
                    && ((t, f) == (a, b) || (t, f) == (b, a))
                {
                    let above = p <= 35;
                    let op = if above == ((t, f) == (a, b)) { Do::UMax } else { Do::UMin };
                    let (a, b) = (self.value(a, depth), self.value(b, depth));
                    return self.bin(op, a, b);
                }
                // A value no lane has is no value it may have.
                match (self.undef(t), self.undef(f)) {
                    (true, false) => return self.value(f, depth),
                    (false, true) => return self.value(t, depth),
                    _ => {}
                }
                let (c, t, f) = (self.value(c, depth), self.value(t, depth), self.value(f, depth));
                if t == f { t } else { self.node(Node::Select(c, t, f)) }
            }
            Op::Phi(_) => {
                // Every value that comes in through phis alone, so that one a
                // loop only carries along is itself.
                let (mut work, mut met, mut from) = (vec![v], HashSet::new(), Vec::new());
                while let Some(x) = work.pop() {
                    if self.undef(x) || !met.insert(x) {
                        continue;
                    }
                    if met.len() > PHIS {
                        return self.any(why::OTHER);
                    }
                    match x {
                        V::Inst(k) if let Op::Phi(inc) = &m.insts[k as usize].op => work.extend(inc.iter().map(|x| x.0)),
                        _ => from.push(x),
                    }
                }
                let mut out: Option<u32> = None;
                for x in from {
                    let x = self.value(x, depth);
                    out = Some(match out {
                        None => x,
                        Some(o) if o == x => o,
                        Some(o) => self.node(Node::Either(o, x)),
                    });
                }
                out.unwrap_or_else(|| self.any(why::OTHER))
            }
            &Op::Extract(from, _) => {
                let why = match m.dx_op(from) {
                    Some((n, _)) if n.starts_with("cbufferLoad") => why::CONSTANTS,
                    Some((n, _)) if ["rawBuffer", "buffer", "texture", "sample"].iter().any(|p| n.starts_with(p)) => why::DATA,
                    _ => why::OTHER,
                };
                self.any(why)
            }
            Op::Load(_) | Op::AtomicRmw(..) | Op::CmpXchg(..) => self.any(why::LANES),
            Op::Call(..) => {
                let Some((name, args)) = m.dx_op(v) else { return self.any(why::OTHER) };
                let dim = |k: usize| args.get(k).and_then(|&c| m.int_value(c)).filter(|c| (0..3).contains(c)).map(|c| c as u8);
                let code = args.first().and_then(|&c| m.int_value(c)).unwrap_or(-1);
                match name {
                    "threadId.i32" | "groupId.i32" | "threadIdInGroup.i32" => match dim(1) {
                        Some(c) if name == "threadId.i32" => self.node(Node::Global(c)),
                        Some(c) if name == "groupId.i32" => self.node(Node::Group(c)),
                        Some(c) => self.node(Node::Local(c)),
                        None => self.any(why::OTHER),
                    },
                    "flattenedThreadIdInGroup.i32" => self.node(Node::Flat),
                    // At most 128 lanes to a wave.
                    "waveGetLaneIndex" => self.node(Node::Within(0, 127)),
                    "waveGetLaneCount" => self.node(Node::Within(1, 128)),
                    // Another lane's value is one of the values any lane has.
                    "waveReadLaneFirst.i32" | "waveReadLaneAt.i32" => self.value(args[1], depth),
                    "binary.i32" if code == 39 || code == 40 => {
                        let (a, b) = (self.value(args[1], depth), self.value(args[2], depth));
                        self.bin(if code == 39 { Do::UMax } else { Do::UMin }, a, b)
                    }
                    "tertiary.i32" if code == 48 || code == 49 => {
                        let [a, b, c] = [1, 2, 3].map(|k| self.value(args[k], depth));
                        let x = self.bin(Do::Mul, a, b);
                        self.bin(Do::Add, x, c)
                    }
                    // Of a field, its width: `width` bits from bit `offset` on.
                    "tertiary.i32" if code == 52 => match m.int_value(args[1]) {
                        Some(w @ 1..=31) => {
                            let mask = self.node(Node::Const((1 << w) - 1));
                            let x = match m.int_value(args[2]) {
                                Some(at @ 0..=31) => {
                                    let (x, at) = (self.value(args[3], depth), self.node(Node::Const(at as u32)));
                                    self.bin(Do::LShr, x, at)
                                }
                                _ => self.any(why::OTHER),
                            };
                            self.bin(Do::And, x, mask)
                        }
                        _ => self.any(why::OTHER),
                    },
                    // Bits set in a dword.
                    "unaryBits.i32" if code == 31 => self.node(Node::Within(0, 32)),
                    _ if name.starts_with("wave") || name.starts_with("quad") => self.any(why::LANES),
                    _ => self.any(why::OTHER),
                }
            }
            _ => self.any(why::OTHER),
        }
    }
}

struct RootView {
    slot: u8,
    offset: Option<Term>,
}

/// A term of a sum: this value, or this dword of user data.
enum Term {
    Value(V),
    User(u32),
}
