//! [`Module::first_reads`] on made-up modules: what each rule leaves alone, and thousands of random programs whose
//! changed reads are answered as late, or as early, as nothing but the program itself forbids.

use std::cell::RefCell;
use std::rc::Rc;

use super::super::{Attr, Cast, Rmw, pred};
use super::*;

/// Where a descriptor is: an entry of the heap by number, or so many bytes into a table (a thread's own number stands
/// for the root constant that says where the table starts).
#[derive(Clone, Copy, Debug)]
enum At {
    Heap(u32),
    Table(u32, u32),
}

const PLAIN: u32 = 2 | 1 << 12;
const FORMAT: u32 = 0x409;

struct Made {
    m: Module,
    handles: Vec<V>,
    slots: V,
    load: V,
    store: V,
    barrier: V,
    atomic: V,
}

/// `blocks` blocks (0 is the entry, which makes the handles; each goes to the next), and a slot of shared memory.
fn made(blocks: usize, views: &[(At, u32)]) -> Made {
    let mut m = Module::default();
    let (i32t, f32t, i1, i8t, void) = (m.int(32), m.float(), m.int(1), m.int(8), m.void());
    let bytes = m.ptr(i8t);
    let handle = m.named_struct("dx.types.Handle", vec![bytes]);
    let two = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let texel = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
    let from_heap = m.func_ty(handle, vec![i32t, i32t, i1, i1]);
    let from_heap = m.function("dx.op.createHandleFromHeap", from_heap, Some(Attr::ReadNone), false);
    let annotate = m.func_ty(handle, vec![i32t, handle, two]);
    let annotate = m.function("dx.op.annotateHandle", annotate, Some(Attr::ReadNone), false);
    let load = m.func_ty(texel, vec![i32t, handle, i32t, i32t, i32t, i32t, i32t, i32t, i32t]);
    let load = m.function("dx.op.textureLoad.f32", load, Some(Attr::ReadOnly), false);
    let store = m.func_ty(void, vec![i32t, handle, i32t, i32t, i32t, f32t, f32t, f32t, f32t, i8t]);
    let store = m.function("dx.op.textureStore.f32", store, Some(Attr::NoUnwind), false);
    let barrier = m.func_ty(void, vec![i32t, i32t]);
    let barrier = m.function("dx.op.barrier", barrier, Some(Attr::NoDuplicate), false);
    let atomic = m.func_ty(i32t, vec![i32t, handle, i32t, i32t, i32t, i32t, i32t]);
    let atomic = m.function("dx.op.atomicBinOp.i32", atomic, Some(Attr::NoUnwind), false);
    let thread = m.func_ty(i32t, vec![i32t, i32t]);
    let thread = m.function("dx.op.threadId.i32", thread, Some(Attr::ReadNone), false);
    (0..blocks).for_each(|_| {
        m.new_block();
    });
    let no = m.bool(false);
    let tables = [0, 1].map(|k| {
        let (code, k) = (m.i32(93), m.i32(k));
        m.call(0, thread, vec![code, k])
    });
    let mut handles = Vec::new();
    for &(at, kind) in views {
        let place = match at {
            At::Heap(n) => m.i32(n),
            At::Table(table, bytes) => {
                let (bytes, five, last) = (m.i32(bytes), m.i32(5), m.i32(2_097_151));
                let at = m.bin(0, Bin::Add, tables[table as usize], bytes);
                let at = m.bin(0, Bin::LShr, at, five);
                let over = m.cmp(0, pred::IUGT, at, last);
                m.select(0, over, last, at)
            }
        };
        let code = m.i32(218);
        let h = m.call(0, from_heap, vec![code, place, no, no]);
        let (kind, format, code) = (m.i32(kind), m.i32(FORMAT), m.i32(216));
        let props = m.aggregate(two, &[kind, format]);
        handles.push(m.call(0, annotate, vec![code, h, props]));
    }
    for b in 0..blocks {
        m.terminate(b, if b + 1 < blocks { Term::Br(b + 1) } else { Term::Ret });
    }
    let slots = m.global("slots", i32t, 3);
    Made { m, handles, slots, load, store, barrier, atomic }
}

impl Made {
    /// A read of a texel through view `h`: the read, and its first channel's bits.
    fn read(&mut self, block: usize, h: usize) -> (u32, V) {
        let m = &mut self.m;
        let i32t = m.int(32);
        let (code, x, none) = (m.i32(66), m.i32(3), m.undef(i32t));
        let r = m.call(block, self.load, vec![code, self.handles[h], none, x, x, none, none, none, none]);
        let v = m.extract(block, r, 0);
        let v = m.cast(block, Cast::Bitcast, v, i32t);
        let V::Inst(r) = r else { panic!("a call") };
        (r, v)
    }

    fn write(&mut self, block: usize, h: usize, bits: V) {
        let m = &mut self.m;
        let (i32t, f32t) = (m.int(32), m.float());
        let v = m.cast(block, Cast::Bitcast, bits, f32t);
        let (code, x, none, all) = (m.i32(67), m.i32(3), m.undef(i32t), m.i8(15));
        m.call(block, self.store, vec![code, self.handles[h], x, x, none, v, v, v, v, all]);
    }

    /// A write of what is no read's.
    fn write_zero(&mut self, block: usize, h: usize) {
        let zero = self.m.i32(0);
        self.write(block, h, zero);
    }

    fn wait(&mut self, block: usize, mode: u32) {
        let (code, mode) = (self.m.i32(80), self.m.i32(mode));
        self.m.call(block, self.barrier, vec![code, mode]);
    }

    fn add(&mut self, block: usize, h: usize, value: V) -> V {
        let m = &mut self.m;
        let i32t = m.int(32);
        let (code, op, x, none) = (m.i32(78), m.i32(0), m.i32(3), m.undef(i32t));
        m.call(block, self.atomic, vec![code, self.handles[h], op, x, x, none, value])
    }

    /// Keeps `v` in what every thread of the group sees.
    fn share(&mut self, block: usize, v: V) {
        self.m.atomic(block, Rmw::Add, self.slots, v);
    }

    /// Whether read `r` goes through a read-only view now, with the rest as it was.
    fn changed(&self, r: u32) -> bool {
        let (_, args, _) = self.m.named_call(r).expect("a call");
        let kind = self.m.kind(args[1]).expect("annotated");
        let V::Inst(h) = args[1] else { panic!("a handle") };
        let (_, of, _) = self.m.named_call(h).expect("a call");
        assert_eq!(self.m.property(of[2], 1), Some(i64::from(FORMAT)), "the format");
        let changed = kind & UNORDERED == 0;
        if changed {
            assert_eq!(self.m.int_value(args[2]), Some(0), "the level");
            assert_eq!(kind, 2, "the kind");
        }
        changed
    }
}

fn plain(blocks: usize) -> Made {
    made(blocks, &[(At::Heap(7), PLAIN), (At::Heap(8), PLAIN)])
}

/// The gather's shape: another target written, last frame's texel read, mixed and written back.
#[test]
fn a_read_of_the_texel_it_then_writes_is_changed() {
    let views = [(At::Table(0, 576), PLAIN), (At::Table(0, 480), PLAIN)];
    let mut p = made(1, &views);
    p.write_zero(0, 1);
    let (r, old) = p.read(0, 0);
    let one = p.m.i32(1);
    let new = p.m.bin(0, Bin::Add, old, one);
    p.write(0, 0, new);
    let (again, v) = p.read(0, 0);
    p.share(0, v);
    let found = p.m.first_reads();
    assert_eq!(found, FirstReads { changed: 1, after_a_write: 1, ..FirstReads::default() });
    assert_eq!([r, again].map(|r| p.changed(r)), [true, false]);
    p.m.write();
}

#[test]
fn a_barrier_an_atomic_or_an_unknown_call_before_it_keeps_a_read() {
    // A barrier of shared memory alone orders no texture's writes.
    for (mode, changed) in [(1 | 8, 1), (1 | 2, 0), (4, 0), (2 | 8, 0)] {
        let mut p = plain(2);
        p.wait(0, mode);
        let (_, v) = p.read(1, 0);
        p.share(1, v);
        assert_eq!(p.m.first_reads().changed, changed, "a barrier of mode {mode}");
    }
    for (h, kind, changed) in [(0, PLAIN, 0), (1, PLAIN, 1), (1, 12 | 1 << 12, 1)] {
        let mut p = made(2, &[(At::Heap(7), PLAIN), (At::Heap(8), kind)]);
        let one = p.m.i32(1);
        p.add(0, h, one);
        let (_, v) = p.read(1, 0);
        p.share(1, v);
        assert_eq!(p.m.first_reads().changed, changed, "an atomic on view {h} of kind {kind:#x}");
    }
    let mut p = plain(2);
    let (void, i32t, code) = (p.m.void(), p.m.int(32), p.m.i32(0));
    let ty = p.m.func_ty(void, vec![i32t]);
    let new = p.m.function("dx.op.somethingNew", ty, Some(Attr::NoUnwind), false);
    p.m.call(0, new, vec![code]);
    let (_, v) = p.read(1, 0);
    p.share(1, v);
    assert_eq!(p.m.first_reads().after_a_write, 1);
}

/// What is written first is another texture only as another entry of the same table, or of the heap by number.
#[test]
fn another_entry_of_one_table_is_another_texture() {
    use At::{Heap, Table};
    for (read, written, changed) in [
        (Table(0, 576), Table(0, 480), 1),
        (Table(0, 576), Table(0, 0), 1),
        (Table(0, 576), Table(0, 576), 0),
        (Table(0, 576), Table(0, 580), 0),
        (Table(0, 576), Table(0, 556), 0),
        (Table(0, 576), Table(1, 480), 0),
        (Table(0, 576), Heap(3), 0),
        (Heap(3), Heap(3), 0),
        (Heap(3), Heap(4), 1),
    ] {
        let mut p = made(2, &[(read, PLAIN), (written, PLAIN)]);
        p.write_zero(0, 1);
        let (_, v) = p.read(1, 0);
        p.share(1, v);
        assert_eq!(p.m.first_reads().changed, changed, "{read:?} after a write of {written:?}");
        p.m.write();
    }
}

/// In a loop the write behind a read is before it the next time round.
#[test]
fn a_read_before_a_write_in_one_loop_stays() {
    for (round, changed) in [(false, 1), (true, 0)] {
        let mut p = plain(3);
        let (_, v) = p.read(1, 0);
        p.write(1, 0, v);
        if round {
            let i1 = p.m.int(1);
            let some = p.m.undef(i1);
            p.m.terminate(1, Term::CondBr(some, 1, 2));
        }
        assert_eq!(p.m.first_reads().changed, changed, "round {round}");
    }
}

/// A write that is not made of what was read could be done before the read, and then the read's value is wrong
/// wherever something still depends on it.
#[test]
fn a_write_that_could_overtake_a_read_keeps_it() {
    // The value goes elsewhere, and the texel is cleared.
    let mut p = plain(1);
    let (r, v) = p.read(0, 0);
    p.share(0, v);
    p.write_zero(0, 0);
    assert_eq!(p.m.first_reads(), FirstReads { before_a_free_write: 1, ..FirstReads::default() });
    assert!(!p.changed(r));
    // The same with another texture cleared: nothing to overtake.
    let mut p = plain(1);
    let (r, v) = p.read(0, 0);
    p.share(0, v);
    p.write_zero(0, 1);
    assert_eq!(p.m.first_reads().changed, 1);
    assert!(p.changed(r));
    // Cleared on the one way, mixed on the other: no path has both.
    for (used_after, changed) in [(false, 1), (true, 0)] {
        let mut p = plain(4);
        let (_, v) = p.read(0, 0);
        let i1 = p.m.int(1);
        let some = p.m.undef(i1);
        p.m.terminate(0, Term::CondBr(some, 1, 2));
        p.m.terminate(1, Term::Br(3));
        p.write_zero(1, 0);
        p.write(2, 0, v);
        if used_after {
            p.share(3, v);
        }
        assert_eq!(p.m.first_reads().changed, changed, "used after {used_after}");
    }
    // The branch itself asks the read, and the ways cleared come after it.
    let mut p = plain(4);
    let (_, v) = p.read(0, 0);
    let zero = p.m.i32(0);
    let dark = p.m.cmp(0, pred::EQ, v, zero);
    p.m.terminate(0, Term::CondBr(dark, 1, 2));
    p.m.terminate(1, Term::Br(3));
    p.write_zero(1, 0);
    assert_eq!(p.m.first_reads().before_a_free_write, 1);
    // A write that takes the value only at times: alone it decides all there is, but not beside another use.
    for (shared, changed) in [(false, 1), (true, 0)] {
        let mut p = plain(1);
        let (_, v) = p.read(0, 0);
        let i1 = p.m.int(1);
        let (some, zero) = (p.m.undef(i1), p.m.i32(0));
        let new = p.m.select(0, some, v, zero);
        p.write(0, 0, new);
        if shared {
            p.share(0, v);
        }
        assert_eq!(p.m.first_reads().changed, changed, "shared {shared}");
    }
    // A barrier behind the read: other threads' writes come after it.
    let mut p = plain(1);
    let (_, v) = p.read(0, 0);
    p.wait(0, 1 | 2);
    p.write(0, 0, v);
    assert_eq!(p.m.first_reads().before_a_free_write, 1);
}

/// Views that say more than unordered, or are no texture's, stay, and so does a read that names a level.
#[test]
fn other_views_stay() {
    for (kind, changed, other) in [
        (PLAIN, 1, 0),
        (PLAIN | COUNTER as u32, 1, 0),
        (PLAIN | COHERENT as u32, 0, 1),
        (PLAIN | ORDERED as u32, 0, 1),
        (2, 0, 0),
        (3 | 1 << 12, 0, 1),
        (8 | 1 << 12, 0, 1),
    ] {
        let mut p = made(1, &[(At::Heap(7), kind)]);
        let (_, v) = p.read(0, 0);
        p.write(0, 0, v);
        let found = p.m.first_reads();
        assert_eq!((found.changed, found.other_view), (changed, other), "{kind:#x}");
    }
    let mut p = plain(1);
    let (r, v) = p.read(0, 0);
    p.write(0, 0, v);
    let level = p.m.i32(0);
    let Op::Call(_, args) = &mut p.m.insts[r as usize].op else { panic!("a call") };
    args[2] = level;
    assert_eq!(p.m.first_reads(), FirstReads { other_view: 1, ..FirstReads::default() });
}

/// Two reads through one handle share its twin, right behind it; a module with nothing to change is as it was.
#[test]
fn one_handle_gets_one_twin() {
    let mut p = plain(2);
    let (_, a) = p.read(0, 0);
    let (_, b) = p.read(1, 0);
    let sum = p.m.bin(1, Bin::Add, a, b);
    p.write(1, 0, sum);
    let before = p.m.written_calls("dx.op.annotateHandle");
    assert_eq!(p.m.first_reads().changed, 2);
    assert_eq!(p.m.written_calls("dx.op.annotateHandle"), before + 1);
    let V::Inst(h) = p.handles[0] else { panic!("a handle") };
    let body = &p.m.blocks[0].body;
    let at = body.iter().position(|&i| i == h).expect("there");
    assert_eq!(p.m.kind(V::Inst(body[at + 1])), Some(2));
    // Twice is once.
    let was = p.m.write();
    assert_eq!(p.m.first_reads().changed, 0);
    assert_eq!(p.m.write(), was);
}

// Random programs.

/// xorshift64*.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % n
    }
}

/// When a read through a read-only view is answered: nothing but its value being needed says.
#[derive(Clone, Copy, PartialEq, Debug)]
enum When {
    /// As the program has it (and as every other read is).
    InOrder,
    /// Not before something that happens needs it.
    Late,
    /// From what the texture held before the thread began.
    Early,
}

/// A value worked out when it is asked for.
enum Lazy {
    Now(u32),
    /// A texel of the texture in a slot, not looked at yet.
    Texel(usize),
    Of(Bin, Value, Value),
    Pick(Value, Value, Value),
    Same(u8, Value, Value),
}
type Value = Rc<RefCell<Lazy>>;

/// One thread of a module run on its own textures: what it did that others can see, in order, and the textures after.
struct Run<'a> {
    m: &'a Module,
    textures: Vec<u32>,
    first: Vec<u32>,
    when: When,
    tables: [u32; 2],
    did: Vec<u32>,
}

impl Run<'_> {
    fn now(&self, v: &Value) -> u32 {
        let x = match &*v.borrow() {
            Lazy::Now(x) => return *x,
            Lazy::Texel(slot) => self.textures[*slot],
            Lazy::Of(op, a, b) => {
                let (a, b) = (self.now(a), self.now(b));
                match op {
                    Bin::Add => a.wrapping_add(b),
                    Bin::LShr => a >> (b & 31),
                    Bin::Xor => a ^ b,
                    _ => a.wrapping_mul(b | 1),
                }
            }
            Lazy::Pick(c, a, b) => self.now(if self.now(c) & 1 != 0 { a } else { b }),
            Lazy::Same(p, a, b) => {
                let (a, b) = (self.now(a), self.now(b));
                u32::from(if *p == pred::IUGT { a > b } else { a == b })
            }
        };
        *v.borrow_mut() = Lazy::Now(x);
        x
    }

    fn slot(&self, h: V) -> usize {
        fn number(r: &Run, v: V) -> u32 {
            if let Some(n) = r.m.int_value(v) {
                return n as u32;
            }
            let V::Inst(i) = v else { panic!("an index") };
            match &r.m.insts[i as usize].op {
                Op::Bin(Bin::Add, a, b) => number(r, *a).wrapping_add(number(r, *b)),
                Op::Bin(Bin::LShr, a, b) => number(r, *a) >> number(r, *b),
                Op::Select(_, _, b) => number(r, *b),
                Op::Call(_, args) => r.tables[r.m.int_value(args[1]).expect("which") as usize],
                other => panic!("{other:?}"),
            }
        }
        number(self, self.m.heap_handle_index(h).expect("from the heap")) as usize
    }

    fn go(&mut self) {
        let m = self.m;
        let mut values: HashMap<u32, Value> = HashMap::new();
        let known = |x: u32| Rc::new(RefCell::new(Lazy::Now(x)));
        // An undefined condition: another answer each time, the same in every run.
        let mut coin = Random(0x9E37_79B9 | 1);
        let (mut b, mut from) = (0, 0);
        for _ in 0..60 {
            let of = |values: &HashMap<u32, Value>, v: V| match v {
                V::Inst(i) => values[&i].clone(),
                v => known(m.int_value(v).unwrap_or(0) as u32),
            };
            let joined: Vec<_> = (m.blocks[b].phis.iter())
                .map(|&i| {
                    let Op::Phi(ins) = &m.insts[i as usize].op else { panic!("a phi") };
                    (i, of(&values, ins.iter().find(|x| x.1 == from).expect("an edge").0))
                })
                .collect();
            values.extend(joined);
            for &i in &m.blocks[b].body {
                let made = match &m.insts[i as usize].op {
                    Op::Bin(op, x, y) => Lazy::Of(*op, of(&values, *x), of(&values, *y)),
                    Op::Cmp(p, x, y) => Lazy::Same(*p, of(&values, *x), of(&values, *y)),
                    Op::Select(c, x, y) => Lazy::Pick(of(&values, *c), of(&values, *x), of(&values, *y)),
                    Op::Cast(_, x) | Op::Extract(x, _) => {
                        let x = of(&values, *x);
                        values.insert(i, x);
                        continue;
                    }
                    Op::AtomicRmw(_, _, v) => {
                        let v = self.now(&of(&values, *v));
                        self.did.push(v);
                        continue;
                    }
                    Op::Call(_, args) => match m.named_call(i).expect("a call").0 {
                        "threadId" => Lazy::Now(self.tables[m.int_value(args[1]).expect("which") as usize]),
                        "createHandleFromHeap" | "annotateHandle" => continue,
                        "textureLoad" => {
                            let slot = self.slot(args[1]);
                            let free = m.kind(args[1]).expect("a view") & UNORDERED == 0;
                            match self.when {
                                When::Late if free => Lazy::Texel(slot),
                                When::Early if free => Lazy::Now(self.first[slot]),
                                _ => Lazy::Now(self.textures[slot]),
                            }
                        }
                        "textureStore" => {
                            let (slot, v) = (self.slot(args[1]), self.now(&of(&values, args[5])));
                            self.textures[slot] = v;
                            continue;
                        }
                        "atomicBinOp" => {
                            let (slot, v) = (self.slot(args[1]), self.now(&of(&values, args[6])));
                            let old = self.textures[slot];
                            self.textures[slot] = old.wrapping_add(v);
                            Lazy::Now(old)
                        }
                        // Behind it other threads' writes are there.
                        "barrier" => {
                            if m.int_value(args[1]).expect("a mode") & ORDERS_WRITES != 0 {
                                for (k, t) in self.textures.iter_mut().enumerate() {
                                    *t = t.wrapping_mul(31).wrapping_add(k as u32 + 1);
                                }
                            }
                            continue;
                        }
                        other => panic!("{other}"),
                    },
                    other => panic!("{other:?}"),
                };
                values.insert(i, Rc::new(RefCell::new(made)));
            }
            let next = match m.term(b).expect("a terminator") {
                Term::Br(t) => t,
                Term::CondBr(c, t, f) => {
                    let taken = match c {
                        V::Inst(i) => {
                            let bit = self.now(&values[&i]) & 1 != 0;
                            self.did.push(u32::from(bit));
                            bit
                        }
                        _ => coin.below(2) == 0,
                    };
                    if taken { t } else { f }
                }
                Term::Ret => return,
            };
            (from, b) = (b, next);
        }
    }
}

/// A random program: a few views (some the same texture, by one table or two), blocks with forward ways, joins and at
/// times a loop, and in them reads, writes of what was read or not, atomics, barriers and values kept.
fn random(r: &mut Random) -> Made {
    let views: Vec<_> = (0..2 + r.below(3))
        .map(|_| {
            let at = match r.below(6) {
                0 => At::Heap(r.below(6) as u32),
                1 => At::Table(1, 32 * r.below(4) as u32),
                _ => At::Table(0, 32 * r.below(4) as u32),
            };
            (at, if r.below(12) == 0 { PLAIN | COHERENT as u32 } else { PLAIN })
        })
        .collect();
    let blocks = 1 + r.below(6);
    let mut p = made(blocks, &views);
    // Values of the entry reach everywhere, those of another block that block alone (and the join behind it).
    let mut everywhere: Vec<V> = vec![p.m.i32(5)];
    let i32t = p.m.int(32);
    let mut last: Vec<Vec<V>> = Vec::new();
    let mut into: Vec<Vec<usize>> = vec![Vec::new(); blocks];
    for b in 0..blocks {
        let mut here = everywhere.clone();
        let ways: Vec<usize> = into[b].clone();
        if ways.len() == 2 && ways[0] != ways[1] && ways.iter().all(|&w| w < b) {
            let phi = p.m.phi(b, i32t);
            let ins = ways.iter().map(|&w| (last[w][r.below(last[w].len())], w)).collect();
            p.m.set_phi(phi, ins);
            here.push(phi);
        }
        for _ in 0..r.below(6) {
            let some = here[r.below(here.len())];
            let h = r.below(views.len());
            match r.below(12) {
                0..=4 => here.push(p.read(b, h).1),
                5..=7 => p.write(b, h, some),
                8 => {
                    let v = p.add(b, h, some);
                    here.push(v);
                }
                9 => p.wait(b, [9, 9, 9, 3, 11][r.below(5)]),
                10 => p.share(b, some),
                _ => {
                    let other = here[r.below(here.len())];
                    let made = if r.below(2) == 0 {
                        p.m.bin(b, Bin::Xor, some, other)
                    } else {
                        let (by, one) = (here[r.below(here.len())], p.m.i32(1));
                        let by = p.m.cmp(b, pred::IUGT, by, one);
                        p.m.select(b, by, some, other)
                    };
                    here.push(made);
                }
            }
        }
        if b + 1 < blocks {
            let next = b + 1 + r.below(blocks - b - 1);
            let back = b > 0 && r.below(6) == 0;
            let other = if back { 1 + r.below(b) } else { b + 1 + r.below(blocks - b - 1) };
            // (A block that is gone back to has no joins of its own here.)
            let other = if back && !p.m.blocks[other].phis.is_empty() { next } else { other };
            let i1 = p.m.int(1);
            let cond = if r.below(3) == 0 {
                let (some, k) = (here[r.below(here.len())], p.m.i32(r.below(3) as u32));
                p.m.cmp(b, pred::EQ, some, k)
            } else {
                p.m.undef(i1)
            };
            p.m.terminate(b, Term::CondBr(cond, next, other));
            into[next].push(b);
            if other > b {
                into[other].push(b);
            }
        }
        if b == 0 {
            everywhere = here.clone();
        }
        last.push(here);
    }
    p
}

/// What a thread did and left in the textures.
fn outcome(m: &Module, tables: [u32; 2], when: When) -> (Vec<u32>, Vec<u32>) {
    let first: Vec<u32> = (0..64).map(|k| 1000 + 7 * k).collect();
    let mut run = Run { m, textures: first.clone(), first, when, tables, did: Vec::new() };
    run.go();
    (run.did, run.textures)
}

/// Whether some run of the program after `change` differs from it before, however its read-only reads are answered.
fn differs(p: &mut Made, change: impl FnOnce(&mut Made)) -> Option<String> {
    // Two tables apart, one within the other, and the same one.
    let tables = [[320, 960], [320, 352], [320, 320]];
    let want = tables.map(|t| outcome(&p.m, t, When::InOrder));
    change(p);
    for (t, want) in tables.into_iter().zip(want) {
        for when in [When::InOrder, When::Late, When::Early] {
            if outcome(&p.m, t, when) != want {
                return Some(format!("tables {t:?}, reads {when:?}"));
            }
        }
    }
    None
}

/// Random programs do the same with their changed reads answered at any time their values allow. Changing every read
/// instead is found out at once, so the runs do look.
#[test]
fn random_programs_do_the_same_whenever_a_changed_read_is_answered() {
    let (mut r, mut total, mut caught) = (Random(0x5EED_F00D), FirstReads::default(), 0);
    for n in 0..8_000 {
        let seed = r.0;
        let mut p = random(&mut r);
        let mut found = FirstReads::default();
        let how = differs(&mut p, |p| found = p.m.first_reads());
        assert_eq!(how, None, "program {n} (seed {seed:#x}): {found:?}");
        total.changed += found.changed;
        total.after_a_write += found.after_a_write;
        total.before_a_free_write += found.before_a_free_write;
        total.other_view += found.other_view;
        if n % 10 == 0 {
            let mut all = random(&mut Random(seed));
            let every = |p: &mut Made| {
                let level = p.m.i32(0);
                for b in 0..p.m.blocks.len() {
                    for i in p.m.blocks[b].body.clone() {
                        if let Some(h) = p.m.reads_unordered(i).filter(|&h| p.m.read_only(h).is_some()) {
                            let twin = p.m.beside(h);
                            let Op::Call(_, args) = &mut p.m.insts[i as usize].op else { panic!("a call") };
                            (args[1], args[2]) = (twin, level);
                        }
                    }
                }
            };
            caught += usize::from(differs(&mut all, every).is_some());
        }
    }
    println!("{total:?}; every read changed: {caught} of 800 programs differ");
    assert!(total.changed > 1000 && total.after_a_write > 1000 && total.before_a_free_write > 1000, "{total:?}");
    assert!(caught > 100, "{caught}");
}
