//! Made-up characters for the tests: programs of the two sizes known, with random numbers, and what they
//! give when every step is followed in turn, as the title's own dispatches do. Nothing here is from the game.
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use super::plan::Step;

pub(super) const SMALL: u32 = 440;
pub(super) const GATHERED: [u32; 8] = [52, 56, 52, 56, 52, 56, 56, 57];
pub(super) const WIDTHS: [u32; 8] = [1932, 1932, 1932, 1932, 1932, 1932, 1932, 1938];
pub(crate) const OUTPUTS: u32 = 15_462;
pub(super) const OUTPUT_IDS: u32 = 1760;
pub(super) const HEADER: usize = 40;
pub(crate) const INPUTS: usize = 159;
pub(super) const CONSTANTS: usize = 35;

pub(super) struct Sizes {
    encode: [u32; 8],
    side: [u32; 8],
    joined: [u32; 4],
    joined_side: [u32; 4],
    pub(super) deep: [u32; 2],
    turn: [u32; 2],
}

pub(super) const MODELS: [Sizes; 2] = [
    Sizes {
        encode: [40, 56, 40, 48, 40, 36, 52, 48],
        side: [80, 128, 116, 108, 64, 44, 52, 60],
        joined: [76, 60, 56, 96],
        joined_side: [120, 112, 60, 40],
        deep: [56, 120],
        turn: [48, 120],
    },
    Sizes {
        encode: [32, 44, 40, 52, 44, 40, 40, 48],
        side: [104, 128, 64, 84, 76, 52, 60, 52],
        joined: [40, 72, 68, 76],
        joined_side: [76, 120, 52, 52],
        deep: [44, 108],
        turn: [40, 112],
    },
];

pub(super) struct Assembler {
    steps: Vec<(u8, Step)>,
    scratch: u32,
    weights: u32,
}

impl Assembler {
    fn room(&mut self, count: u32) -> u32 {
        let at = self.scratch;
        self.scratch = (at + count).next_multiple_of(8);
        at
    }

    fn push(&mut self, level: u8, step: Step) {
        self.steps.push((level, step));
    }

    fn slices(&mut self, level: u8, source: u32, width: u32, parts: &[(u32, u32)]) -> Vec<u32> {
        parts
            .iter()
            .map(|&(start, count)| {
                let target = self.room(count);
                self.push(level, Step::Slice { target, source, width, start, count });
                target
            })
            .collect()
    }

    fn products(&mut self, level: u8, near: bool, parts: &[(u32, u32, u32)]) -> Vec<u32> {
        parts
            .iter()
            .map(|&(source, inputs, outputs)| {
                let target = self.room(outputs);
                let weights = self.weights;
                self.weights = (weights + inputs * outputs * 2).next_multiple_of(16);
                self.push(level, Step::Product { target, source, weights, inputs, outputs, near });
                target
            })
            .collect()
    }

    fn joins(&mut self, level: u8, sources: &[u32], counts: &[u32]) -> Vec<u32> {
        (0..counts.len() / 2)
            .map(|i| {
                let counts = [counts[i * 2], counts[i * 2 + 1]];
                let target = self.room(counts[0] + counts[1]);
                self.push(level, Step::Join { target, first: sources[i * 2], second: sources[i * 2 + 1], counts });
                target
            })
            .collect()
    }

    fn moves(&mut self, level: u8, add: bool, parts: &[(u32, u32, u32, u32)]) {
        for &(target, source, start, count) in parts {
            self.push(level, Step::Move { target, source, start, count, add });
        }
    }

    fn program(&self) -> Vec<u8> {
        let words = self.steps.iter().flat_map(|(level, step)| step.words(*level)).chain([0]);
        words.flat_map(u32::to_le_bytes).collect()
    }
}

pub(super) struct Example {
    program: Vec<u8>,
    steps: Vec<Step>,
    levels: Vec<u8>,
    scratch: usize,
    weight_bytes: usize,
}

pub(super) fn starts(counts: &[u32]) -> Vec<(u32, u32)> {
    counts
        .iter()
        .scan(0, |at, &count| {
            *at += count;
            Some((*at - count, count))
        })
        .collect()
}

pub(super) fn zipped(sources: &[u32], inputs: &[u32], outputs: &[u32]) -> Vec<(u32, u32, u32)> {
    sources.iter().zip(inputs).zip(outputs).map(|((&source, &inputs), &outputs)| (source, inputs, outputs)).collect()
}

pub(super) fn paired(counts: &[u32]) -> Vec<u32> {
    counts.as_chunks::<2>().0.iter().map(|[a, b]| a + b).collect()
}

pub(super) fn twins(counts: &[u32]) -> Vec<u32> {
    (0..counts.len()).map(|i| counts[i ^ 1]).collect()
}

pub(super) fn assemble(sizes: &Sizes) -> Example {
    let gathered: u32 = GATHERED.iter().sum();
    let table_end = OUTPUT_IDS + OUTPUTS * 4;
    let mut a = Assembler { steps: Vec::new(), scratch: OUTPUTS.next_multiple_of(8), weights: table_end.next_multiple_of(16) };
    let clamped = a.room(SMALL);
    a.push(0, Step::Clamp { target: clamped, count: SMALL });
    a.push(0, Step::Clear { count: OUTPUTS.next_multiple_of(8) });
    let inputs = a.room(gathered);
    a.push(1, Step::Gather { target: inputs, source: clamped, ids: 0, count: gathered, last: false });
    let slices = a.slices(2, inputs, gathered, &[starts(&GATHERED), starts(&GATHERED)].concat());
    let encode = a.products(3, false, &zipped(&slices[..8], &GATHERED, &sizes.encode));
    let skip = a.products(3, false, &zipped(&slices[8..], &GATHERED, &WIDTHS));
    let pairs = a.joins(4, &encode, &sizes.encode);
    let side = a.products(4, false, &zipped(&encode, &sizes.encode, &sizes.side));
    let joined = a.products(5, false, &zipped(&pairs, &paired(&sizes.encode), &sizes.joined));
    let pairs = a.joins(6, &joined, &sizes.joined);
    let joined_side = a.products(6, false, &zipped(&joined, &sizes.joined, &sizes.joined_side));
    let deep = a.products(7, false, &zipped(&pairs, &paired(&sizes.joined), &sizes.deep));
    a.joins(8, &deep, &sizes.deep);
    let turn = a.products(8, false, &zipped(&deep, &sizes.deep, &sizes.turn));

    let quarters = [0, 3864, 7728, 11_592];
    let eighths: Vec<u32> = (0..8).map(|i| i * 1932).collect();
    a.moves(9, true, &[(7728, turn[0], 0, sizes.turn[0]), (0, turn[1], 0, sizes.turn[1])]);
    let risen = twins(&sizes.turn);
    let sources = a.slices(10, 0, OUTPUTS, &[(0, risen[0]), (7728, risen[1])]);
    let spread = twins(&sizes.joined_side);
    let rise = a.products(11, true, &zipped(&sources, &risen, &paired(&spread)));
    let parts = |sources: &[u32], counts: &[u32], targets: &[u32]| -> Vec<(u32, u32, u32, u32)> {
        let start = |i: usize| if i.is_multiple_of(2) { 0 } else { counts[i - 1] };
        (0..counts.len()).map(|i| (targets[i], sources[i / 2], start(i), counts[i])).collect()
    };
    a.moves(12, false, &parts(&rise, &spread, &quarters));
    let crossed: Vec<_> = (0..4).map(|i| (quarters[i ^ 1], joined_side[i], 0, sizes.joined_side[i])).collect();
    a.moves(13, true, &crossed);
    let ranges: Vec<_> = quarters.iter().copied().zip(spread.iter().copied()).collect();
    let sources = a.slices(14, 0, OUTPUTS, &ranges);
    let expand = twins(&sizes.side);
    let widened = a.products(15, true, &zipped(&sources, &spread, &paired(&expand)));
    a.moves(16, false, &parts(&widened, &expand, &eighths));
    let crossed: Vec<_> = (0..8).map(|i| (eighths[i ^ 1], side[i], 0, sizes.side[i])).collect();
    a.moves(17, true, &crossed);
    let ranges: Vec<_> = eighths.iter().copied().zip(expand.iter().copied()).collect();
    let sources = a.slices(18, 0, OUTPUTS, &ranges);
    let wide = a.products(19, true, &zipped(&sources, &expand, &WIDTHS));
    let whole = |sources: &[u32]| -> Vec<_> { (0..8).map(|i| (eighths[i], sources[i], 0, WIDTHS[i])).collect() };
    a.moves(20, false, &whole(&wide));
    a.moves(21, true, &whole(&skip));
    a.push(22, Step::Gather { target: 0, source: 0, ids: OUTPUT_IDS, count: OUTPUTS, last: true });
    Example {
        program: a.program(),
        steps: a.steps.iter().map(|(_, step)| *step).collect(),
        levels: a.steps.iter().map(|(level, _)| *level).collect(),
        scratch: a.scratch as usize,
        weight_bytes: a.weights as usize,
    }
}

pub(super) fn to_half(value: f32) -> u16 {
    rounded(f64::from(value))
}

pub(super) fn rounded(value: f64) -> u16 {
    let sign = if value.is_sign_negative() { 0x8000 } else { 0 };
    let magnitude = value.abs();
    if value.is_nan() {
        return sign | 0x7e00;
    }
    if magnitude >= 65_520.0 {
        return sign | 0x7c00;
    }
    let exponent = ((magnitude.to_bits() >> 52) as i32 - 1023).max(-14);
    let units = (magnitude / 2f64.powi(exponent - 10)).round_ties_even() as u32;
    sign | ((exponent + 14) as u32 * 1024 + units) as u16
}

pub(super) fn from_half(half: u16) -> f32 {
    let sign = if half & 0x8000 == 0 { 1.0 } else { -1.0 };
    let (exponent, fraction) = (i32::from(half >> 10 & 0x1f), f32::from(half & 0x3ff));
    sign * match exponent {
        0 => fraction * 2f32.powi(-24),
        0x1f if fraction == 0.0 => f32::INFINITY,
        0x1f => f32::NAN,
        _ => (1024.0 + fraction) * 2f32.powi(exponent - 25),
    }
}

pub(super) fn add(a: u16, b: u16) -> u16 {
    to_half(from_half(a) + from_half(b))
}

pub(super) fn fused(a: u16, b: u16, c: u16) -> u16 {
    let [a, b, c] = [a, b, c].map(|half| f64::from(from_half(half)));
    rounded(a * b + c)
}

pub(super) fn quad(v: [u16; 4], m: [u16; 4]) -> u16 {
    let product = |i: usize| to_half(from_half(v[i]) * from_half(m[i]));
    add(fused(v[0], m[0], product(1)), fused(v[2], m[2], product(3)))
}

pub(super) fn halved(mut parts: Vec<u16>) -> u16 {
    while parts.len() > 1 {
        let (low, high) = parts.split_at(parts.len() / 2);
        parts = low.iter().zip(high).map(|(&a, &b)| add(a, b)).collect();
    }
    parts[0]
}

pub(super) fn doubled(mut parts: Vec<u16>) -> u16 {
    while parts.len() > 1 {
        parts = parts.as_chunks::<2>().0.iter().map(|&[a, b]| add(a, b)).collect();
    }
    parts[0]
}

pub(super) fn halves(bytes: &[u8]) -> Vec<u16> {
    bytes.as_chunks::<2>().0.iter().map(|&half| u16::from_le_bytes(half)).collect()
}

pub(super) fn ids(weights: &[u16], at: u32, count: u32) -> Vec<usize> {
    let at = at as usize / 2;
    let halves = weights[at..at + count as usize * 2].as_chunks::<2>().0;
    halves.iter().map(|&[low, high]| usize::from(low) | (usize::from(high) << 16)).collect()
}

pub(super) fn product(vector: &[u16], weights: &[u16], outputs: usize, near: bool) -> Vec<u16> {
    let inputs = vector.len();
    (0..outputs)
        .map(|output| {
            let quads = (0..64)
                .map(|q| {
                    let at = |i: usize| q * 4 + i;
                    let lane = |value: &dyn Fn(usize) -> u16| std::array::from_fn(|i| if at(i) < inputs { value(at(i)) } else { 0 });
                    let weight = |i: usize| weights[if near { output * inputs + i } else { i * outputs + output }];
                    quad(lane(&|i| vector[i]), lane(&weight))
                })
                .collect();
            add(if near { doubled(quads) } else { halved(quads) }, 0)
        })
        .collect()
}

pub(super) fn follow(steps: &[Step], scratch: usize, small: &[u16], weights: &[u16]) -> Vec<u16> {
    let mut held = vec![0u16; scratch];
    let mut result = Vec::new();
    for step in steps {
        let taken = |at: u32, count: u32| held[at as usize..(at + count) as usize].to_vec();
        let (target, values) = match *step {
            Step::Clamp { target, count } => {
                let clamped = small[..count as usize].iter().map(|&value| to_half(from_half(value).clamp(0.0, 1.0)));
                (target, clamped.collect())
            }
            Step::Clear { count } => (0, vec![0; count as usize]),
            Step::Gather { target, source, ids: at, count, last } => {
                let picked = ids(weights, at, count).into_iter().map(|id| held[source as usize + id]).collect();
                if last {
                    result = picked;
                    continue;
                }
                (target, picked)
            }
            Step::Slice { target, source, start, count, .. } => (target, taken(source + start, count)),
            Step::Product { target, source, weights: at, inputs, outputs, near } => {
                (target, product(&taken(source, inputs), &weights[at as usize / 2..], outputs as usize, near))
            }
            Step::Join { target, first, second, counts } => (target, [taken(first, counts[0]), taken(second, counts[1])].concat()),
            Step::Move { target, source, start, count, add: false } => (target, taken(source + start, count)),
            Step::Move { target, source, start, count, add: true } => {
                let sums = taken(target, count).into_iter().zip(taken(source + start, count)).map(|(a, b)| add(a, b));
                (target, sums.collect())
            }
        };
        held[target as usize..target as usize + values.len()].copy_from_slice(&values);
    }
    result
}

pub(crate) struct Random(pub(crate) u64);

impl Random {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ z >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ z >> 31
    }

    pub(crate) fn below(&mut self, most: usize) -> usize {
        (self.next() % most as u64) as usize
    }

    pub(crate) fn value(&mut self, scale: f32) -> u16 {
        let unit = (self.next() >> 40) as f32 / (1u64 << 24) as f32;
        match self.below(64) {
            0 => 0,
            1 => 0x8000,
            2 => to_half((unit - 0.5) * 1e-6),
            _ => to_half((unit * 2.0 - 1.0) * scale),
        }
    }

    pub(crate) fn order(&mut self, count: usize) -> Vec<u32> {
        let mut order: Vec<u32> = (0..count as u32).collect();
        (1..count).rev().for_each(|i| order.swap(i, self.below(i + 1)));
        order
    }
}

pub(super) fn weights_of(example: &Example, random: &mut Random) -> Vec<u8> {
    let gathered = GATHERED.iter().sum::<u32>() as usize;
    let mut words: Vec<u16> = (0..example.weight_bytes / 2).map(|_| random.value(0.35)).collect();
    let orders = [(0, random.order(gathered)), (OUTPUT_IDS as usize, random.order(OUTPUTS as usize))];
    for (at, ids) in orders {
        for (i, id) in ids.iter().enumerate() {
            words[at / 2 + i * 2] = *id as u16;
            words[at / 2 + i * 2 + 1] = (*id >> 16) as u16;
        }
    }
    words.into_iter().flat_map(u16::to_le_bytes).collect()
}

#[derive(Clone)]
pub(super) struct Lane {
    pub(super) kind: u16,
    pub(super) target: u16,
    pub(super) sources: Vec<u16>,
}

pub(super) fn table_of(inputs: u16, constants: &[u16], passes: &[Vec<Lane>]) -> Vec<u16> {
    let mut table = vec![0u16; HEADER];
    table[..constants.len()].copy_from_slice(constants);
    table.extend([inputs, constants.len() as u16, 32, passes.len() as u16, 0, 0, 0, 0]);
    let programs = 32;
    table.resize(HEADER + 8 + programs, 0);
    for program in 0..programs {
        table[HEADER + 8 + program] = (table.len() - HEADER) as u16;
        table.push(passes.len() as u16);
        for pass in passes {
            let lanes: Vec<&Lane> = pass.iter().skip(program).step_by(programs).collect();
            table.push(lanes.len() as u16);
            for lane in lanes {
                let aligned = (table.len() - HEADER).next_multiple_of(8) + HEADER;
                table.resize(aligned, 0);
                let mut at = vec![lane.kind | lane.target << 8, lane.target >> 8 | 1 << 8, 0];
                let mut put = |i: usize, value: u16| {
                    at.resize(at.len().max(i + 2), 0);
                    at[i] |= value << 8;
                    at[i + 1] |= value >> 8;
                };
                lane.sources.iter().enumerate().for_each(|(i, source)| put(i + 2, *source));
                table.extend(at);
            }
        }
    }
    table.resize(table.len().next_multiple_of(2) + 64, 0);
    table
}

pub(super) const FIRST_CONSTANT: usize = INPUTS.next_multiple_of(4);
pub(super) const FIRST_VALUE: usize = FIRST_CONSTANT + CONSTANTS + 1;
pub(super) const VALUES_A_PASS: usize = 90;

pub(super) fn feature_passes(random: &mut Random) -> Vec<Vec<Lane>> {
    let mut known: Vec<u16> = (0..INPUTS).chain(FIRST_CONSTANT..FIRST_CONSTANT + CONSTANTS).map(|at| at as u16).collect();
    let mut passes = Vec::new();
    for pass in 0..5 {
        let lanes: Vec<Lane> = (0..VALUES_A_PASS)
            .map(|i| {
                // A few sines, of the constants (`sure_sine`).
                let kind = if i < 3 { 11 } else { [3, 4, 5, 6, 8, 9, 10][random.below(7)] };
                let mut source = || known[random.below(known.len())];
                let first = source();
                let sources = match kind {
                    11 => vec![(FIRST_CONSTANT + (pass * 3 + i) % CONSTANTS) as u16],
                    6 => vec![first, (FIRST_CONSTANT + i % CONSTANTS) as u16],
                    8 => vec![first],
                    _ => vec![first, source()],
                };
                Lane { kind, target: (FIRST_VALUE + pass * VALUES_A_PASS + i) as u16, sources }
            })
            .collect();
        known.extend(lanes.iter().map(|lane| lane.target));
        passes.push(lanes);
    }
    let taken = (0..SMALL as u16).map(|to| Lane { kind: 2, target: 0, sources: vec![to, known[random.below(known.len())]] });
    passes.push(taken.collect());
    passes
}

pub(super) fn evaluate(kind: u16, a: u16, b: u16) -> u16 {
    let (x, y) = (from_half(a), from_half(b));
    match kind {
        3 => to_half(x + y),
        4 => to_half(x - y),
        5 => to_half(x * y),
        6 => to_half(x * from_half(to_half(1.0 / y))),
        8 => a ^ 0x8000,
        9 if x == y => a | b,
        10 if x == y => a & b,
        9 => to_half(x.min(y)),
        10 => to_half(x.max(y)),
        11 => rounded(sine(a)),
        _ => unreachable!("kind {kind}"),
    }
}

pub(super) fn small_of(inputs: &[u16], constants: &[u16], passes: &[Vec<Lane>]) -> Vec<u16> {
    let mut held = vec![0u16; FIRST_VALUE + passes.len() * VALUES_A_PASS];
    held[..INPUTS].copy_from_slice(&inputs[..INPUTS]);
    held[FIRST_CONSTANT..FIRST_CONSTANT + CONSTANTS].copy_from_slice(constants);
    let mut small = vec![0u16; SMALL as usize];
    for lane in passes.iter().flatten() {
        let source = |i: usize| held[usize::from(lane.sources[i])];
        if lane.kind == 2 {
            small[usize::from(lane.sources[0])] = source(1);
        } else {
            held[usize::from(lane.target)] = evaluate(lane.kind, source(0), source(lane.sources.len() - 1));
        }
    }
    small
}

pub(super) fn bytes_of(halves: &[u16]) -> Vec<u8> {
    halves.iter().copied().flat_map(u16::to_le_bytes).collect()
}

pub(super) fn feature_program() -> Vec<u8> {
    [0x4e, 5, 0, 2, (HEADER as u32 / 8) << 7 | 2, 3, 0].into_iter().flat_map(u32::to_le_bytes).collect()
}
/// The sine of an angle in radians as the title takes it: rounded to turns in half precision first.
pub(super) fn sine(value: u16) -> f64 {
    let scale = f64::from(from_half(12568));
    let x = f64::from(from_half(value));
    let whole = f64::from(from_half(rounded(f64::from(from_half(rounded(scale * x))).trunc())));
    let fraction = f64::from(from_half(rounded(scale * x - whole)));
    let centred = fraction - fraction.round_ties_even();
    if centred.abs() == 0.5 { 0.0 } else { (centred * std::f64::consts::TAU).sin() }
}

/// Whether the sine is so far from the middle between two half floats that every good sine rounds to the same one.
fn sure_sine(value: u16) -> bool {
    let sine = sine(value);
    rounded(sine * (1.0 - 1e-5)) == rounded(sine * (1.0 + 1e-5))
}

/// One character: its network's program, its input step's table and its weights.
pub(crate) struct Character {
    example: Example,
    constants: Vec<u16>,
    passes: Vec<Vec<Lane>>,
    pub(crate) weights: Vec<u8>,
}

impl Character {
    /// Of size 0 or 1.
    pub(crate) fn new(size: usize, random: &mut Random) -> Self {
        let example = assemble(&MODELS[size]);
        let weights = weights_of(&example, random);
        let mut constant = || loop {
            let constant = to_half(0.25 + random.below(1000) as f32 / 400.0);
            if sure_sine(constant) {
                return constant;
            }
        };
        let constants = (0..CONSTANTS).map(|_| constant()).collect();
        Self { example, constants, passes: feature_passes(random), weights }
    }

    pub(crate) fn program(&self) -> &[u8] {
        &self.example.program
    }

    pub(crate) fn scratch_halves(&self) -> usize {
        self.example.scratch
    }

    /// The input step's own program, which names its table.
    pub(crate) fn features(&self) -> Vec<u8> {
        feature_program()
    }

    pub(crate) fn table(&self) -> Vec<u8> {
        bytes_of(&self.table_halves())
    }

    pub(super) fn table_halves(&self) -> Vec<u16> {
        table_of(INPUTS as u16, &self.constants, &self.passes)
    }

    pub(super) fn steps(&self) -> &[Step] {
        &self.example.steps
    }

    pub(super) fn levels(&self) -> &[u8] {
        &self.example.levels
    }

    /// Inputs for one run, of a buffer's whole words.
    pub(crate) fn inputs(random: &mut Random) -> Vec<u16> {
        (0..INPUTS + 1).map(|_| random.value(1.5)).collect()
    }

    /// The numbers after the input step.
    pub(super) fn small(&self, inputs: &[u16]) -> Vec<u16> {
        small_of(inputs, &self.constants, &self.passes)
    }

    /// The results, every step followed in turn.
    pub(crate) fn follow(&self, inputs: &[u16]) -> Vec<u16> {
        follow(&self.example.steps, self.example.scratch, &self.small(inputs), &halves(&self.weights))
    }
}
