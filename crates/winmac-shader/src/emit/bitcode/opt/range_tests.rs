//! Mac: [`super::range`] on small thread groups that write to and read from
//! group-shared memory as the lowering does, by name and at random; each is
//! run whole before and after ([`super::group`]).

use super::super::{Attr, Bin, Module, Term, V, pred};
use super::group::{Did, Group, differs};
use super::{ALL, RANGE};

const INPUTS: [u64; 6] = [3, 5 | 1 << 63, 7 | 1 << 63, 11 | 1 << 63, 13, 17 | 1 << 63];

struct Kit {
    m: Module,
    b: usize,
    size: [u32; 3],
    /// The dwords of group-shared memory.
    dwords: u32,
    lds: V,
    load: V,
    store: V,
    flat: V,
    ids: [V; 3],
}

impl Kit {
    fn new(size: [u32; 3], dwords: u32) -> Self {
        let mut m = Module::default();
        let (i32t, void) = (m.int(32), m.void());
        let two = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(two);
        let load = m.function(
            "dx.op.cbufferLoadLegacy.i32",
            two,
            Some(Attr::ReadOnly),
            false,
        );
        let store = m.function("dx.op.bufferStore.i32", two, Some(Attr::NoUnwind), false);
        let id = m.function(
            "dx.op.threadIdInGroup.i32",
            two,
            Some(Attr::ReadNone),
            false,
        );
        let one = m.func_ty(i32t, vec![i32t]);
        m.ptr(one);
        let whole = m.function(
            "dx.op.flattenedThreadIdInGroup.i32",
            one,
            Some(Attr::ReadNone),
            false,
        );
        let array = m.array(dwords, i32t);
        let lds = m.global("lds", array, 3);
        let main = m.func_ty(void, vec![]);
        m.ptr(main);
        m.function("main", main, None, true);
        let b = m.new_block();
        let (k95, k96) = (m.i32(95), m.i32(96));
        let flat = m.call(b, whole, vec![k96]);
        let ids = [0, 1, 2].map(|c| {
            let c = m.i32(c);
            m.call(b, id, vec![k95, c])
        });
        m.group = Some(size);
        Kit {
            m,
            b,
            size,
            dwords,
            lds,
            load,
            store,
            flat,
            ids,
        }
    }

    fn k(&mut self, x: u32) -> V {
        self.m.i32(x)
    }

    fn bin(&mut self, op: Bin, x: V, y: V) -> V {
        self.m.bin(self.b, op, x, y)
    }

    fn by(&mut self, op: Bin, x: V, k: u32) -> V {
        let k = self.k(k);
        self.bin(op, x, k)
    }

    /// Field `n` of a constant buffer: any number.
    fn field(&mut self, n: u32) -> V {
        let (k, n) = (self.k(59), self.k(n));
        self.m.call(self.b, self.load, vec![k, n])
    }

    fn out(&mut self, at: u32, x: V) {
        let at = self.k(at);
        self.m.call(self.b, self.store, vec![at, x]);
    }

    /// A dword's place and whether it lies in the program's memory, as the
    /// lowering makes them of a byte address and an offset.
    fn dword(&mut self, address: V, offset: u32) -> (V, V) {
        let at = self.by(Bin::Add, address, offset);
        let index = self.by(Bin::LShr, at, 2);
        let n = self.k(self.dwords);
        let inside = self.m.cmp(self.b, pred::IULT, index, n);
        let zero = self.k(0);
        let index = self.m.select(self.b, inside, index, zero);
        (self.m.element(self.b, self.lds, index), inside)
    }

    fn write(&mut self, address: V, offset: u32, x: V) {
        let (p, inside) = self.dword(address, offset);
        let (then, on) = (self.m.new_block(), self.m.new_block());
        self.m.terminate(self.b, Term::CondBr(inside, then, on));
        self.m.store(then, p, x);
        self.m.terminate(then, Term::Br(on));
        self.b = on;
    }

    fn read(&mut self, address: V, offset: u32) -> V {
        let (p, inside) = self.dword(address, offset);
        let x = self.m.load(self.b, p);
        let zero = self.k(0);
        self.m.select(self.b, inside, x, zero)
    }

    /// A loop round `body` with a counter from `from`, `step` added each
    /// time, for as long as `next p to` holds. Also ends after 64 rounds, as
    /// the lowering's own count does, with the same `select`.
    fn rounds(&mut self, from: u32, step: u32, p: u8, to: V, body: impl FnOnce(&mut Self, V)) {
        let i32t = self.m.int(32);
        let (head, exit) = (self.m.new_block(), self.m.new_block());
        self.m.terminate(self.b, Term::Br(head));
        let before = self.b;
        let (i, count) = (self.m.phi(head, i32t), self.m.phi(head, i32t));
        self.b = head;
        body(self, i);
        let next = self.by(Bin::Add, i, step);
        let more = self.m.cmp(self.b, p, next, to);
        let n = self.by(Bin::Add, count, 1);
        let k64 = self.k(64);
        let few = self.m.cmp(self.b, pred::IULT, n, k64);
        let no = self.m.bool(false);
        let more = self.m.select(self.b, more, few, no);
        self.m.terminate(self.b, Term::CondBr(more, head, exit));
        let (from, zero) = (self.k(from), self.k(0));
        self.m.set_phi(i, vec![(from, before), (next, self.b)]);
        self.m.set_phi(count, vec![(zero, before), (n, self.b)]);
        self.b = exit;
    }

    fn runs(&self) -> Vec<Did> {
        (0..6)
            .map(|n| Group::run(&self.m, INPUTS[n], self.size, n % 2 != 0))
            .collect()
    }

    /// Ends the program, runs `passes` over it, sees that every thread does
    /// what it did, and gives the checks left.
    fn clean(mut self, passes: u32, name: &str) -> usize {
        self.m.terminate(self.b, Term::Ret);
        let want = self.runs();
        assert_eq!(
            want.iter().find_map(|d| d.fault.clone()),
            None,
            "the program as made {name}"
        );
        self.m.optimise(passes);
        super::check::ssa(&self.m).unwrap_or_else(|e| panic!("{name}: {e}"));
        for (n, (a, b)) in want.iter().zip(&self.runs()).enumerate() {
            assert_eq!(differs(a, b), None, "input {n} {name}");
        }
        self.m.write();
        self.m.written_checks(self.dwords)
    }
}

/// The checks left in `make`'s program by the passes that run unasked, and by
/// those and the new one.
fn checks(size: [u32; 3], dwords: u32, make: impl Fn(&mut Kit)) -> [usize; 2] {
    let made = || {
        let mut k = Kit::new(size, dwords);
        make(&mut k);
        k
    };
    [ALL, ALL | RANGE].map(|passes| made().clean(passes, ""))
}

/// A place made of the thread's id, in a memory that just holds the group.
#[test]
fn a_place_by_thread_id_needs_no_check() {
    let tile = |k: &mut Kit| {
        let row = k.by(Bin::Mul, k.ids[1], 8);
        let at = k.bin(Bin::Add, row, k.ids[0]);
        let at = k.by(Bin::Shl, at, 3);
        k.write(at, 0, k.flat);
        k.write(at, 4, k.ids[0]);
        let mirror = k.k(504);
        let other = k.bin(Bin::Sub, mirror, at);
        let x = k.read(other, 4);
        k.out(0, x);
    };
    assert_eq!(checks([8, 8, 1], 128, tile), [3, 0]);
    // One row more, or a memory a dword short: the checks stay where they
    // decide something.
    assert_eq!(checks([8, 9, 1], 128, tile), [3, 3]);
    assert_eq!(checks([8, 8, 1], 127, tile), [3, 2]);
}

/// Each of the ids goes up to one below the group's size: a memory with a
/// dword for each needs no check, one a dword short does.
#[test]
fn every_id_ends_below_the_groups_size() {
    for (which, count) in [5, 3, 4, 60].into_iter().enumerate() {
        let own = move |k: &mut Kit| {
            let id = if which < 3 { k.ids[which] } else { k.flat };
            let at = k.by(Bin::Shl, id, 2);
            k.write(at, 0, k.flat);
        };
        assert_eq!(checks([5, 3, 4], count, own), [1, 0], "id {which}");
        assert_eq!(checks([5, 3, 4], count - 1, own), [1, 1], "id {which}");
    }
}

/// The last dword of an element is inside where the element is: its place
/// is a multiple of its size, whatever is done to the number of it.
#[test]
fn an_element_of_many_dwords_needs_no_check() {
    let neighbour = |k: &mut Kit| {
        let at = k.by(Bin::Shl, k.flat, 4);
        let at = k.by(Bin::Xor, at, 0x50);
        for n in 0..4 {
            k.write(at, 4 * n, k.ids[0]);
        }
    };
    assert_eq!(checks([8, 8, 1], 256, neighbour), [4, 0]);
    assert_eq!(checks([8, 8, 1], 255, neighbour), [4, 1]);
}

#[test]
fn a_masked_place_needs_no_check() {
    let masked = |mask: u32| {
        move |k: &mut Kit| {
            let x = k.field(0);
            let x = k.bin(Bin::Xor, x, k.flat);
            let x = k.by(Bin::And, x, mask);
            let at = k.by(Bin::Shl, x, 2);
            k.write(at, 0, k.flat);
            let r = k.read(at, 0);
            k.out(0, r);
        }
    };
    assert_eq!(checks([8, 8, 1], 64, masked(63)), [1, 0]);
    assert_eq!(checks([8, 8, 1], 64, masked(64)), [1, 1]);
    // The address wraps: the place is not what it seems.
    assert_eq!(checks([8, 8, 1], 64, masked(63 | 1 << 31)), [1, 1]);
}

/// Loops that count, whichever way their end is tested.
#[test]
fn a_place_by_a_counted_loop_needs_no_check() {
    let round = |from: u32, step: u32, p: u8, to: u32| {
        move |k: &mut Kit| {
            let to = k.k(to);
            k.rounds(from, step, p, to, |k, i| {
                let i = k.by(Bin::Shl, i, 2);
                k.write(i, 0, k.flat);
                let x = k.read(i, 0);
                k.out(0, x);
            });
        }
    };
    let down = 1u32.wrapping_neg();
    for (from, step, p, to) in [
        (0, 1, pred::IULT, 16),
        (0, 1, pred::NE, 16),
        (0, 1, pred::SLT, 16),
        (0, 5, pred::IULE, 15),
        (15, down, pred::NE, 0),
        (15, down, pred::SGT, 0),
        (15, down, pred::IULT, 16),
    ] {
        assert_eq!(
            checks([8, 4, 1], 16, round(from, step, p, to)),
            [1, 0],
            "from {from}, {p} {to}"
        );
    }
    // One round too many, and an end that is stepped over.
    assert_eq!(checks([8, 4, 1], 16, round(0, 1, pred::IULT, 17)), [1, 1]);
    assert_eq!(checks([8, 4, 1], 16, round(0, 3, pred::NE, 16)), [1, 1]);
    // Down past 0: the last number is a large one, and the pass does not
    // look at which round makes it.
    assert_eq!(checks([8, 4, 1], 16, round(15, down, pred::SGE, 0)), [1, 1]);
    // An end nobody knows.
    let unknown = |k: &mut Kit| {
        let to = k.field(1);
        k.rounds(0, 1, pred::IULT, to, |k, i| {
            let i = k.by(Bin::Shl, i, 2);
            k.write(i, 0, k.flat);
        });
    };
    assert_eq!(checks([8, 4, 1], 16, unknown), [1, 1]);
}

/// A branch above that says what the place can be; not one beside it, and
/// not below where its ways meet again.
#[test]
fn a_branch_above_says_where() {
    let guarded = |p: u8, to: u32, inside: bool| {
        move |k: &mut Kit| {
            let x = k.field(0);
            let x = k.bin(Bin::Xor, x, k.flat);
            let to = k.k(to);
            let c = k.m.cmp(k.b, p, x, to);
            let (then, on) = (k.m.new_block(), k.m.new_block());
            k.m.terminate(k.b, Term::CondBr(c, then, on));
            k.b = then;
            let at = k.by(Bin::Shl, x, 2);
            if inside {
                k.write(at, 0, k.flat);
            }
            k.m.terminate(k.b, Term::Br(on));
            k.b = on;
            if !inside {
                let at = k.by(Bin::Shl, x, 2);
                k.write(at, 0, k.flat);
            }
        }
    };
    assert_eq!(checks([8, 8, 1], 40, guarded(pred::IULT, 40, true)), [1, 0]);
    assert_eq!(checks([8, 8, 1], 40, guarded(pred::EQ, 39, true)), [1, 0]);
    assert_eq!(checks([8, 8, 1], 40, guarded(pred::IULT, 41, true)), [1, 1]);
    // Below 40 as a signed number: negative ones too.
    assert_eq!(checks([8, 8, 1], 40, guarded(pred::SLT, 40, true)), [1, 1]);
    assert_eq!(
        checks([8, 8, 1], 40, guarded(pred::IULT, 40, false)),
        [1, 1]
    );
}

/// Nothing is looked at without a group's size, or without group-shared memory.
#[test]
fn other_programs_are_left_alone() {
    let mut k = Kit::new([8, 8, 1], 64);
    let at = k.by(Bin::Shl, k.flat, 2);
    k.write(at, 0, k.flat);
    k.m.terminate(k.b, Term::Ret);
    k.m.group = None;
    assert!(!k.m.settle());
    k.m.group = Some([8, 8, 1]);
    assert!(k.m.settle());
}

// ---- random programs ----

struct Gen {
    k: Kit,
    rng: u64,
    regs: Vec<V>,
    outs: u32,
}

impl Gen {
    fn next(&mut self, n: u64) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) % n
    }

    fn reg(&mut self) -> V {
        let n = self.next(self.regs.len() as u64) as usize;
        self.regs[n]
    }

    /// Numbers near the edges of what ranges are made of.
    fn number(&mut self) -> u32 {
        const NUMBERS: [u32; 16] = [
            0,
            1,
            2,
            3,
            4,
            7,
            8,
            15,
            16,
            31,
            63,
            64,
            0x7FFF_FFFF,
            0x8000_0000,
            0xFFFF_FFF0,
            u32::MAX,
        ];
        NUMBERS[self.next(16) as usize]
    }

    fn value(&mut self) -> V {
        if self.next(3) == 0 {
            let n = self.number();
            self.k.k(n)
        } else {
            self.reg()
        }
    }

    /// A comparison; what it says is stored, so one settled wrongly shows.
    fn cond(&mut self) -> V {
        let p = pred::EQ + self.next(10) as u8;
        let (x, y) = (self.reg(), self.value());
        let c = self.k.m.cmp(self.k.b, p, x, y);
        let i32t = self.k.m.int(32);
        let seen = self.k.m.cast(self.k.b, super::super::Cast::ZExt, c, i32t);
        self.outs += 1;
        self.k.out(1000 + self.outs, seen);
        c
    }

    fn statement(&mut self) {
        let d = self.next(self.regs.len() as u64) as usize;
        let r = match self.next(12) {
            0..=3 => {
                let op = [Bin::Add, Bin::Sub, Bin::Mul, Bin::And, Bin::Or, Bin::Xor]
                    [self.next(6) as usize];
                let (x, y) = (self.value(), self.value());
                self.k.bin(op, x, y)
            }
            4 | 5 => {
                let op = [Bin::Shl, Bin::LShr, Bin::AShr][self.next(3) as usize];
                let (x, by) = (self.value(), self.next(6) as u32);
                self.k.by(op, x, by)
            }
            6 => {
                let op = [Bin::UDiv, Bin::URem][self.next(2) as usize];
                let (x, by) = (self.value(), 1 + self.next(9) as u32);
                self.k.by(op, x, by)
            }
            7 => {
                let (c, x) = (self.cond(), self.value());
                self.k.m.select(self.k.b, c, x, self.regs[d])
            }
            8 | 9 => {
                let (at, x) = (self.reg(), self.value());
                let offset = 4 * self.next(3) as u32;
                self.k.write(at, offset, x);
                return;
            }
            10 => {
                let at = self.reg();
                self.k.read(at, 0)
            }
            _ => {
                let (x, m) = (self.reg(), self.number());
                self.k.by(Bin::And, x, m)
            }
        };
        self.regs[d] = r;
    }

    fn code(&mut self, depth: u32) {
        for _ in 0..1 + self.next(5) {
            match self.next(7) {
                0 | 1 if depth > 0 => self.branch(depth - 1),
                2 if depth > 0 => self.repeat(depth - 1),
                _ => self.statement(),
            }
        }
    }

    fn branch(&mut self, depth: u32) {
        let c = self.cond();
        let i32t = self.k.m.int(32);
        let (then, other, join) = (
            self.k.m.new_block(),
            self.k.m.new_block(),
            self.k.m.new_block(),
        );
        self.k.m.terminate(self.k.b, Term::CondBr(c, then, other));
        let before = self.regs.clone();
        self.k.b = then;
        self.code(depth);
        let (regs, end) = (std::mem::replace(&mut self.regs, before), self.k.b);
        self.k.m.terminate(end, Term::Br(join));
        self.k.b = other;
        if self.next(2) == 0 {
            self.code(depth);
        }
        self.k.m.terminate(self.k.b, Term::Br(join));
        for (r, &t) in regs.iter().enumerate() {
            let p = self.k.m.phi(join, i32t);
            self.k
                .m
                .set_phi(p, vec![(t, end), (self.regs[r], self.k.b)]);
            self.regs[r] = p;
        }
        self.k.b = join;
    }

    /// A loop, every register joined at its head, one of them its counter.
    fn repeat(&mut self, depth: u32) {
        let i32t = self.k.m.int(32);
        let (head, exit) = (self.k.m.new_block(), self.k.m.new_block());
        let (before, entering) = (self.k.b, self.regs.clone());
        self.k.m.terminate(before, Term::Br(head));
        let joins: Vec<V> = entering.iter().map(|_| self.k.m.phi(head, i32t)).collect();
        let (i, count) = (self.k.m.phi(head, i32t), self.k.m.phi(head, i32t));
        self.regs.clone_from(&joins);
        self.k.b = head;
        let d = self.next(self.regs.len() as u64) as usize;
        self.regs[d] = i;
        self.code(depth);
        let step = [1, 2, u32::MAX, 3][self.next(4) as usize];
        let next = self.k.by(Bin::Add, i, step);
        let p = [
            pred::IULT,
            pred::NE,
            pred::SLT,
            pred::SGE,
            pred::IUGT,
            pred::SGT,
        ][self.next(6) as usize];
        // The end tested on the next number, or on this one.
        let tested = if self.next(3) == 0 { i } else { next };
        let to = self.number();
        let to = self.k.k(to);
        let more = self.k.m.cmp(self.k.b, p, tested, to);
        let n = self.k.by(Bin::Add, count, 1);
        let limit = self.k.k(3 + depth);
        let few = self.k.m.cmp(self.k.b, pred::IULT, n, limit);
        let more = self.k.m.bin(self.k.b, Bin::And, more, few);
        let latch = self.k.b;
        self.k.m.terminate(latch, Term::CondBr(more, head, exit));
        for (r, &p) in joins.iter().enumerate() {
            self.k
                .m
                .set_phi(p, vec![(entering[r], before), (self.regs[r], latch)]);
        }
        let (from, zero) = (self.number(), self.k.k(0));
        let from = self.k.k(from);
        self.k.m.set_phi(i, vec![(from, before), (next, latch)]);
        self.k.m.set_phi(count, vec![(zero, before), (n, latch)]);
        self.k.b = exit;
    }
}

fn random(seed: u64) -> Kit {
    const SIZES: [[u32; 3]; 3] = [[8, 4, 1], [5, 3, 2], [8, 8, 1]];
    let k = Kit::new(SIZES[seed as usize % 3], 16);
    let mut g = Gen {
        k,
        rng: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
        regs: Vec::new(),
        outs: 0,
    };
    let field = g.k.field(0);
    let mixed = g.k.bin(Bin::Xor, field, g.k.flat);
    g.regs.extend(g.k.ids);
    g.regs.extend([g.k.flat, mixed]);
    g.code(3);
    g.code(2);
    for r in 0..g.regs.len() {
        g.k.out(r as u32, g.regs[r]);
    }
    g.k
}

/// 100 programs from `first` on, with the pass alone, and with the others.
fn randoms(first: u64) {
    let mut left = [0; 2];
    for seed in first..first + 100 {
        random(seed).clean(RANGE, &format!("program {seed}, the pass alone"));
        for (n, passes) in [ALL, ALL | RANGE].into_iter().enumerate() {
            left[n] += random(seed).clean(passes, &format!("program {seed}, passes {passes}"));
        }
    }
    assert!(
        left[1] * 10 < left[0] * 9,
        "the pass finds work: {left:?} checks left without and with it"
    );
}

// (In parts, which run side by side.)
#[test]
fn random_groups_do_what_they_did() {
    randoms(1);
}

#[test]
fn more_random_groups_do_what_they_did() {
    randoms(101);
}

#[test]
fn still_more_random_groups_do_what_they_did() {
    randoms(201);
}

#[test]
fn the_last_random_groups_do_what_they_did() {
    randoms(301);
}
