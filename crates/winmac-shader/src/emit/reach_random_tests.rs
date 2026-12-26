//! A program's reach (`crate::reach`) on programs made at random: integer
//! arithmetic over user data, thread numbers and what was read, ifs and
//! loops, and through all of it reads and writes of root views, constant
//! buffers, heap views and pointers. Each is held against what its lanes do
//! (`bitcode::reach::check`).

use super::bitcode::reach::{Pointer, check};
use super::bitcode::{Attr, Bin, Cast, Term, V, pred};
use super::shader::Shader;
use super::{ROOT_UAV_VIEW, ROOT_VIEW_OFFSET, UserData};
use crate::native::RootType;

/// User data: 12 root constants, then a root view's heap index and offset.
const VIEW: u32 = 12;
const VIEW_SLOT: u8 = 9;

struct Maker {
    s: Shader,
    b: usize,
    seed: u64,
    /// Values that hold in the block being written, and conditions.
    pool: Vec<V>,
    flags: Vec<V>,
}

impl Maker {
    fn rng(&mut self, n: u64) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 9) % n
    }

    fn pick(&mut self) -> V {
        let i = self.rng(self.pool.len() as u64) as usize;
        self.pool[i]
    }

    fn user(&mut self, dword: u32) -> V {
        self.s.user_data = VIEW + 2;
        let h = self.s.user_data_handle();
        let (row, ret, e) = (self.s.m.i32(dword / 4), self.s.t.cbuf_ret, self.s.entry);
        let r = self.s.op(e, "cbufferLoadLegacy.i32", Attr::ReadOnly, ret, 59, &[h, row]);
        self.s.m.extract(e, r, dword % 4)
    }

    /// One more value.
    fn value(&mut self) {
        let (b, i32t) = (self.b, self.s.t.i32);
        let (x, y) = (self.pick(), self.pick());
        let small = [1, 2, 3, 4, 7, 12, 15, 16, 31, 63, 255, !3, !15, 0xFFFF][self.rng(14) as usize];
        let small = self.s.m.i32(small);
        let (three, two) = (self.s.m.i32(3), self.s.m.i32(2));
        let v = match self.rng(19) {
            0 => self.s.m.bin(b, Bin::Add, x, y),
            1 => self.s.m.bin(b, Bin::Sub, x, y),
            2 => self.s.m.bin(b, Bin::Mul, x, small),
            3 | 4 => self.s.m.bin(b, Bin::And, x, small),
            5 => self.s.m.bin(b, Bin::Shl, x, two),
            6 => self.s.m.bin(b, Bin::LShr, x, three),
            7 => self.s.m.bin(b, Bin::Or, x, y),
            8 => self.s.m.bin(b, Bin::Xor, x, small),
            9 => {
                let p = [pred::IULT, pred::IUGT, pred::EQ, pred::SLT, pred::IUGE, pred::NE][self.rng(6) as usize];
                let c = self.s.m.cmp(b, p, x, y);
                self.flags.push(c);
                if self.rng(2) == 0 { self.s.m.cast(b, Cast::ZExt, c, i32t) } else { self.s.m.select(b, c, x, y) }
            }
            10 if !self.flags.is_empty() => {
                let c = self.flags[self.seed as usize % self.flags.len()];
                self.s.m.select(b, c, x, y)
            }
            11 | 12 => {
                let code = 39 + self.rng(2) as u32;
                self.s.op(b, "binary.i32", Attr::ReadNone, i32t, code, &[x, small])
            }
            13 => self.s.op(b, "tertiary.i32", Attr::ReadNone, i32t, 49, &[x, small, y]),
            14 => self.s.op(b, "tertiary.i32", Attr::ReadNone, i32t, 52, &[three, two, x]),
            15 => self.s.m.bin(b, Bin::URem, x, small),
            16 => self.s.m.bin(b, Bin::UDiv, x, small),
            17 => self.s.op(b, "waveReadLaneFirst.i32", Attr::ReadNone, i32t, 118, &[x]),
            _ => self.s.m.bin(b, Bin::Add, x, small),
        };
        self.pool.push(v);
    }

    fn raw(&mut self, h: V, at: V, write: bool) {
        let (b, iu) = (self.b, self.s.m.undef(self.s.t.i32));
        let n = self.rng(4) as u32 + 1;
        let (mask, align) = (self.s.m.i8(((1u32 << n) - 1) as u8), self.s.m.i32(4));
        if write {
            let x = self.pick();
            let void = self.s.t.void;
            self.s.op(b, "rawBufferStore.i32", Attr::NoUnwind, void, 140, &[h, at, iu, x, x, x, x, mask, align]);
        } else {
            let ret = self.s.t.res_ret;
            let r = self.s.op(b, "rawBufferLoad.f32", Attr::ReadOnly, ret, 139, &[h, at, iu, mask, align]);
            let x = self.s.m.extract(b, r, 0);
            let x = self.s.m.cast(b, Cast::Bitcast, x, self.s.t.i32);
            // Read, so that it is not dropped: stored where it may go on.
            self.pool.push(x);
            let own = self.s.root_uav_handle(5, false);
            let (zero, void, one) = (self.s.m.i32(0), self.s.t.void, self.s.m.i8(1));
            self.s.op(b, "rawBufferStore.i32", Attr::NoUnwind, void, 140, &[own, zero, iu, x, iu, iu, iu, one, align]);
        }
    }

    fn access(&mut self) {
        let (b, at, write) = (self.b, self.pick(), self.rng(2) == 0);
        match self.rng(6) {
            0 => {
                let h = if write { self.s.root_uav_handle(2, false) } else { self.s.root_srv_handle(1) };
                self.raw(h, at, write);
            }
            // The rows of a constant buffer.
            1 => {
                let h = self.s.root_cbv_handle(3);
                let ret = self.s.t.cbuf_ret;
                let r = self.s.op(b, "cbufferLoadLegacy.i32", Attr::ReadOnly, ret, 59, &[h, at]);
                let x = self.s.m.extract(b, r, 1);
                self.pool.push(x);
                let to = self.s.root_uav_handle(2, false);
                self.raw(to, x, true);
            }
            // A view of the heap.
            2 => {
                let props = if write { (11 | 0x1000, 0) } else { (11, 0) };
                let h = self.s.heap_handle(b, at, false, true, props);
                let x = self.pick();
                self.raw(h, x, write);
            }
            // A root view through the heap.
            3 => {
                let (i, base) = (self.user(VIEW), self.user(VIEW + 1));
                let h = self.s.heap_handle(self.s.entry, i, false, false, (11 | 0x1000, 0));
                let at = self.s.m.bin(b, Bin::Add, at, base);
                let four = self.s.m.i32(4);
                let at = if self.rng(2) == 0 { at } else { self.s.m.bin(b, Bin::Add, four, at) };
                self.raw(h, at, write);
            }
            // A pointer in user data and an offset, as `lower::Lower::memory`.
            _ => {
                let k = self.rng(3) as u32 * 2;
                let (lo, hi) = (self.user(k), self.user(k + 1));
                let sum = self.s.m.bin(b, Bin::Add, lo, at);
                let carry = self.s.m.cmp(b, pred::IULT, sum, lo);
                let carry = self.s.m.cast(b, Cast::ZExt, carry, self.s.t.i32);
                let mask = self.s.m.i32(0xFF);
                let hi = self.s.m.bin(b, Bin::And, hi, mask);
                let hi = self.s.m.bin(b, Bin::Add, hi, carry);
                let (start, page) = (self.pick(), self.s.m.i32(!0xFFFF));
                let start = self.s.m.bin(b, Bin::And, start, page);
                let given = self.s.m.bin(b, Bin::Sub, sum, start);
                let props = if write { (11 | 0x1000, 0) } else { (11, 0) };
                // (The view is found by the address, as there.)
                let view = self.s.m.bin(b, Bin::Xor, hi, start);
                let h = self.s.heap_handle(b, view, false, true, props);
                self.s.m.pointers.insert(h, Pointer { lo: sum, hi, given });
                let (k, not3) = (self.s.m.i32(self.seed as u32 % 8 * 4), self.s.m.i32(!3));
                let at = match self.rng(3) {
                    0 => given,
                    1 => self.s.m.bin(b, Bin::Add, given, k),
                    _ => self.s.m.bin(b, Bin::And, given, not3),
                };
                self.raw(h, at, write);
            }
        }
    }

    fn steps(&mut self, n: u64) {
        for _ in 0..n {
            if self.rng(3) == 0 { self.access() } else { self.value() }
        }
    }

    /// An if with values that meet behind it, or a loop with one it carries
    /// along and one it counts.
    fn region(&mut self) {
        let (x, y) = (self.pick(), self.pick());
        let c = self.s.m.cmp(self.b, pred::IULT, x, y);
        let i32t = self.s.t.i32;
        let (known, flags) = (self.pool.len(), self.flags.len());
        if self.rng(2) == 0 {
            let [then, other, join] = [0; 3].map(|_| self.s.m.new_block());
            self.s.m.terminate(self.b, Term::CondBr(c, then, other));
            let mut ends = Vec::new();
            for side in [then, other] {
                self.b = side;
                let n = 1 + self.rng(4);
                self.steps(n);
                let v = self.pick();
                ends.push((v, self.b));
                self.s.m.terminate(self.b, Term::Br(join));
                self.pool.truncate(known);
                self.flags.truncate(flags);
            }
            self.b = join;
            let p = self.s.m.phi(join, i32t);
            self.s.m.set_phi(p, ends);
            self.pool.push(p);
        } else {
            let [head, body, done] = [0; 3].map(|_| self.s.m.new_block());
            let before = self.b;
            self.s.m.terminate(before, Term::Br(head));
            let (count, carried) = (self.s.m.phi(head, i32t), self.s.m.phi(head, i32t));
            let turns = 1 + self.rng(4) as u32;
            let last = self.s.m.i32(turns);
            let more = self.s.m.cmp(head, pred::IULT, count, last);
            self.s.m.terminate(head, Term::CondBr(more, body, done));
            self.b = body;
            self.pool.extend([count, carried]);
            let n = 1 + self.rng(4);
            self.steps(n);
            let one = self.s.m.i32(1);
            let next = self.s.m.bin(self.b, Bin::Add, count, one);
            let go = if self.rng(2) == 0 { carried } else { self.pick() };
            let (zero, end) = (self.s.m.i32(0), self.b);
            self.s.m.terminate(end, Term::Br(head));
            self.s.m.set_phi(count, vec![(zero, before), (next, end)]);
            self.s.m.set_phi(carried, vec![(x, before), (go, end)]);
            self.pool.truncate(known);
            self.flags.truncate(flags);
            self.pool.extend([count, carried]);
            self.b = done;
        }
    }
}

fn program(seed: u64) -> (Shader, Vec<UserData>, [u32; 3]) {
    let s = Shader::new(false);
    let b = s.entry;
    let mut m = Maker { s, b, seed: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1, pool: Vec::new(), flags: Vec::new() };
    let threads = [[8, 8, 1], [64, 1, 1], [4, 4, 4]][m.rng(3) as usize];
    let i32t = m.s.t.i32;
    for (name, code) in [("threadId.i32", 93), ("groupId.i32", 94), ("threadIdInGroup.i32", 95)] {
        let c = m.s.m.i32(m.seed as u32 % 3);
        let v = m.s.op(b, name, Attr::ReadNone, i32t, code, &[c]);
        m.pool.push(v);
    }
    let flat = m.s.op(b, "flattenedThreadIdInGroup.i32", Attr::ReadNone, i32t, 96, &[]);
    let lane = m.s.op(b, "waveGetLaneIndex", Attr::ReadOnly, i32t, 111, &[]);
    m.pool.extend([flat, lane]);
    for k in 6..9 {
        let v = m.user(k);
        m.pool.push(v);
    }
    for k in [0, 16, 1000] {
        let v = m.s.m.i32(k);
        m.pool.push(v);
    }
    for _ in 0..1 + m.rng(3) {
        let n = 2 + m.rng(6);
        m.steps(n);
        if m.rng(2) == 0 {
            m.region();
        }
    }
    let n = 1 + m.rng(4);
    m.steps(n);
    m.access();
    m.s.m.terminate(m.b, Term::Ret);
    let user = (0..VIEW)
        .map(|index| UserData { index, slot: 0, root: RootType::Constants, dword: index })
        .chain([(VIEW, ROOT_UAV_VIEW), (VIEW + 1, ROOT_VIEW_OFFSET)].map(|(index, dword)| UserData { index, slot: VIEW_SLOT, root: RootType::Descriptor, dword }))
        .collect();
    (m.s, user, threads)
}

#[test]
fn no_access_of_a_random_program_is_outside_its_reach() {
    let before = check::seen();
    for seed in 1..=1200 {
        let (s, user, threads) = program(seed);
        super::bitcode::opt::check::ssa(&s.m).unwrap_or_else(|e| panic!("program {seed}: {e}"));
        let reach = s.m.reach(threads, &user);
        check::hold(&s.m, &reach, &user);
    }
    let after = check::seen();
    let [programs, complete, accesses, ranged] =
        [after.programs - before.programs, after.complete - before.complete, after.accesses - before.accesses, after.ranged - before.ranged];
    println!("{programs} programs, {complete} told whole, {accesses} accesses, {ranged} of them in a range");
    assert!(complete * 10 > programs * 9 && ranged * 3 > accesses, "{complete} of {programs}, {ranged} of {accesses}");
}
