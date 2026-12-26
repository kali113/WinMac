//! `Options::first_reads` (mac, `WINMAC_UNFENCED_READS`): a compute program's reads of a texture that it also writes go
//! through a read-only view of it, where the program has not written it yet.
//!
//! Metal Shader Converter turns a texture with an unordered view into one that is read and written, and puts a fence
//! before each read of it, so that a thread sees what it wrote itself. Before the first write there is nothing to see:
//! the fence only keeps the compiler from reusing what it read before it, so more values stay in registers and spill.
//! The volumetric light's gathers read the last frame's light once, at the texel they then write.
//!
//! What changes: the handle of such a read is annotated once more, as a shader resource view of the same kind and
//! format. It is the same descriptor of the heap; the native backend's entry of a texture is the same for both views.
//!
//! A read is changed only where all of this is certain, and stays as it was otherwise:
//!
//! - **No write before it.** No path from the program's start to the read passes a store to that texture, an atomic on
//!   it, a barrier that orders such writes (after which a thread may look for what others wrote), or a call this module
//!   does not know. A write is of another texture only where its descriptor is another entry of the same table, by
//!   number. (Metal's fence is on the one texture view too. That a title puts one texture at two entries of a table and
//!   reads through the one what the same thread wrote through the other is taken not to happen.)
//! - **No write that could overtake it.** Without the fence nothing says that the read comes before a write that
//!   follows it: the two views may be taken for two textures. So each such write must need what was read (then it
//!   cannot be done first), or no path has both that write and something else the read's value decides.
//! - **A plain view.** One texture of one sample, from the heap, neither globally coherent nor ordered by the
//!   rasterizer, and a read that names no level.
//!
//! Works after the clean-up passes ([`super::opt`]) and leaves the other instructions alone.

use std::collections::{HashMap, HashSet};

use super::opt::Effect;
use super::{Bin, Const, Module, Op, Term, V, for_each_operand, successors};

/// The bits of a resource's first property word: an unordered view, one ordered by the rasterizer, a globally coherent
/// one, one with a counter.
const UNORDERED: i64 = 1 << 12;
const ORDERED: i64 = 1 << 13;
const COHERENT: i64 = 1 << 14;
const COUNTER: i64 = 1 << 15;
/// Its kinds that are textures of one sample: 1D, 2D, 3D, cube, and arrays of 1D, 2D and cube.
const KINDS: [i64; 7] = [1, 2, 4, 5, 6, 7, 9];
/// Its kinds that are buffers.
const BUFFERS: [i64; 3] = [10, 11, 12];
/// The bits of a barrier's mode that order writes through unordered views: of every group, and of the thread's own.
const ORDERS_WRITES: i64 = 2 | 4;

/// How many of a program's reads of textures it also writes go through a read-only view, and why the others do not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FirstReads {
    pub changed: usize,
    /// The texture may have been written before it.
    pub after_a_write: usize,
    /// A write that follows it could overtake it.
    pub before_a_free_write: usize,
    /// Its view says more than unordered.
    pub other_view: usize,
}

/// A descriptor's place: so many bytes into the table that starts at a value (`None`: into the heap itself).
#[derive(Clone, Copy, Debug)]
struct Place {
    table: Option<V>,
    bytes: i64,
}

/// A block, and the place of an instruction in it (its number of instructions: its end).
type Spot = (usize, usize);
/// Per instruction: those that read it (`None`: the branch at a block's end), and where they are.
type Users = HashMap<u32, Vec<(Option<u32>, Spot)>>;

/// What a call may write: a texture whose descriptor is at the place, or any (`None`).
type Written = Option<Place>;

impl Module {
    /// Makes the reads of the module notes read-only.
    pub(crate) fn first_reads(&mut self) -> FirstReads {
        let mut found = FirstReads::default();
        if self.blocks.is_empty() {
            return found;
        }
        let live = self.live();
        let effects = self.effects();
        let reached = self.reached_from(&[0], true);
        let blocks: Vec<usize> = (0..self.blocks.len()).filter(|&b| reached[b]).collect();
        let mut writes: Vec<(u32, Spot, Written)> = Vec::new();
        let mut reads: Vec<(u32, Spot, u32)> = Vec::new();
        for &b in &blocks {
            for (k, &i) in self.blocks[b].body.iter().enumerate() {
                if let Some(to) = self.writes_a_texture(i, &effects) {
                    writes.push((i, (b, k), to));
                } else if live[i as usize]
                    && let Some(h) = self.reads_unordered(i)
                {
                    if self.read_only(h).is_some() && self.names_no_level(i) {
                        reads.push((i, (b, k), h));
                    } else {
                        found.other_view += 1;
                    }
                }
            }
        }
        if reads.is_empty() {
            return found;
        }
        let users = self.users(&live, &blocks);
        // Blocks a path of at least one edge leads to, from each block asked about.
        let mut ways: HashMap<usize, Vec<bool>> = HashMap::new();
        let mut leads = |m: &Module, (b, k): Spot, (to, at): Spot| {
            b == to && k < at || ways.entry(b).or_insert_with(|| m.reached_from(&[b], false))[to]
        };
        let mut take = Vec::new();
        for &(r, at, h) in &reads {
            let place = self.place(V::Inst(h));
            let mine: Vec<_> = writes.iter().filter(|w| !self.apart(place, w.2)).collect();
            if mine.iter().any(|w| leads(self, w.1, at)) {
                found.after_a_write += 1;
                continue;
            }
            let (needs, decides) = self.follow(r, &users, &effects);
            let free: Vec<_> = mine.iter().filter(|w| !needs.contains(&w.0) && leads(self, at, w.1)).collect();
            // (A write that takes the value only at times decides something itself, and nothing before it.)
            let overtaken = free.iter().any(|w| {
                decides.iter().any(|&d| leads(self, w.1, d) || d != w.1 && leads(self, d, w.1))
            });
            if overtaken {
                found.before_a_free_write += 1;
                continue;
            }
            take.push((r, h));
        }
        found.changed = take.len();
        // One new handle for each old one, right behind it, so it is there wherever that is.
        let mut made: HashMap<u32, V> = HashMap::new();
        for (r, h) in take {
            let handle = match made.get(&h) {
                Some(&v) => v,
                None => {
                    let v = self.beside(h);
                    made.insert(h, v);
                    v
                }
            };
            // An unordered view has one level and its reads name none.
            let level = self.i32(0);
            if let Op::Call(_, args) = &mut self.insts[r as usize].op {
                args[1] = handle;
                args[2] = level;
            }
        }
        found
    }

    /// The blocks some path from `from` leads to; `from` themselves too if `with`, else only where a path leads back.
    fn reached_from(&self, from: &[usize], with: bool) -> Vec<bool> {
        let mut reached = vec![false; self.blocks.len()];
        let mut work = from.to_vec();
        if with {
            from.iter().for_each(|&b| reached[b] = true);
        }
        while let Some(b) = work.pop() {
            for &s in successors(self.term(b)).iter() {
                if !std::mem::replace(&mut reached[s], true) {
                    work.push(s);
                }
            }
        }
        reached
    }

    /// Per instruction: the live instructions of `blocks` that read it, with their places, and the blocks that branch
    /// on it.
    fn users(&self, live: &[bool], blocks: &[usize]) -> Users {
        let mut users = Users::new();
        for &b in blocks {
            let block = &self.blocks[b];
            let phis = block.phis.iter().map(|&i| (i, 0));
            for (i, k) in phis.chain(block.body.iter().enumerate().map(|(k, &i)| (i, k))) {
                if live[i as usize] {
                    for_each_operand(&self.insts[i as usize].op, |v| {
                        if let V::Inst(of) = v {
                            users.entry(of).or_default().push((Some(i), (b, k)));
                        }
                    });
                }
            }
            if let Some(Term::CondBr(V::Inst(of), ..)) = self.term(b) {
                users.entry(of).or_default().push((None, (b, block.body.len())));
            }
        }
        users
    }

    /// What cannot be worked out without what instruction `r` gives (not a choice that may fall on something else), and
    /// the places where that decides anything: stores, atomics, calls with an effect or that other lanes take part in,
    /// and branches.
    fn follow(&self, r: u32, users: &Users, effects: &[Effect]) -> (HashSet<u32>, Vec<Spot>) {
        let (mut needs, mut decides) = (HashSet::from([r]), Vec::new());
        let (mut made_of, mut work) = (HashSet::from([r]), vec![r]);
        while let Some(i) = work.pop() {
            for &(user, at) in users.get(&i).into_iter().flatten() {
                let Some(user) = user else {
                    decides.push(at);
                    continue;
                };
                if made_of.insert(user) {
                    work.push(user);
                    let decided = match &self.insts[user as usize].op {
                        Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => true,
                        Op::Call(f, _) => matches!(effects[*f as usize], Effect::Writes | Effect::Lanes),
                        _ => false,
                    };
                    if decided {
                        decides.push(at);
                    }
                }
            }
        }
        work.push(r);
        while let Some(i) = work.pop() {
            for user in users.get(&i).into_iter().flatten().filter_map(|u| u.0) {
                let needed = |v: V| matches!(v, V::Inst(i) if needs.contains(&i));
                let all = match &self.insts[user as usize].op {
                    Op::Select(c, a, b) => needed(*c) || needed(*a) && needed(*b),
                    Op::Phi(ins) => ins.iter().all(|x| needed(x.0)),
                    _ => true,
                };
                if all && needs.insert(user) {
                    work.push(user);
                }
            }
        }
        (needs, decides)
    }

    fn named_call(&self, i: u32) -> Option<(&str, &[V], u32)> {
        let Op::Call(f, args) = &self.insts[i as usize].op else { return None };
        let name = self.funcs[*f as usize].name.as_str();
        let name = name.strip_prefix("dx.op.").unwrap_or(name);
        Some((name.split('.').next().unwrap_or(name), args, *f))
    }

    /// What instruction `i` may write that a read of a texture must not be moved over, if anything. A call this does
    /// not know counts as a write of any texture.
    fn writes_a_texture(&self, i: u32, effects: &[Effect]) -> Option<Written> {
        let (name, args, f) = self.named_call(i)?;
        if effects[f as usize] != Effect::Writes {
            return None;
        }
        let handle = args.get(1).copied();
        let to = || handle.and_then(|h| self.place(h));
        match name {
            "textureStore" => Some(to()),
            "atomicBinOp" | "atomicCompareExchange" => {
                let buffer = handle.and_then(|h| self.kind(h)).is_some_and(|k| BUFFERS.contains(&(k & 0xff)));
                (!buffer).then(to)
            }
            "barrier" => {
                let orders = handle.and_then(|mode| self.int_value(mode)).is_none_or(|mode| mode & ORDERS_WRITES != 0);
                orders.then_some(None)
            }
            // Buffers, and the host's ray queries.
            "rawBufferStore" | "bufferStore" | "allocateRayQuery" => None,
            _ if name.starts_with("rayQuery_") => None,
            _ => Some(None),
        }
    }

    /// The handle of the unordered view of a texture that `i` reads a texel through.
    fn reads_unordered(&self, i: u32) -> Option<u32> {
        let (name, args, _) = self.named_call(i)?;
        let Some(&V::Inst(h)) = args.get(1) else { return None };
        (name == "textureLoad" && self.kind(V::Inst(h))? & UNORDERED != 0).then_some(h)
    }

    fn names_no_level(&self, i: u32) -> bool {
        let level = self.named_call(i).and_then(|(_, args, _)| args.get(2).copied());
        matches!(level, Some(V::Const(c)) if matches!(self.consts[c as usize].1, Const::Undef))
    }

    /// Where in the heap the descriptor of handle `h` is, as the lowering makes the index: a number, or a table's start
    /// (a value) and a number of bytes from there.
    fn place(&self, h: V) -> Option<Place> {
        let mut index = self.heap_handle_index(h)?;
        // An index past the heap is its last entry, which no table of the title's reaches.
        if let V::Inst(i) = index
            && let Op::Select(_, V::Const(_), within) = self.insts[i as usize].op
        {
            index = within;
        }
        if let Some(n) = self.int_value(index) {
            return Some(Place { table: None, bytes: n << 5 });
        }
        let V::Inst(i) = index else { return None };
        let Op::Bin(Bin::LShr, at, by) = self.insts[i as usize].op else { return None };
        if self.int_value(by) != Some(5) {
            return None;
        }
        if let V::Inst(i) = at
            && let Op::Bin(Bin::Add, table, n) = self.insts[i as usize].op
            && let Some(bytes) = self.int_value(n)
        {
            return Some(Place { table: Some(table), bytes });
        }
        Some(Place { table: Some(at), bytes: 0 })
    }

    /// Whether the two are certainly different entries of one table.
    fn apart(&self, a: Option<Place>, b: Option<Place>) -> bool {
        let (Some(a), Some(b)) = (a, b) else { return false };
        let one_table = match (a.table, b.table) {
            (None, None) => true,
            (Some(a), Some(b)) => self.alike(a, b, 8),
            _ => false,
        };
        // (Entries start at multiples of 32 bytes only if the table does; whole entries between them settle it.)
        one_table && (a.bytes - b.bytes).abs() >= 32
    }

    /// Whether `a` and `b` are one value, or made alike of root constants.
    fn alike(&self, a: V, b: V, depth: u32) -> bool {
        if a == b {
            return true;
        }
        let (V::Inst(x), V::Inst(y)) = (a, b) else { return false };
        if depth == 0 {
            return false;
        }
        match (&self.insts[x as usize].op, &self.insts[y as usize].op) {
            (Op::Extract(a, i), Op::Extract(b, j)) => i == j && self.alike(*a, *b, depth - 1),
            (Op::Bin(o, a, b), Op::Bin(p, c, d)) => o == p && self.alike(*a, *c, depth - 1) && self.alike(*b, *d, depth - 1),
            (Op::Call(f, a), Op::Call(g, b)) => {
                let pure = self.named_call(x).is_some_and(|(n, ..)| matches!(n, "cbufferLoadLegacy" | "createHandleFromBinding" | "annotateHandle"));
                f == g && pure && a.len() == b.len() && a.iter().zip(b).all(|(a, b)| self.alike(*a, *b, depth - 1))
            }
            _ => false,
        }
    }

    /// The first property word of annotated handle `h`.
    fn kind(&self, h: V) -> Option<i64> {
        let V::Inst(i) = h else { return None };
        let ("annotateHandle", args, _) = self.named_call(i)? else { return None };
        self.property(*args.get(2)?, 0)
    }

    /// Word `at` of the resource properties `props`.
    fn property(&self, props: V, at: usize) -> Option<i64> {
        let V::Const(c) = props else { return None };
        let Const::Aggregate(fields) = &self.consts[c as usize].1 else { return None };
        self.int_value(V::Const(*fields.get(at)?))
    }

    /// The first property word of a read-only view beside handle `h`, if `h` is a plain unordered view of a texture
    /// from the heap (module notes).
    fn read_only(&self, h: u32) -> Option<i64> {
        let kind = self.kind(V::Inst(h))?;
        let (_, args, _) = self.named_call(h)?;
        let Some(&V::Inst(of)) = args.get(1) else { return None };
        self.property(*args.get(2)?, 1)?;
        let plain = kind & UNORDERED != 0 && kind & (ORDERED | COHERENT) == 0 && KINDS.contains(&(kind & 0xff));
        (plain && self.named_call(of)?.0 == "createHandleFromHeap").then_some(kind & !(UNORDERED | COUNTER))
    }

    /// Handle `h` annotated as a read-only view, right after it.
    fn beside(&mut self, h: u32) -> V {
        let kind = self.read_only(h).expect("asked before");
        let ty = self.insts[h as usize].ty;
        let Op::Call(f, mut args) = self.insts[h as usize].op.clone() else { unreachable!("a call") };
        let props = self.type_of(args[2]);
        let format = self.property(args[2], 1).expect("asked before");
        let i32t = self.int(32);
        let words = [self.int_const(i32t, kind), self.int_const(i32t, format)];
        args[2] = self.aggregate(props, &words);
        let block = self.blocks.iter().position(|b| b.body.contains(&h)).expect("in a block");
        let v = self.push(block, ty, Op::Call(f, args));
        let body = &mut self.blocks[block].body;
        let new = body.pop().expect("just made");
        let at = body.iter().position(|&i| i == h).expect("there");
        body.insert(at + 1, new);
        v
    }
}

#[cfg(test)]
#[path = "first_reads_tests.rs"]
mod tests;
