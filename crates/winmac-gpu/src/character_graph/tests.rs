//! The plan against made-up characters: a model of the two kernels has to give what following every step gives, to the
//! last bit, and nothing half loaded may get a plan that leaves its buffers.

use std::collections::HashSet;

use super::example::*;
use super::plan::{self, CELLS, Features, LEVELS, MATRICES, NO_ADDEND, PARTS, PASSES, Plan, Step, TO_TRUNK, TRUNK_HALVES};

/// The kernels' `Shape`, read back from a plan's bytes.
struct Shape {
    outputs: usize,
    part_width: usize,
    /// First operation and count.
    passes: Vec<[usize; 2]>,
    /// First matrix, count and results.
    levels: Vec<[usize; 3]>,
    matrices: Vec<[u32; 8]>,
    parts: Vec<[usize; 8]>,
    operations: Vec<[u16; 4]>,
    scatter: Vec<usize>,
}

impl Shape {
    fn of(bytes: &[u8]) -> Self {
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let half = |at: usize| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap());
        let four = |at: usize| std::array::from_fn::<_, 4, _>(|i| word(at + i * 4) as usize);
        let [passes, levels, outputs, part_width] = four(0);
        let [operations_at, scatter_at, ..] = four(16);
        assert!(passes <= PASSES && levels <= LEVELS);
        let levels_at = 32 + PASSES * 16;
        let matrices_at = levels_at + LEVELS * 16;
        let parts_at = matrices_at + MATRICES * 32;
        assert!(parts_at + PARTS * 32 <= operations_at);
        Self {
            outputs,
            part_width,
            passes: (0..passes).map(|i| four(32 + i * 16)).map(|[first, count, ..]| [first, count]).collect(),
            levels: (0..levels).map(|i| four(levels_at + i * 16)).map(|[first, count, outputs, _]| [first, count, outputs]).collect(),
            matrices: (0..MATRICES).map(|m| std::array::from_fn(|i| word(matrices_at + m * 32 + i * 4))).collect(),
            parts: (0..PARTS).map(|p| std::array::from_fn(|i| word(parts_at + p * 32 + i * 4) as usize)).collect(),
            operations: (operations_at..scatter_at).step_by(8).map(|at| std::array::from_fn(|i| half(at + i * 2))).collect(),
            scatter: (0..outputs).map(|i| usize::from(half(scatter_at + i * 2))).collect(),
        }
    }

    /// The matrix thread `output` of a level works on, as the kernel looks for it, and which of its results.
    fn matrix(&self, [first, count, _]: [usize; 3], output: usize) -> (&[u32; 8], usize) {
        let which = (first..first + count).rfind(|&i| i == first || output >= self.matrices[i][7] as usize).unwrap();
        (&self.matrices[which], output - self.matrices[which][7] as usize)
    }

    fn part(&self, at: usize) -> (&[usize; 8], usize) {
        let part = &self.parts[(at / self.part_width).min(PARTS - 1)];
        (part, at - part[7])
    }
}

/// The group memory, which notices what threads that run at once must not do.
struct Cells {
    held: Vec<Option<u16>>,
    read: HashSet<usize>,
    written: HashSet<usize>,
}

impl Cells {
    fn new() -> Self {
        Self { held: vec![None; CELLS], read: HashSet::new(), written: HashSet::new() }
    }

    fn get(&mut self, at: usize) -> u16 {
        assert!(!self.written.contains(&at), "cell {at} is read beside its write");
        self.read.insert(at);
        self.held[at].expect("a cell nobody wrote")
    }

    fn set(&mut self, at: usize, value: u16) {
        assert!(self.written.insert(at), "cell {at} is written twice at once");
        self.held[at] = Some(value);
    }

    fn barrier(&mut self) {
        assert!(self.read.is_disjoint(&self.written), "a cell is read beside its write");
        self.read.clear();
        self.written.clear();
    }
}

fn positive_zero(value: u16) -> u16 {
    if value == 0x8000 { 0 } else { value }
}

/// Eight sums in the order that `reversebits` gives, or as they come: added in pairs, then the pairs, then the fours.
fn eight(value: impl Fn(usize) -> u16) -> u16 {
    let pair = |i: usize| add(value(i), value(i + 1));
    add(add(pair(0), pair(2)), add(pair(4), pair(6)))
}

/// One result of a narrow product: `quads(q)` is the sum of its `q`th four, and there are `count`.
fn narrow(near: bool, count: usize, quads: &dyn Fn(usize) -> u16) -> u16 {
    let quad = |q: usize| if q < count { quads(q) } else { 0 };
    if near {
        let block = |b: usize| if b * 8 < count { eight(|i| quad(b * 8 + i)) } else { 0 };
        return add(add(block(0), block(1)), add(block(2), block(3)));
    }
    eight(|i| {
        let c = [0, 4, 2, 6, 1, 5, 3, 7][i];
        let mut near = quad(c);
        for above in [32, 16] {
            if c + above < count {
                near = add(near, quad(c + above));
            }
        }
        if c + 8 >= count {
            return near;
        }
        let far = if c + 24 < count { add(quad(c + 8), quad(c + 24)) } else { quad(c + 8) };
        add(near, far)
    })
}

/// The two kernels, thread after thread.
fn kernels(plan: &Plan, weights: &[u8], inputs: &[u16]) -> Vec<u16> {
    let shape = Shape::of(&plan.bytes);
    let weights = halves(weights);
    let matrix = |at: usize, by_row: bool, inputs: usize, outputs: usize, output: usize, i: usize| {
        weights[at / 2 + if by_row { output * inputs + i } else { i * outputs + output }]
    };
    let mut trunk = vec![None; plan.trunk_halves as usize];
    let mut cells = Cells::new();
    for &[first, count] in &shape.passes {
        for &[kind, target, a, b] in &shape.operations[first..first + count] {
            let (from, other) = (usize::from(a), usize::from(b));
            let value = match kind {
                0 => inputs[from],
                1 => a,
                2 => {
                    let value = to_half(from_half(cells.get(from)).clamp(0.0, 1.0));
                    assert!(trunk[other].replace(value).is_none());
                    value
                }
                8 | 11 => evaluate(kind, cells.get(from), 0),
                _ => {
                    let first = cells.get(from);
                    evaluate(kind, first, cells.get(other))
                }
            };
            cells.set(usize::from(target), value);
        }
        cells.barrier();
    }
    for &level in &shape.levels {
        for at in 0..level[2] {
            let (&[base, inputs, outputs, near, source, target, addend, _], local) = shape.matrix(level, at);
            let (base, inputs, outputs) = (base as usize, inputs as usize, outputs as usize);
            let vector: Vec<u16> = (0..inputs).map(|i| cells.get(source as usize + i)).collect();
            let four = |q: usize| {
                let lane = |i: usize| q * 4 + i;
                let v = std::array::from_fn(|i| vector.get(lane(i)).copied().unwrap_or(0));
                // Rows are loaded four at a time, whatever the inputs.
                let m = |i: usize| near != 0 || lane(i) < inputs;
                quad(v, std::array::from_fn(|i| if m(i) { matrix(base, near != 0, inputs, outputs, local, lane(i)) } else { 0 }))
            };
            let mut value = positive_zero(narrow(near != 0, inputs.div_ceil(4), &four));
            if addend != NO_ADDEND {
                value = add(value, cells.get(addend as usize + local));
            }
            if target >= TO_TRUNK {
                assert!(trunk[(target - TO_TRUNK) as usize + local].replace(value).is_none());
            } else {
                cells.set(target as usize + local, value);
            }
        }
        cells.barrier();
    }
    let mut result = vec![None; shape.outputs];
    for at in 0..shape.outputs {
        let (&[skip_weights, skip_inputs, skip_source, width, expand_weights, expand_inputs, expand_source, _], local) = shape.part(at);
        // A load of four, of which only the numbers inside count.
        let four = |source: usize, inputs: usize, q: usize| -> [u16; 4] {
            assert!(source + q * 4 + 4 <= TRUNK_HALVES);
            std::array::from_fn(|i| if q * 4 + i < inputs { trunk[source + q * 4 + i].expect("a trunk number nobody wrote") } else { 0 })
        };
        let skip = |q: usize| {
            let m = |i: usize| if q * 4 + i < skip_inputs { matrix(skip_weights, false, skip_inputs, width, local, q * 4 + i) } else { 0 };
            if q * 4 < skip_inputs { quad(four(skip_source, skip_inputs, q), std::array::from_fn(m)) } else { 0 }
        };
        let expand = |q: usize| {
            if q * 4 >= expand_inputs {
                return 0;
            }
            let from = std::array::from_fn(|i| matrix(expand_weights, true, expand_inputs, 0, local, q * 4 + i));
            quad(four(expand_source, expand_inputs, q), from)
        };
        let t: [u16; 8] = std::array::from_fn(|c| add(skip(c), skip(c + 8)));
        let direct = add(add(add(t[0], t[4]), add(t[2], t[6])), add(add(t[1], t[5]), add(t[3], t[7])));
        let block: [u16; 4] = std::array::from_fn(|b| if b * 32 < expand_inputs { eight(|i| expand(b * 8 + i)) } else { 0 });
        let wide = add(add(block[0], block[1]), add(block[2], block[3]));
        let value = add(positive_zero(wide), positive_zero(direct));
        assert!(result[shape.scatter[at]].replace(value).is_none());
    }
    result.into_iter().map(Option::unwrap).collect()
}

/// The plan of tables as the title has them, as the runtime makes it.
fn planned(program: &[u8], scratch: usize, table: &[u16], header: usize, weights: &[u8]) -> Option<Plan> {
    let network = plan::recognise(program, scratch, weights.len() as u64)?;
    let features = Features::read(table, header, network.small as usize)?;
    plan::plan(&network, &features, &weights[network.input_ids as usize..], &weights[network.output_ids as usize..])
}

fn plan_of(character: &Character) -> Plan {
    let header = plan::feature_table(&character.features()).unwrap();
    planned(character.program(), character.scratch_halves(), &halves(&character.table()), header, &character.weights).unwrap()
}

/// Every address the kernels can make with this plan is inside its buffer, and no two threads get in each other's way.
fn stays_inside(plan: &Plan, inputs: usize, weights: usize) {
    let shape = Shape::of(&plan.bytes);
    assert!(plan.cells <= CELLS && plan.trunk_halves as usize <= TRUNK_HALVES && shape.outputs == plan.outputs as usize);
    let trunk = plan.trunk_halves as usize;
    let mut cells = Cells::new();
    let get = |cells: &mut Cells, at: usize| {
        assert!(at < plan.cells);
        cells.get(at);
    };
    for &[first, count] in &shape.passes {
        for &[kind, target, a, b] in &shape.operations[first..first + count] {
            let (from, other) = (usize::from(a), usize::from(b));
            match kind {
                0 => assert!(from < inputs),
                1 => {}
                2 => {
                    assert!(other < trunk);
                    get(&mut cells, from);
                }
                // The kernel reads both cells, also for a sum of one.
                3..=6 | 8..=11 => {
                    get(&mut cells, from);
                    get(&mut cells, other);
                }
                _ => panic!("kind {kind}"),
            }
            cells.set(usize::from(target), 0);
        }
        cells.barrier();
    }
    for &[first, count, outputs] in &shape.levels {
        let mut sum = 0;
        for &[base, inputs, results, near, source, target, addend, start] in &shape.matrices[first..first + count] {
            assert_eq!(start as usize, sum);
            sum += results as usize;
            assert!(u64::from(base) + u64::from(inputs) * u64::from(results) * 2 <= weights as u64);
            assert!(near == 0 || inputs % 4 == 0);
            assert!(inputs as usize <= if near == 0 { 160 } else { 128 });
            (source..source + inputs).for_each(|at| get(&mut cells, at as usize));
            if addend != NO_ADDEND {
                (addend..addend + results).for_each(|at| get(&mut cells, at as usize));
            }
            if target >= TO_TRUNK {
                assert!((target - TO_TRUNK + results) as usize <= trunk);
            } else {
                (target..target + results).for_each(|at| cells.set(at as usize, 0));
            }
        }
        assert_eq!(sum, outputs);
        cells.barrier();
    }
    let mut end = 0;
    for (at, &[skip, skip_inputs, skip_source, width, expand, expand_inputs, expand_source, first]) in shape.parts.iter().enumerate() {
        assert_eq!(first, end);
        assert!(at + 1 == PARTS && width >= shape.part_width || width == shape.part_width);
        end += width;
        assert!(skip_inputs <= 64 && expand_inputs <= 128 && expand_inputs % 4 == 0);
        assert!(skip + skip_inputs * width * 2 <= weights && expand + expand_inputs * width * 2 <= weights);
        assert!(skip_source + skip_inputs.next_multiple_of(4) <= trunk && expand_source + expand_inputs <= trunk);
    }
    assert_eq!(end, shape.outputs);
    assert!(shape.scatter.iter().all(|&to| to < shape.outputs));
    assert_eq!(shape.scatter.iter().collect::<HashSet<_>>().len(), shape.outputs);
}

#[test]
fn halves_round_to_nearest_even_and_back() {
    for half in 0..=u16::MAX {
        let value = from_half(half);
        if !value.is_nan() {
            assert_eq!(to_half(value), half);
        }
    }
    assert_eq!(to_half(1.0 + 1.0 / 2048.0), 0x3c00);
    assert_eq!(to_half(1.0 + 3.0 / 2048.0), 0x3c02);
    assert_eq!(to_half(2f32.powi(-25)), 0);
    assert_eq!(to_half(65_519.0), 0x7bff);
}

#[test]
fn a_fused_product_rounds_once() {
    let [a, b, smallest] = [0x3c01, 0x3e00, 0x0001];
    assert_eq!(to_half(from_half(a) * from_half(b)), 0x3e02);
    assert_eq!(fused(a, b, smallest | 0x8000), 0x3e01);
}

#[test]
fn the_kernels_give_what_every_step_followed_in_turn_gives() {
    for size in 0..MODELS.len() {
        for seed in 0..3 {
            let mut random = Random(size as u64 * 16 + seed);
            let character = Character::new(size, &mut random);
            let plan = plan_of(&character);
            stays_inside(&plan, INPUTS, character.weights.len());
            let inputs = Character::inputs(&mut random);
            let want = character.follow(&inputs);
            assert!(want.iter().collect::<HashSet<_>>().len() > 1000);
            let got = kernels(&plan, &character.weights, &inputs[..INPUTS]);
            assert_eq!(got.len(), want.len());
            let wrong: Vec<_> = (0..want.len()).filter(|&i| got[i] != want[i]).collect();
            assert!(wrong.is_empty(), "size {size} seed {seed}: {} differ, {:?}", wrong.len(), &wrong[..wrong.len().min(8)]);
        }
    }
}

#[test]
fn both_sizes_are_recognised() {
    for size in 0..MODELS.len() {
        let character = Character::new(size, &mut Random(size as u64));
        let network = plan::recognise(character.program(), character.scratch_halves(), character.weights.len() as u64).unwrap();
        assert_eq!((network.small, network.gathered, network.outputs), (SMALL, 437, OUTPUTS));
        assert_eq!((network.input_ids, network.output_ids), (0, OUTPUT_IDS));
        let shapes: Vec<_> = network.products.iter().map(|p| (p.weights, p.inputs, p.outputs)).collect();
        let want: Vec<_> = character
            .steps()
            .iter()
            .filter_map(|step| match *step {
                Step::Product { weights, inputs, outputs, .. } => Some((weights, inputs, outputs)),
                _ => None,
            })
            .collect();
        assert_eq!(shapes, want);
        // What the title runs for one character, besides the input step.
        assert_eq!((character.steps().len(), want.len()), (133, 50));
        assert_eq!(character.levels().iter().collect::<HashSet<_>>().len(), 23);
        assert_eq!(plan::feature_table(&character.features()), Some(HEADER));
    }
}

#[test]
fn every_changed_bit_of_a_kind_or_level_is_refused() {
    for size in 0..MODELS.len() {
        let character = Character::new(size, &mut Random(1));
        let mut at = 0;
        for step in character.steps() {
            for bit in 0..32 {
                let mut program = character.program().to_vec();
                program[at + bit / 8] ^= 1 << (bit % 8);
                let weights = character.weights.len() as u64;
                assert!(plan::recognise(&program, character.scratch_halves(), weights).is_none(), "{step:?} bit {bit}");
            }
            at += step.words(0).len() * 4;
        }
        assert_eq!(at + 4, character.program().len());
    }
}

/// The step reading the numbers next to its own.
fn moved(step: Step) -> Option<Step> {
    Some(match step {
        Step::Gather { target, source, ids, count, last } => Step::Gather { target, source: source + 8, ids, count, last },
        Step::Slice { target, source, width, start, count } => Step::Slice { target, source: source + 8, width, start, count },
        Step::Product { target, source, weights, inputs, outputs, near } => {
            Step::Product { target, source: source + 8, weights, inputs, outputs, near }
        }
        Step::Join { target, first, second, counts } => Step::Join { target, first: first + 8, second, counts },
        Step::Move { target, source, start, count, add } => Step::Move { target, source: source + 8, start, count, add },
        Step::Clamp { .. } | Step::Clear { .. } => return None,
    })
}

#[test]
fn a_step_that_reads_its_neighbour_is_refused_unless_nobody_takes_its_result() {
    for (size, sizes) in MODELS.iter().enumerate() {
        let character = Character::new(size, &mut Random(2));
        let mut at = 0;
        for step in character.steps() {
            let bytes = step.words(0).len() * 4;
            if let Some(moved) = moved(*step) {
                let mut program = character.program().to_vec();
                let level = program[at + 1];
                program[at..at + bytes].copy_from_slice(&moved.words(level).into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>());
                let refused = plan::recognise(&program, character.scratch_halves(), character.weights.len() as u64).is_none();
                assert!(refused || matches!(step, Step::Join { counts, .. } if *counts == sizes.deep), "level {level} {step:?}");
            }
            at += bytes;
        }
    }
}

#[test]
fn short_programs_and_short_buffers_are_refused() {
    let character = Character::new(0, &mut Random(3));
    let (program, scratch, weights) = (character.program(), character.scratch_halves(), character.weights.len() as u64);
    for length in 0..program.len() - 3 {
        assert!(plan::recognise(&program[..length], scratch, weights).is_none());
    }
    assert!(plan::recognise(program, scratch - 8, weights).is_none());
    assert!(plan::recognise(program, scratch, weights - 16).is_none());
    // A length nobody has read right: refused before it is asked for.
    assert!(plan::recognise(program, usize::MAX / 8, weights).is_none());
}

/// A count of four thousand million numbers is not made room for.
#[test]
fn garbled_counts_are_refused_without_the_memory() {
    let character = Character::new(0, &mut Random(4));
    let mut at = 0;
    for step in character.steps() {
        let words = step.words(0).len();
        for word in 1..words {
            for value in [u32::MAX, (1 << 31) - 1] {
                let mut program = character.program().to_vec();
                program[at + word * 4..][..4].copy_from_slice(&value.to_le_bytes());
                assert!(plan::recognise(&program, character.scratch_halves(), character.weights.len() as u64).is_none());
            }
        }
        at += words * 4;
    }
}

#[test]
fn an_order_that_repeats_an_index_is_refused() {
    let mut character = Character::new(0, &mut Random(5));
    let table = character.table_halves();
    let made = |weights: &[u8]| planned(character.program(), character.scratch_halves(), &table, HEADER, weights).is_some();
    assert!(made(&character.weights));
    for at in [0, OUTPUT_IDS as usize] {
        let mut repeated = character.weights.clone();
        repeated.copy_within(at..at + 4, at + 4);
        assert!(!made(&repeated));
        let mut outside = character.weights.clone();
        outside[at + 3] = 1;
        assert!(!made(&outside));
    }
    // Not loaded yet.
    character.weights.fill(0);
    assert!(planned(character.program(), character.scratch_halves(), &table, HEADER, &character.weights).is_none());
}

fn lane(kind: u16, target: usize, sources: &[usize]) -> Lane {
    Lane { kind, target: target as u16, sources: sources.iter().map(|&at| at as u16).collect() }
}

/// The input step of one or more passes, each lane a list of its own as far as the lists go (32).
fn read(passes: &[Vec<Lane>], small: usize) -> bool {
    Features::read(&table_of(4, &[0x3c00], passes), HEADER, small).is_some()
}

#[test]
fn a_table_whose_waves_race_is_refused() {
    let place = 100;
    let sum = |target, source| lane(3, target, &[source, 0]);
    let one = vec![sum(place, 1)];
    assert!(read(std::slice::from_ref(&one), 1));
    assert!(read(&[one.clone(), vec![lane(2, 0, &[0, place])]], 1));
    // Two write one place at once.
    assert!(!read(&[vec![sum(place, 1), sum(place, 2)]], 1));
    // One reads what another writes at that moment, whether it was there before or not.
    assert!(!read(&[vec![sum(place, 1), sum(place + 1, place)]], 1));
    assert!(!read(&[one.clone(), vec![sum(place, 2), sum(place + 1, place)]], 1));
    assert!(!read(&[one.clone(), vec![sum(place, 2), lane(2, 0, &[0, place])]], 1));
    // A wave may read a place before it writes it, and not after: then it would need its new number.
    assert!(read(&[one.clone(), vec![sum(place, place)]], 1));
    let list = |first: Lane, second: Lane| {
        let mut lanes = vec![first];
        // The second instruction of the first wave: the next lane 32 further on.
        lanes.extend((1..32).map(|i| sum(200 + i, 1)));
        lanes.push(second);
        lanes
    };
    assert!(read(&[one.clone(), list(sum(place + 1, place), sum(place, 2))], 1));
    assert!(!read(&[one.clone(), list(sum(place, 2), sum(place + 1, place))], 1));
    // One number picked from two places at once, and from one place twice.
    assert!(!read(&[vec![lane(2, 0, &[0, 1]), lane(2, 0, &[0, 2])]], 1));
    assert!(read(&[vec![lane(2, 0, &[0, 1]), lane(2, 0, &[0, 1])]], 1));
    // A number past the ones the network has, a place nobody wrote, an unknown kind.
    assert!(!read(&[vec![lane(2, 1, &[1, 1])]], 1));
    assert!(!read(&[vec![sum(place, 99)]], 1));
    assert!(!read(&[vec![lane(7, place, &[1, 2])]], 1));
}

#[test]
fn an_input_step_too_large_for_the_group_memory_is_refused() {
    let mut random = Random(6);
    let character = Character::new(0, &mut random);
    let network = plan::recognise(character.program(), character.scratch_halves(), character.weights.len() as u64).unwrap();
    let made = |values: usize| {
        // So many sums that are all still needed when the last of them is made.
        let first = 200;
        let mut sums: Vec<Lane> = (0..values).map(|i| lane(3, first + i, &[i % 150, (i + 1) % 150])).collect();
        let mut passes = vec![std::mem::take(&mut sums)];
        let total = first + values;
        let mut have = values;
        let mut from = first;
        let mut to = total;
        while have > 1 {
            passes.push((0..have / 2).map(|i| lane(3, to + i, &[from + i, from + have - 1 - i])).collect());
            (from, have, to) = (to, have / 2, to + have / 2);
        }
        passes.push((0..SMALL as usize).map(|i| lane(2, 0, &[i, from])).collect());
        let table = table_of(INPUTS as u16, &[], &passes);
        let features = Features::read(&table, HEADER, SMALL as usize).unwrap();
        plan::plan(&network, &features, &character.weights, &character.weights[OUTPUT_IDS as usize..])
    };
    let plan = made(1024).unwrap();
    stays_inside(&plan, INPUTS, character.weights.len());
    assert!(made(2048).is_none());
}

/// Random changes, as of memory that is half loaded or was given to something else: never a panic, and a plan only if it
/// stays inside its buffers.
#[test]
fn garbled_memory_never_gets_a_plan_that_leaves_its_buffers() {
    let mut random = Random(7);
    let characters = [0, 1].map(|size| Character::new(size, &mut random));
    let mut made = [0; 4];
    // Where the products name their matrices in the program: the one thing in it that may change.
    let matrices = characters[0].steps().iter().scan(0, |at, step| {
        *at += step.words(0).len() * 4;
        Some(matches!(step, Step::Product { .. }).then_some(*at - step.words(0).len() * 4 + 12))
    });
    let matrices: Vec<usize> = matrices.flatten().collect();
    for round in 0..900 {
        let character = &characters[round % 2];
        let mut program = character.program().to_vec();
        let mut table = character.table_halves();
        let what = random.below(4);
        let mut weights = std::borrow::Cow::Borrowed(&character.weights[..]);
        let mut header = HEADER;
        for _ in 0..1 + random.below(3) {
            match what {
                0 => {
                    // One word, near its value or anything.
                    let at = if random.below(3) == 0 { matrices[random.below(50)] } else { random.below(program.len() / 4) * 4 };
                    let old = u32::from_le_bytes(program[at..at + 4].try_into().unwrap());
                    let new = match random.below(4) {
                        0 => random.next() as u32,
                        1 => old ^ 1 << random.below(32),
                        2 => old.wrapping_add(128),
                        _ => old.wrapping_sub(4),
                    };
                    program[at..at + 4].copy_from_slice(&new.to_le_bytes());
                }
                1 => {
                    let at = random.below(table.len());
                    table[at] = if random.below(2) == 0 { random.next() as u16 } else { table[at] ^ 1 << random.below(16) };
                }
                2 => {
                    // The header and the lists' starts, or a table cut short, or another header.
                    match random.below(3) {
                        0 if table.len() > HEADER + 40 => table[HEADER + random.below(40)] = random.next() as u16,
                        0 => {}
                        1 => table.truncate(random.below(table.len()).max(1)),
                        _ => header = random.below(table.len() + 8),
                    }
                }
                _ => {
                    let at = [0, OUTPUT_IDS as usize][random.below(2)] + random.below(1748);
                    weights.to_mut()[at] ^= 1 << random.below(8);
                }
            }
        }
        if let Some(plan) = planned(&program, character.scratch_halves(), &table, header, &weights) {
            let inputs = usize::from(table[header]);
            stays_inside(&plan, inputs, weights.len());
            made[what] += 1;
        }
    }
    assert!(made[0] > 0 && made[1] > 0);
    println!("plans made in spite of changes in the program, table, header, orders: {made:?}");
    for _ in 0..200 {
        let words = random.below(4000);
        let bytes: Vec<u8> = (0..words).map(|_| random.next() as u8).collect();
        assert!(plan::recognise(&bytes, random.below(1 << 20), random.next()).is_none());
        let small = |random: &mut Random| random.below(40) as u16;
        let mut table: Vec<u16> =
            (0..words).map(|_| if random.below(3) == 0 { random.next() as u16 } else { small(&mut random) }).collect();
        if words > 8 {
            table[2] = 64;
        }
        let _ = Features::read(&table, random.below(16), 40);
        let _ = plan::feature_table(&bytes);
    }
}

/// For tools/macos/tests/character-graph.sh: characters and their results as files, in `CHARACTER_GRAPH_FIXTURES`.
#[test]
#[ignore = "writes files into the folder CHARACTER_GRAPH_FIXTURES names"]
fn write_fixtures() {
    let folder = std::path::PathBuf::from(std::env::var_os("CHARACTER_GRAPH_FIXTURES").expect("CHARACTER_GRAPH_FIXTURES names a folder"));
    for n in 0..6u64 {
        let size = n as usize % 2;
        let mut random = Random(100 + n);
        let character = Character::new(size, &mut random);
        let inputs = Character::inputs(&mut random);
        let want = character.follow(&inputs);
        let into = folder.join(n.to_string());
        std::fs::create_dir_all(&into).unwrap();
        let write = |name: &str, bytes: &[u8]| std::fs::write(into.join(name), bytes).unwrap();
        write("plan.bin", &plan_of(&character).bytes);
        write("weights.bin", &character.weights);
        write("input.bin", &bytes_of(&inputs));
        write("small.bin", &bytes_of(&character.small(&inputs)));
        write("want.bin", &bytes_of(&want));
        let steps: Vec<u8> = character
            .steps()
            .iter()
            .zip(character.levels())
            .flat_map(|(step, &level)| record(*step, u32::from(level)))
            .flat_map(u32::to_le_bytes)
            .collect();
        write("steps.bin", &steps);
        let meta = format!("{} {} {} {}\n", INPUTS, want.len(), character.scratch_halves(), character.steps().len());
        write("meta.txt", meta.as_bytes());
    }
}

/// A step as ten words for a program that isn't Rust.
fn record(step: Step, level: u32) -> [u32; 10] {
    match step {
        Step::Clamp { target, count } => [0, level, target, 0, count, 0, 0, 0, 0, 0],
        Step::Clear { count } => [1, level, 0, 0, count, 0, 0, 0, 0, 0],
        Step::Gather { target, source, ids, count, last } => [2, level, target, source, ids, count, last.into(), 0, 0, 0],
        Step::Slice { target, source, start, count, .. } => [3, level, target, source, start, count, 0, 0, 0, 0],
        Step::Product { target, source, weights, inputs, outputs, near } => {
            [4, level, target, source, weights, inputs, outputs, near.into(), 0, 0]
        }
        Step::Join { target, first, second, counts: [a, b] } => [5, level, target, first, second, a, b, 0, 0, 0],
        Step::Move { target, source, start, count, add } => [6, level, target, source, start, count, add.into(), 0, 0, 0],
    }
}
