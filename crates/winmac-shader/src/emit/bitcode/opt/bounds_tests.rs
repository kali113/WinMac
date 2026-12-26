//! [`super::bounds`]: a check goes only if it holds for every thread, tried on made-up index arithmetic beside its values
//! in each thread of a group.

use super::super::{Attr, Bin, Module, Term, Ty, V, pred};

const THREADS: [u32; 3] = [8, 4, 2];
const COUNT: usize = 64;

/// A value of the module, and what it is in each thread, for every pass of the loop around it.
type Known = (V, Vec<u32>);

struct Kit {
    m: Module,
    word: Ty,
    b: usize,
    seed: u32,
}

impl Kit {
    fn new(seed: u32) -> (Self, Vec<Known>) {
        let mut m = Module::default();
        let word = m.int(32);
        let b = m.new_block();
        let of_axis = m.func_ty(word, vec![word, word]);
        let of_group = m.func_ty(word, vec![word]);
        let id = m.function("dx.op.threadIdInGroup.i32", of_axis, Some(Attr::ReadNone), false);
        let flat = m.function("dx.op.flattenedThreadIdInGroup.i32", of_group, Some(Attr::ReadNone), false);
        let [k95, k96] = [95, 96].map(|k| m.i32(k));
        let mut ids: Vec<Known> = (0..3u32)
            .map(|axis| {
                let at = m.i32(axis);
                let below = [1, THREADS[0], THREADS[0] * THREADS[1]][axis as usize];
                let each = (0..COUNT as u32).map(|t| t / below % THREADS[axis as usize]).collect();
                (m.call(b, id, vec![k95, at]), each)
            })
            .collect();
        ids.push((m.call(b, flat, vec![k96]), (0..COUNT as u32).collect()));
        (Self { m, word, b, seed }, ids)
    }

    fn pick(&mut self, n: usize) -> usize {
        self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.seed >> 8) as usize % n
    }

    fn constant(&mut self, x: u32, passes: usize) -> Known {
        (self.m.i32(x), vec![x; COUNT * passes])
    }

    /// `n` more values made of `from`.
    fn grow(&mut self, from: &mut Vec<Known>, n: usize, passes: usize) {
        for _ in 0..n {
            let (x, a) = from[self.pick(from.len())].clone();
            let (y, c) = match self.pick(3) {
                0 => from[self.pick(from.len())].clone(),
                _ => {
                    let k = [0, 1, 2, 3, 4, 7, 8, 16, 31, u32::MAX][self.pick(10)];
                    self.constant(k, passes)
                }
            };
            type Do = fn(u32, u32) -> u32;
            let ops: [(Bin, Do); 8] = [
                (Bin::Add, u32::wrapping_add),
                (Bin::Sub, u32::wrapping_sub),
                (Bin::Mul, u32::wrapping_mul),
                (Bin::And, |x, y| x & y),
                (Bin::Or, |x, y| x | y),
                (Bin::Xor, |x, y| x ^ y),
                (Bin::Shl, u32::wrapping_shl),
                (Bin::LShr, u32::wrapping_shr),
            ];
            let k = self.pick(9);
            let made = if k == 8 {
                let four = self.m.i32(4);
                let lower = self.m.cmp(self.b, pred::IULT, x, four);
                let each = a.iter().zip(&c).map(|(&x, &y)| if x < 4 { x } else { y }).collect();
                (self.m.select(self.b, lower, x, y), each)
            } else {
                if k >= 6 && c.iter().any(|&y| y >= 32) {
                    continue; // no value
                }
                let each = a.iter().zip(&c).map(|(&x, &y)| ops[k].1(x, y)).collect();
                (self.m.bin(self.b, ops[k].0, x, y), each)
            };
            from.push(made);
        }
    }

    /// A check of each value against `words`, noted as the lowering does, and whether it holds in every thread.
    fn check(&mut self, values: &[Known], words: u32, checks: &mut Vec<(V, bool)>) {
        for (v, each) in values {
            let n = self.m.i32(words);
            let check = self.m.cmp(self.b, pred::IULT, *v, n);
            self.m.shared_bounds.push(check);
            let other = self.m.bool(false);
            // What reads it, to see it replaced.
            let read = self.m.bin(self.b, Bin::Xor, check, other);
            checks.push((read, each.iter().all(|&x| x < words)));
        }
    }

    /// How many checks went, all of those that hold; and how many hold.
    fn proven(mut self, checks: &[(V, bool)]) -> [usize; 2] {
        self.m.prove_bounds(THREADS);
        let gone: Vec<bool> = checks
            .iter()
            .map(|(read, _)| match self.m.op_of(*read) {
                Some(&super::Op::Bin(_, check, _)) => self.m.int_value(check).is_some(),
                _ => panic!(),
            })
            .collect();
        assert!(gone.iter().zip(checks).all(|(gone, (_, holds))| !gone || *holds), "a check that can fail is gone");
        [gone, checks.iter().map(|c| c.1).collect()].map(|x: Vec<bool>| x.iter().filter(|x| **x).count())
    }
}

#[test]
fn a_check_goes_only_where_every_thread_is_inside() {
    let mut sum = [0; 2];
    for seed in 0..400 {
        let (mut kit, mut values) = Kit::new(seed);
        let mut checks = Vec::new();
        kit.grow(&mut values, 24, 1);
        let words = [1, 7, 8, 32, 63, 64, 128][kit.pick(7)];
        kit.check(&values, words, &mut checks);
        kit.m.terminate(kit.b, Term::Ret);
        let [gone, hold] = kit.proven(&checks);
        sum = [sum[0] + gone, sum[1] + hold];
    }
    // (Not all: two values that hang together are taken as if they did not.)
    assert!(sum[0] * 5 > sum[1] * 4, "{sum:?}");
}

#[test]
fn a_loop_counter_is_followed_only_to_an_end_it_has() {
    let (mut followed, mut endless) = (0, 0);
    for seed in 0..2000 {
        let (mut kit, ids) = Kit::new(seed);
        let first = [0, 0, 1, 5, u32::MAX][kit.pick(5)];
        let step = [1, 1, 2, 3, u32::MAX, 0][kit.pick(6)];
        let limit = [0, 1, 8, 9, 12, 64, u32::MAX - 4][kit.pick(7)];
        type Holds = fn(u32, u32) -> bool;
        let tests: [(u8, Holds); 10] = [
            (pred::EQ, |x, l| x == l),
            (pred::NE, |x, l| x != l),
            (pred::IUGE, |x, l| x >= l),
            (pred::IUGT, |x, l| x > l),
            (pred::IULT, |x, l| x < l),
            (pred::IULE, |x, l| x <= l),
            (pred::SGE, |x, l| x as i32 >= l as i32),
            (pred::SGT, |x, l| x as i32 > l as i32),
            (pred::SLT, |x, l| (x as i32) < l as i32),
            (pred::SLE, |x, l| x as i32 <= l as i32),
        ];
        let (test, holds) = tests[kit.pick(tests.len())];
        let leaves = kit.pick(2) == 0;
        // Its values, up to more passes than are followed.
        let (mut x, mut taken) = (first, Vec::new());
        while taken.len() < 200 {
            taken.push(x);
            x = x.wrapping_add(step);
            if holds(x, limit) == leaves {
                break;
            }
        }
        let ends = taken.len() < 200;
        let (head, body, out) = (kit.b, kit.m.new_block(), kit.m.new_block());
        kit.m.terminate(head, Term::Br(body));
        kit.b = body;
        let phi = kit.m.phi(body, kit.word);
        let mut values: Vec<Known> = (ids.into_iter())
            .map(|(v, each)| (v, taken.iter().flat_map(|_| each.clone()).collect()))
            .collect();
        values.push((phi, taken.iter().flat_map(|&x| [x; COUNT]).collect()));
        kit.grow(&mut values, 6, taken.len());
        let mut checks = Vec::new();
        kit.check(&values, 64, &mut checks);
        let [by, to, start] = [step, limit, first].map(|k| kit.m.i32(k));
        let next = kit.m.bin(body, Bin::Add, phi, by);
        let mut end = kit.m.cmp(body, test, next, to);
        if kit.pick(3) == 0 {
            // Another condition may end it as well.
            let other = kit.m.cmp(body, pred::EQ, values[0].0, to);
            end = kit.m.bin(body, if leaves { Bin::Or } else { Bin::And }, end, other);
        }
        let mut from = vec![(start, head), (next, body)];
        from.rotate_left(seed as usize % 2);
        kit.m.set_phi(phi, from);
        kit.m.terminate(body, if leaves { Term::CondBr(end, out, body) } else { Term::CondBr(end, body, out) });
        kit.m.terminate(out, Term::Ret);
        let counter = checks[4];
        kit.m.prove_bounds(THREADS);
        let gone = |v: V| match kit.m.op_of(v) {
            Some(&super::Op::Bin(_, check, _)) => kit.m.int_value(check).is_some(),
            _ => panic!(),
        };
        for &(read, holds) in &checks {
            assert!(!gone(read) || holds, "seed {seed}: {first} + {step} until {test} {limit}, {leaves}");
        }
        followed += usize::from(gone(counter.0));
        endless += usize::from(!ends && !gone(counter.0));
    }
    assert!(followed > 200 && endless > 200, "{followed} {endless}");
}
