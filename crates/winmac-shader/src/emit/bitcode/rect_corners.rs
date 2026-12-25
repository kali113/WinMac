//! Mac (`emit::Options::rect_corners`, `WINMAC_METAL_RECT_DIRECT=1`): a vertex program that draws the console's
//! rectangle lists as plain triangles.
//!
//! A rectangle comes as three vertices and its fourth corner is worked out from what the vertex program made of them.
//! Metal has neither rectangle lists nor geometry programs, so `emit::rect::rectangle_gs` runs as a mesh program behind
//! the vertex program as an object program: two stages, and a detour on chips without the hardware for them.
//!
//! The change made here lets the vertex program do that itself, drawn as a triangle list of six vertices a rectangle.
//! Vertex `n` belongs to rectangle `n / 6`; the title's program runs one after another for that rectangle's three
//! vertices, `n / 6 * 3` and the two after it, with what it would write out held back. Then the corner `n % 6` stands
//! for is written, by the arithmetic of `rectangle_gs`, operation for operation and in its order: vertices 0 to 2 are
//! the title's own, 3 to 5 the corner before the right angle, the one after it and the one completed.
//!
//! A program is left as it was, and the caller told why, where three runs in one could do something else than three
//! vertices do: where it writes anything but its outputs, where an output is not written once whatever way the program
//! takes, where it asks the lanes beside it for something made of its own vertex (they hold other corners here), and
//! where it never asks which vertex it is.

use std::collections::HashSet;

use super::opt::{Effect, effect, map_operands};
use super::{Bin, Block, Module, Op, Term, V, for_each_operand, pred, successors};

/// How often the title's program runs in one of the new: once for each vertex of a rectangle.
const RUNS: usize = 3;

/// One output channel: its element and column, the call that writes it, and whether it is a float.
struct Written {
    id: i64,
    col: i64,
    call: u32,
    float: bool,
}

impl Module {
    /// Makes the change of the module notes. `vertex` is the number of the input with the vertex's own number,
    /// `position` that of the output with its position. On an error the module is as it was, and does the same.
    pub(crate) fn complete_rectangles(&mut self, vertex: usize, position: usize) -> Result<(), &'static str> {
        let reached = self.reached();
        let (asks, mut written, end) = self.one_vertex(&reached, vertex)?;
        written.sort_by_key(|w| (w.id, w.col));
        let place = |col| written.iter().position(|w| w.float && (w.id, w.col) == (position as i64, col));
        let (Some(x), Some(y)) = (place(0), place(1)) else {
            return Err("it writes no position");
        };

        // The title's program, to run three times behind a beginning of its own.
        let program = std::mem::take(&mut self.blocks);
        let made = self.insts.len();
        let start = self.new_block();
        let ask = self.insts[asks[0] as usize].clone();
        let n = self.push(start, ask.ty, ask.op);
        let (one, two, three, six) = (self.i32(1), self.i32(2), self.i32(3), self.i32(6));
        let rectangle = self.bin(start, Bin::UDiv, n, six);
        let corner = self.bin(start, Bin::URem, n, six);
        let v0 = self.bin(start, Bin::Mul, rectangle, three);
        let own = [v0, self.bin(start, Bin::Add, v0, one), self.bin(start, Bin::Add, v0, two)];
        let outputs: HashSet<u32> = written.iter().map(|w| w.call).collect();
        let mut values: [Vec<V>; RUNS] = Default::default();
        let mut before = start;
        for (run, &own) in own.iter().enumerate() {
            let at = self.blocks.len();
            self.terminate(before, Term::Br(at));
            // Every value the run makes anew.
            let mut to: Vec<Option<V>> = vec![None; made];
            for &i in &asks {
                to[i as usize] = Some(own);
            }
            for (_, block) in program.iter().enumerate().filter(|(b, _)| reached[*b]) {
                for &i in block.phis.iter().chain(&block.body) {
                    if to[i as usize].is_none() && !outputs.contains(&i) {
                        to[i as usize] = Some(V::Inst(self.insts.len() as u32));
                        let inst = self.insts[i as usize].clone();
                        self.insts.push(inst);
                    }
                }
            }
            let of = |v: V| match v {
                V::Inst(i) => to[i as usize].unwrap_or(v),
                v => v,
            };
            for (b, block) in program.iter().enumerate() {
                let mut copy = Block::default();
                if reached[b] {
                    // A read of the vertex's number has no counterpart but the number itself.
                    let kept = |i: &&u32| !asks.contains(i) && !outputs.contains(i);
                    let named = |i: &u32| match to[*i as usize] {
                        Some(V::Inst(i)) => i,
                        _ => unreachable!("made above"),
                    };
                    copy.phis = block.phis.iter().map(named).collect();
                    copy.body = block.body.iter().filter(kept).map(named).collect();
                    copy.term = block.term.map(|t| match t {
                        Term::Br(t) => Term::Br(at + t),
                        Term::CondBr(c, t, f) => Term::CondBr(of(c), at + t, at + f),
                        Term::Ret => Term::Ret,
                    });
                    for &i in copy.phis.iter().chain(&copy.body) {
                        let op = &mut self.insts[i as usize].op;
                        map_operands(op, of);
                        if let Op::Phi(incoming) = op {
                            incoming.retain(|x| reached[x.1]);
                            incoming.iter_mut().for_each(|x| x.1 += at);
                        }
                    }
                }
                self.blocks.push(copy);
            }
            values[run] = written.iter().map(|w| of(self.value_written(w.call))).collect();
            before = at + end;
        }
        self.write_corner(before, corner, &written, &values, [x, y]);
        self.terminate(before, Term::Ret);
        Ok(())
    }

    /// The program's reads of input `vertex`, what it writes, and the block it ends in, where it is one that can run
    /// three times in one (module notes); why not elsewhere.
    #[allow(clippy::type_complexity)]
    fn one_vertex(&self, reached: &[bool], vertex: usize) -> Result<(Vec<u32>, Vec<Written>, usize), &'static str> {
        let blocks = || (0..self.blocks.len()).filter(|&b| reached[b]);
        let mut ends = blocks().filter(|&b| matches!(self.blocks[b].term, Some(Term::Ret)));
        let (Some(end), None) = (ends.next(), ends.next()) else {
            return Err("it does not end in one place");
        };
        if blocks().any(|b| self.blocks[b].term.is_none() || successors(self.blocks[b].term).contains(&0)) {
            return Err("it goes back to its beginning");
        }
        let int = |v: V| self.int_value(v);
        let (mut asks, mut written) = (Vec::new(), Vec::<Written>::new());
        for b in blocks() {
            for &i in &self.blocks[b].body {
                let (f, args) = match &self.insts[i as usize].op {
                    Op::Call(f, args) => (&self.funcs[*f as usize], args),
                    Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => return Err("it writes memory"),
                    _ => continue,
                };
                let name = f.name.strip_prefix("dx.op.").unwrap_or(&f.name);
                if name.starts_with("loadInput.") {
                    if int(args[1]) == Some(vertex as i64) {
                        asks.push(i);
                    }
                    continue;
                }
                if let Some(kind) = name.strip_prefix("storeOutput.") {
                    let (Some(id), Some(0), Some(col)) = (int(args[1]), int(args[2]), int(args[3])) else {
                        return Err("it chooses which output to write");
                    };
                    let float = match kind {
                        "f32" => true,
                        "i32" => false,
                        _ => return Err("it writes an output of another type"),
                    };
                    if written.iter().any(|w| (w.id, w.col) == (id, col)) || !self.always_once(b, end) {
                        return Err("an output is not written once on every way through it");
                    }
                    written.push(Written { id, col, call: i, float });
                    continue;
                }
                match effect(f) {
                    Effect::Writes => return Err("it writes more than its outputs"),
                    Effect::Lanes if !name.starts_with("waveReadLaneFirst.") || !self.same_in_every_lane(args[1]) => {
                        return Err("it asks other vertices");
                    }
                    _ => {}
                }
            }
        }
        if asks.is_empty() {
            return Err("it never asks which vertex it is");
        }
        Ok((asks, written, end))
    }

    /// Whether every way from the beginning to block `end` goes through block `b`, once.
    fn always_once(&self, b: usize, end: usize) -> bool {
        // The blocks reached from `from` without going into `b` again.
        let past = |from: &[usize]| {
            let mut seen = vec![false; self.blocks.len()];
            let mut stack: Vec<usize> = from.iter().copied().filter(|&s| s != b).collect();
            while let Some(s) = stack.pop() {
                if !std::mem::replace(&mut seen[s], true) {
                    stack.extend(successors(self.blocks[s].term).iter().copied().filter(|&t| t != b));
                }
            }
            seen
        };
        let next = successors(self.blocks[b].term);
        let after = past(&next);
        let again = next.contains(&b) || (0..after.len()).any(|s| after[s] && successors(self.blocks[s].term).contains(&b));
        !again && (b == 0 || b == end || !past(&[0])[end])
    }

    /// Whether `v` is made of nothing a vertex or the way it took has a say in: no input, no value joined from two ways.
    fn same_in_every_lane(&self, v: V) -> bool {
        let (mut seen, mut stack) = (HashSet::new(), vec![v]);
        while let Some(v) = stack.pop() {
            let V::Inst(i) = v else { continue };
            if !seen.insert(i) {
                continue;
            }
            let op = &self.insts[i as usize].op;
            match op {
                Op::Phi(_) => return false,
                Op::Call(f, _) if self.funcs[*f as usize].name.starts_with("dx.op.loadInput.") => return false,
                _ => for_each_operand(op, |v| stack.push(v)),
            }
        }
        true
    }

    /// The value output call `call` writes.
    fn value_written(&self, call: u32) -> V {
        match &self.insts[call as usize].op {
            Op::Call(_, args) => args[4],
            _ => unreachable!("an output's call"),
        }
    }

    /// Writes vertex `corner` (0 to 5) of a rectangle at the end of `block`, from what the three runs would have written
    /// (`values`, in the order of `written`): `rectangle_gs`'s two triangles. `position`: where x and y are in it.
    fn write_corner(&mut self, block: usize, corner: V, written: &[Written], values: &[Vec<V>; RUNS], position: [usize; 2]) {
        let b = block;
        // These keep their order and rounding whatever the program's own arithmetic may do.
        let exactly = |m: &mut Self, op: Bin, p: V, q: V| {
            let v = m.bin(b, op, p, q);
            if let V::Inst(i) = v {
                m.exact.insert(i);
            }
            v
        };
        let side = |m: &mut Self, i: usize, j: usize| {
            let [x, y] = position.map(|c| {
                let d = exactly(m, Bin::Sub, values[i][c], values[j][c]);
                exactly(m, Bin::Mul, d, d)
            });
            exactly(m, Bin::Add, x, y)
        };
        let (d12, d20, d01) = (side(self, 1, 2), side(self, 2, 0), side(self, 0, 1));
        let longest = |m: &mut Self, d: V, others: [V; 2]| {
            let [p, q] = others.map(|o| m.cmp(b, pred::OGT, d, o));
            m.bin(b, Bin::And, p, q)
        };
        let (at0, at2) = (longest(self, d12, [d20, d01]), longest(self, d01, [d12, d20]));
        // By which vertex has the right angle: opposite the longest side, else the second.
        let by_angle = |m: &mut Self, [a0, a1, a2]: [V; 3]| {
            let v = m.select(b, at2, a2, a1);
            m.select(b, at0, a0, v)
        };
        let is: Vec<V> = (0..5)
            .map(|k| {
                let k = self.i32(k);
                self.cmp(b, pred::EQ, corner, k)
            })
            .collect();
        let mut chosen = Vec::with_capacity(written.len());
        for (k, w) in written.iter().enumerate() {
            let [v0, v1, v2] = [0, 1, 2].map(|run| values[run][k]);
            let before = by_angle(self, [v2, v0, v1]);
            let after = by_angle(self, [v1, v2, v0]);
            let fourth = if w.float {
                let right = by_angle(self, [v0, v1, v2]);
                let sum = exactly(self, Bin::Add, before, after);
                exactly(self, Bin::Sub, sum, right)
            } else {
                before
            };
            let mut v = fourth;
            for (&is, this) in is.iter().zip([v0, v1, v2, before, after]).rev() {
                v = self.select(b, is, this, v);
            }
            chosen.push(v);
        }
        for (w, v) in written.iter().zip(chosen) {
            let mut call = self.insts[w.call as usize].clone();
            if let Op::Call(_, args) = &mut call.op {
                args[4] = v;
            }
            self.push(b, call.ty, call.op);
        }
    }
}
