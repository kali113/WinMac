//! mac: `WINMAC_SIZE_CENSUS=1` (off by default), log only, on the native Metal backend. Plain std, so its
//! tests run everywhere.
//!
//! What a change of the render size changes at the boundary between the title and this layer. A change is one
//! long frame because the title lays out all its render targets again (docs/metal-frame-budget.md). It would
//! be none if the layer changed the size below the title: a smaller Metal texture in each target's place, and
//! in every draw and dispatch the values the title would have given at that size. For that each value that
//! follows the size has to be known, and how. Nothing says so but the title's own frames, so this reads them
//! while `WINMAC_FRAME_BUDGET=steps WINMAC_FRAME_BUDGET_TOGGLE=<n>` takes the title round five sizes:
//!
//! - for every program, its viewport, scissor, target size, group count, root constants and constant buffers;
//! - for every render target of a layout, its description.
//!
//! A value that is the same in every sample of a size and not the same between sizes follows the size. The
//! rule ([`Rule`]) is looked for with the first size's value and has to give all the others: a guess that
//! holds for five sizes. What no rule gives is the answer that matters: with none left, the values at another
//! size can be worked out, and [`Rule::at`] is how.
//!
//! A value that changes from frame to frame cannot be compared between sizes. One kind can be told all the
//! same with the camera still: what moves with the upscale's jitter ([`jittered`]), the projection first of
//! all. Where it moves with the jitter as a share of the picture, another size needs the same value; where it
//! moves with the jitter in pixels, another one. Other moving values are counted, and what the title's
//! processor decides by the size without telling the GPU is not seen.

#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::sync::{Mutex, OnceLock};

const NAME: &str = "WINMAC_SIZE_CENSUS";

/// Words read of a root constant buffer: how long it is is not known.
pub(crate) const ROOT_WORDS: usize = 256;
/// Words read of a constant buffer of a table, at most.
pub(crate) const TABLE_WORDS: usize = 1024;
/// Uses of one program in one list that are looked at, from the first.
const USES: u16 = 8;
/// Samples of a block at one size, from different frames.
const SAMPLES: usize = 3;
/// Blocks and words kept at most.
const MOST_BLOCKS: usize = 40_000;
const MOST_WORDS: usize = 24 << 20;
/// Frames whose jitter is kept.
const JITTERS: usize = 20_000;
/// Lines a report has at most.
const LINES: usize = 3000;

pub(crate) type Size = [u32; 2];

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on(NAME);
        if on {
            tracing::info!(
                "{NAME}=1: what each program is given is compared between render sizes; needs \
                 WINMAC_FRAME_BUDGET=steps and WINMAC_FRAME_BUDGET_TOGGLE; log only"
            );
        }
        on
    })
}

/// A whole number that follows one side of the size: `n / 2^shift`, rounded up or down, plus `add`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Count {
    side: usize,
    shift: u8,
    up: bool,
    add: i8,
}

impl Count {
    fn of(self, size: Size) -> i64 {
        let (n, unit) = (i64::from(size[self.side]), 1i64 << self.shift);
        (if self.up { n + unit - 1 } else { n }) / unit + i64::from(self.add)
    }

    /// Every count that is `value` at `size`, the plainest first.
    fn all(value: i64, size: Size) -> impl Iterator<Item = Self> {
        (0..=8u8)
            .flat_map(|shift| [0i8, -1, 1].map(|add| (shift, add)))
            .flat_map(|(shift, add)| [true, false].map(|up| (shift, add, up)))
            .filter(|&(shift, _, up)| shift != 0 || up)
            .flat_map(|(shift, add, up)| [0, 1].map(|side| Self { side, shift, up, add }))
            .filter(move |c| value > 0 && c.of(size) == value)
    }

    fn text(self) -> String {
        let mut t = String::from(["W", "H"][self.side]);
        if self.shift != 0 {
            let _ = write!(t, "/{}{}", 1u32 << self.shift, if self.up { " up" } else { "" });
        }
        if self.add != 0 {
            let _ = write!(t, "{:+}", self.add);
        }
        t
    }
}

/// One 16-bit half of a word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Half {
    Fixed(u16),
    Count(Count),
}

impl Half {
    fn at(self, size: Size) -> Option<u32> {
        match self {
            Self::Fixed(v) => Some(u32::from(v)),
            Self::Count(c) => u16::try_from(c.of(size)).ok().map(u32::from),
        }
    }

    fn all(value: u16, size: Size) -> impl Iterator<Item = Self> {
        [Self::Fixed(value)].into_iter().chain(Count::all(i64::from(value), size).map(Self::Count))
    }

    fn text(self) -> String {
        match self {
            Self::Fixed(v) => v.to_string(),
            Self::Count(c) => c.text(),
        }
    }
}

/// How a 32-bit word follows the render size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Rule {
    /// A whole number.
    Count(Count),
    /// Two in one word, low half first.
    Pair(Half, Half),
    /// The product of two counts: tiles, or pixels.
    Area(Count, Count),
    /// A float in proportion to `W^w * H^h`.
    Scale { w: i8, h: i8 },
    /// A float that is `value + factor * n` of one side.
    Offset { side: usize, factor: f32 },
    /// A float that is `c - k / n` of one side (the last texel's middle: `1 - 0.5 / W`).
    Edge { side: usize, whole: f32 },
    /// The levels of a full mip chain, or its last level, plus `add`.
    Levels { add: i8 },
}

const SCALES: [(i8, i8); 10] = [(1, 0), (0, 1), (-1, 0), (0, -1), (1, -1), (-1, 1), (1, 1), (-1, -1), (2, 0), (0, 2)];

/// Whether two floats are the same number but for the rounding of a few operations.
fn near(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-6 * a.abs().max(b.abs())
}

/// A float a program is plausibly given: not a small whole number's bits, not a pointer's.
fn float(word: u32) -> Option<f32> {
    let v = f32::from_bits(word);
    (v.is_finite() && (1e-9..1e9).contains(&v.abs())).then_some(v)
}

impl Rule {
    /// What the word that is `word` at `from` is at `to`; `None`: this rule does not say `word` at `from`.
    pub(crate) fn at(self, word: u32, from: Size, to: Size) -> Option<u32> {
        let ratio = |side: usize| f64::from(to[side]) / f64::from(from[side]);
        match self {
            Self::Count(c) => (c.of(from) == i64::from(word)).then(|| u32::try_from(c.of(to)).ok()).flatten(),
            Self::Pair(low, high) => {
                (low.at(from)? | high.at(from)? << 16 == word).then_some(())?;
                Some(low.at(to)? | high.at(to)? << 16)
            }
            Self::Area(a, b) => {
                (a.of(from) * b.of(from) == i64::from(word)).then(|| u32::try_from(a.of(to) * b.of(to)).ok()).flatten()
            }
            Self::Scale { w, h } => {
                let by = ratio(0).powi(i32::from(w)) * ratio(1).powi(i32::from(h));
                float(word).map(|v| ((f64::from(v) * by) as f32).to_bits())
            }
            Self::Offset { side, factor } => {
                let by = f64::from(factor) * (f64::from(to[side]) - f64::from(from[side]));
                float(word).map(|v| ((f64::from(v) + by) as f32).to_bits())
            }
            Self::Edge { side, whole } => float(word).map(|v| {
                let short = (f64::from(whole) - f64::from(v)) / ratio(side);
                ((f64::from(whole) - short) as f32).to_bits()
            }),
            Self::Levels { add } => {
                let levels = |s: Size| s[0].max(s[1]).ilog2() as i64 + i64::from(add);
                (levels(from) == i64::from(word)).then(|| u32::try_from(levels(to)).ok()).flatten()
            }
        }
    }

    /// The rules that could be behind `word` at `size`, the plainest first.
    fn guesses(word: u32, size: Size) -> Vec<Self> {
        let mut all: Vec<Self> = Count::all(i64::from(word), size).map(Self::Count).collect();
        if let Some(v) = float(word) {
            all.extend(SCALES.map(|(w, h)| Self::Scale { w, h }));
            for side in [0, 1] {
                // The edge of the picture in texture coordinates: within a few texels of 0 or 1.
                let texels = (1.0 - f64::from(v)) * f64::from(size[side]);
                if v < 1.0 && (0.2..=8.1).contains(&texels) {
                    all.push(Self::Edge { side, whole: 1.0 });
                }
                all.extend([1.0, -1.0, 0.5, -0.5, 0.25, 0.125].map(|factor| Self::Offset { side, factor }));
            }
        }
        if word >> 16 != 0 {
            let (low, high) = (word as u16, (word >> 16) as u16);
            for l in Half::all(low, size) {
                all.extend(Half::all(high, size).map(|h| Self::Pair(l, h)));
            }
        }
        for shift in 0..=7u8 {
            for up in [true, false] {
                let [a, b] = [0, 1].map(|side| Count { side, shift, up, add: 0 });
                if a.of(size) * b.of(size) == i64::from(word) {
                    all.push(Self::Area(a, b));
                }
            }
        }
        all.extend([0i8, 1, -1].map(|add| Self::Levels { add }));
        all.retain(|r| r.at(word, size, size).is_some());
        all
    }

    /// The plainest rule that gives every one of `seen` from the first.
    pub(crate) fn find(seen: &[(Size, u32)]) -> Option<Self> {
        let (&(size, word), rest) = seen.split_first()?;
        Self::guesses(word, size).into_iter().find(|r| {
            rest.iter().all(|&(to, is)| {
                r.at(word, size, to).is_some_and(|says| {
                    let floats = matches!(r, Self::Scale { .. } | Self::Offset { .. } | Self::Edge { .. });
                    says == is || floats && near(f32::from_bits(says), f32::from_bits(is))
                })
            })
        })
    }

    pub(crate) fn text(self) -> String {
        match self {
            Self::Count(c) => c.text(),
            Self::Pair(l, h) => format!("{} | {} << 16", l.text(), h.text()),
            Self::Area(a, b) => format!("({}) * ({})", a.text(), b.text()),
            Self::Scale { w, h } => match (w, h) {
                (1, 0) => "float ~ W".into(),
                (0, 1) => "float ~ H".into(),
                (-1, 0) => "float ~ 1/W".into(),
                (0, -1) => "float ~ 1/H".into(),
                _ => format!("float ~ W^{w} H^{h}"),
            },
            Self::Offset { side, factor } => format!("float, moves {factor} a step of {}", ["W", "H"][side]),
            Self::Edge { side, .. } => format!("float 1 - k/{}", ["W", "H"][side]),
            Self::Levels { add } => format!("mip levels {add:+}"),
        }
    }
}

/// How a value moves with the jitter of the upscale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Jittered {
    /// With the jitter over the size: the same value is right at any size, if the upscaler is told the jitter in
    /// the new size's pixels.
    Share,
    /// With the jitter in pixels.
    Pixels,
}

/// Whether the values `seen` (frame, render size, value) are `a + b * x + c * y` of the jitter of their frames,
/// taken as a share of the picture or in pixels. The title may write a buffer a frame ahead of the upscale it
/// is for, or keep the last frame's beside this one's: four offsets are tried, one for all of them.
fn jittered(seen: &[(u64, Size, f32)], jitter: &BTreeMap<u64, [f32; 2]>) -> Option<Jittered> {
    // Three numbers are fitted: enough left over that a match is no accident.
    if seen.len() < 7 {
        return None;
    }
    let n = seen.len() as f64;
    let mean = seen.iter().map(|s| f64::from(s.2)).sum::<f64>() / n;
    let most = seen.iter().map(|s| f64::from(s.2.abs())).fold(0.0, f64::max);
    let range = seen.iter().map(|s| (f64::from(s.2) - mean).abs()).fold(0.0, f64::max);
    let within = (2e-6 * most).max(1e-4 * range);
    if range < 20.0 * within {
        return None;
    }
    let fits = |by: &[[f64; 2]]| {
        let middle = [0, 1].map(|k| by.iter().map(|b| b[k]).sum::<f64>() / n);
        let rows = || by.iter().zip(seen).map(|(b, s)| (b[0] - middle[0], b[1] - middle[1], f64::from(s.2) - mean));
        let (mut xx, mut xy, mut yy, mut xv, mut yv) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for (x, y, v) in rows() {
            (xx, xy, yy, xv, yv) = (xx + x * x, xy + x * y, yy + y * y, xv + x * v, yv + y * v);
        }
        let det = xx * yy - xy * xy;
        if det <= 1e-9 * xx * yy {
            return false;
        }
        let (b, c) = ((xv * yy - yv * xy) / det, (yv * xx - xv * xy) / det);
        rows().all(|(x, y, v)| (v - b * x - c * y).abs() <= within)
    };
    for back in [0i64, -1, 1, 2] {
        let of: Option<Vec<[f32; 2]>> =
            seen.iter().map(|s| jitter.get(&s.0.checked_add_signed(-back)?).copied()).collect();
        let Some(of) = of else { continue };
        let pixels: Vec<[f64; 2]> = of.iter().map(|j| j.map(f64::from)).collect();
        let share: Vec<[f64; 2]> =
            pixels.iter().zip(seen).map(|(j, s)| [j[0] / f64::from(s.1[0]), j[1] / f64::from(s.1[1])]).collect();
        if fits(&share) {
            return Some(Jittered::Share);
        }
        if fits(&pixels) {
            return Some(Jittered::Pixels);
        }
    }
    None
}

/// What a block of words is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum What {
    /// Width and height as floats.
    Viewport,
    /// Left, top, right, bottom.
    Scissor,
    /// The size of what it draws into.
    Target,
    /// The thread groups of a dispatch.
    Groups,
    /// The constants of a root parameter.
    Constants(u8),
    /// The constant buffer at a root parameter's address.
    Root(u8),
    /// The constant buffer of a table: the root parameter and the byte offset in it.
    Table(u8, u32),
    /// A render target's description: width, height, depth or layers, levels, format, flags.
    Made,
}

impl What {
    fn text(self) -> String {
        match self {
            Self::Viewport => "viewport".into(),
            Self::Scissor => "scissor".into(),
            Self::Target => "target".into(),
            Self::Groups => "groups".into(),
            Self::Constants(slot) => format!("constants of root {slot}"),
            Self::Root(slot) => format!("buffer at root {slot}"),
            Self::Table(slot, at) => format!("buffer of table {slot}+{at:#x}"),
            Self::Made => "description".into(),
        }
    }
}

/// Whose block it is.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Who {
    /// A program by its hash, and which of its uses in a list.
    Program(String, u16),
    /// The nth render target of a layout.
    Target(u32),
}

type Key = (Who, What);

/// A block's samples.
#[derive(Default)]
struct Block {
    /// The frame and the list of the last sample: a program two lists of one frame use gives samples of either.
    last: (u64, usize),
    shared: bool,
    /// The samples of each size with their frames, and which words changed between them.
    sizes: BTreeMap<usize, Vec<(u64, Box<[u32]>)>>,
    moves: Vec<bool>,
}

impl Block {
    fn sample(&mut self, frame: u64, list: usize, size: usize, words: &[u32]) -> usize {
        if self.last.0 == frame && self.last.1 != list {
            self.shared = true;
        }
        if self.last.0 == frame {
            return 0;
        }
        self.last = (frame, list);
        if self.moves.len() < words.len() {
            self.moves.resize(words.len(), false);
        }
        let samples = self.sizes.entry(size).or_default();
        if let Some((_, first)) = samples.first() {
            for (i, moves) in self.moves.iter_mut().enumerate() {
                *moves |= first.get(i) != words.get(i);
            }
        }
        if samples.len() >= SAMPLES {
            return 0;
        }
        samples.push((frame, words.into()));
        words.len()
    }

    fn wants(&self, size: usize) -> bool {
        self.sizes.get(&size).is_none_or(|s| s.len() < SAMPLES)
    }
}

/// What a report says of a word that follows the size.
struct Follows {
    word: usize,
    rule: Option<Rule>,
    seen: Vec<(Size, u32)>,
}

/// What a block comes to.
#[derive(Default)]
struct Found {
    follows: Vec<Follows>,
    /// Words that move with the jitter in pixels, how many do with it as a share, and how many move otherwise.
    pixels: Vec<usize>,
    share: usize,
    moving: usize,
}

pub(crate) struct Census {
    sizes: &'static [Size],
    blocks: HashMap<Key, Block>,
    words: usize,
    full: bool,
    jitter: BTreeMap<u64, [f32; 2]>,
    /// Samples there were at the last report.
    reported: usize,
}

impl Census {
    pub(crate) fn new(sizes: &'static [Size]) -> Self {
        Self { sizes, blocks: HashMap::new(), words: 0, full: false, jitter: BTreeMap::new(), reported: 0 }
    }

    pub(crate) fn wants(&self, who: &Who, what: What, size: usize) -> bool {
        self.blocks.get(&(who.clone(), what)).map_or(!self.full, |b| b.wants(size))
    }

    /// `words` of `who`, given in `frame` by `list` while the title drew at size `size`.
    pub(crate) fn note(&mut self, frame: u64, list: usize, size: usize, who: Who, what: What, words: &[u32]) {
        self.full |= self.blocks.len() >= MOST_BLOCKS || self.words >= MOST_WORDS;
        let key = (who, what);
        if self.full && !self.blocks.contains_key(&key) {
            return;
        }
        self.words += self.blocks.entry(key).or_default().sample(frame, list, size, words);
    }

    /// The upscale of `frame` was given this jitter, in pixels.
    pub(crate) fn upscaled(&mut self, frame: u64, jitter: [f32; 2]) {
        self.jitter.insert(frame, jitter);
        if self.jitter.len() > JITTERS {
            self.jitter.pop_first();
        }
    }

    /// The words of `b` that follow the size. `None`: not seen at enough sizes to tell.
    fn found(&self, who: &Who, b: &Block) -> Option<Found> {
        let least = if matches!(who, Who::Target(_)) { 1 } else { 2 };
        let sizes: Vec<(Size, &[u32])> =
            b.sizes.iter().filter(|(_, s)| s.len() >= least).map(|(&i, s)| (self.sizes[i], &*s[0].1)).collect();
        if sizes.len() < 3 {
            return None;
        }
        let len = sizes.iter().map(|s| s.1.len()).min()?;
        let mut found = Found::default();
        for word in 0..len {
            if b.moves[word] {
                let seen: Option<Vec<(u64, Size, f32)>> = b
                    .sizes
                    .iter()
                    .flat_map(|(&i, samples)| samples.iter().map(move |s| (i, s)))
                    .map(|(i, (frame, words))| {
                        let v = f32::from_bits(*words.get(word)?);
                        (v.is_finite() && v.abs() < 1e9).then_some((*frame, self.sizes[i], v))
                    })
                    .collect();
                match seen.and_then(|seen| jittered(&seen, &self.jitter)) {
                    Some(Jittered::Share) => found.share += 1,
                    Some(Jittered::Pixels) => found.pixels.push(word),
                    None => found.moving += 1,
                }
                continue;
            }
            if sizes.iter().all(|s| s.1[word] == sizes[0].1[word]) {
                continue;
            }
            let seen: Vec<(Size, u32)> = sizes.iter().map(|&(size, words)| (size, words[word])).collect();
            found.follows.push(Follows { word, rule: Rule::find(&seen), seen });
        }
        Some(found)
    }

    /// How many sizes any block was seen at.
    fn sizes_seen(&self) -> usize {
        let mut seen: Vec<usize> = self.blocks.values().flat_map(|b| b.sizes.keys().copied()).collect();
        seen.sort_unstable();
        seen.dedup();
        seen.len()
    }

    /// The report: the sums, then every block with a word that follows the size, those with no rule first.
    pub(crate) fn report(&self) -> Vec<String> {
        let mut unknown = Vec::new();
        let mut known = Vec::new();
        let (mut judged, mut unseen, mut shared, mut moving, mut ruled, mut without) = (0, 0, 0, 0, 0, 0);
        let (mut share, mut pixels) = (0, 0);
        let mut programs = std::collections::BTreeSet::new();
        let mut keys: Vec<&Key> = self.blocks.keys().collect();
        keys.sort();
        for key in keys {
            let b = &self.blocks[key];
            if b.shared {
                shared += 1;
                continue;
            }
            let Some(found) = self.found(&key.0, b) else {
                unseen += 1;
                continue;
            };
            judged += 1;
            moving += found.moving;
            share += found.share;
            pixels += found.pixels.len();
            if found.follows.is_empty() && found.pixels.is_empty() {
                continue;
            }
            let who = match &key.0 {
                Who::Program(hash, nth) => {
                    programs.insert(hash);
                    format!("{hash} use {nth}")
                }
                Who::Target(nth) => format!("render target {nth}"),
            };
            let has_unknown = found.follows.iter().any(|f| f.rule.is_none());
            let mut line = format!("{who}, {}:", key.1.text());
            for word in &found.pixels {
                let _ = write!(line, " +{:#x} moves with the jitter in pixels;", word * 4);
            }
            for f in &found.follows {
                match f.rule {
                    Some(rule) => {
                        ruled += 1;
                        let _ = write!(line, " +{:#x} {};", f.word * 4, rule.text());
                    }
                    None => {
                        without += 1;
                        let _ = write!(line, " +{:#x} NO RULE", f.word * 4);
                        for ([w, h], is) in &f.seen {
                            let _ = write!(line, " {w}x{h}={is:#x}");
                            if let Some(v) = float(*is) {
                                let _ = write!(line, "({v})");
                            }
                        }
                        line.push(';');
                    }
                }
            }
            if has_unknown { &mut unknown } else { &mut known }.push(line);
        }
        let mut lines = vec![format!(
            "size census: {} sizes seen; {judged} blocks compared, {unseen} not seen at three sizes, {shared} of programs \
             two lists of a frame use (not compared){}; {} programs are given something that follows the size: {ruled} \
             words with a rule, {without} without; {share} words move with the jitter as a share of the picture, {pixels} \
             with it in pixels, {moving} by themselves",
            self.sizes_seen(),
            if self.full { ", more were left out" } else { "" },
            programs.len(),
        )];
        let left = (unknown.len() + known.len()).saturating_sub(LINES);
        lines.extend(unknown.into_iter().chain(known).take(LINES).map(|l| format!("size census: {l}")));
        if left != 0 {
            lines.push(format!("size census: {left} more lines left out"));
        }
        lines
    }

    /// The report, once all sizes were seen, and again when there are a quarter more samples.
    fn due(&mut self) -> Option<Vec<String>> {
        if self.sizes_seen() < self.sizes.len() {
            return None;
        }
        let samples: usize = self.blocks.values().flat_map(|b| b.sizes.values()).map(Vec::len).sum();
        if samples < self.reported + self.reported / 4 + 1 {
            return None;
        }
        self.reported = samples;
        Some(self.report())
    }
}

static CENSUS: Mutex<Option<Census>> = Mutex::new(None);

/// One draw's or dispatch's blocks, kept by the list that records it until it is closed: the title may fill a
/// constant buffer after it has bound it.
pub(crate) struct Use {
    pub(crate) who: Who,
    pub(crate) what: What,
    pub(crate) words: Given,
}

pub(crate) enum Given {
    Now(Vec<u32>),
    /// Title memory: address and words.
    At(u64, usize),
}

/// What one title list has given since it was last closed.
#[derive(Default)]
pub(crate) struct Tally {
    uses: Vec<Use>,
    nth: HashMap<String, u16>,
}

impl Tally {
    /// Whether the next use of the program `hash` in this list is looked at, and which it is.
    pub(crate) fn next(&mut self, hash: &str) -> Option<Who> {
        let nth = match self.nth.get_mut(hash) {
            Some(n) => n,
            None => self.nth.entry(hash.to_owned()).or_insert(0),
        };
        let this = *nth;
        *nth = nth.saturating_add(1);
        (this < USES).then(|| Who::Program(hash.to_owned(), this))
    }

    pub(crate) fn note(&mut self, who: &Who, what: What, words: Given) {
        self.uses.push(Use { who: who.clone(), what, words });
    }

    /// The list is closed: what it gave goes to the census, if the title draws at one size for a while now
    /// (`settled`: which of [`crate::frame_budget::steps::SIZES`]).
    pub(crate) fn hand_over(&mut self, frame: u64, list: usize, settled: Option<usize>, read: impl Fn(u64, usize) -> Option<Vec<u32>>) {
        self.nth.clear();
        let uses = std::mem::take(&mut self.uses);
        let Some(size) = settled else { return };
        let wanted: Vec<Use> = {
            let mut g = CENSUS.lock().unwrap_or_else(|e| e.into_inner());
            let c = g.get_or_insert_with(|| Census::new(&crate::frame_budget::steps::RENDERS));
            uses.into_iter().filter(|u| c.wants(&u.who, u.what, size)).collect()
        };
        let read: Vec<(Who, What, Vec<u32>)> = wanted
            .into_iter()
            .filter_map(|u| {
                Some(match u.words {
                    Given::Now(words) => (u.who, u.what, words),
                    Given::At(address, words) => (u.who, u.what, read(address, words)?),
                })
            })
            .collect();
        let mut g = CENSUS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = g.as_mut() else { return };
        for (who, what, words) in read {
            c.note(frame, list, size, who, what, &words);
        }
    }
}

/// The title made a texture in its pool of render targets, `words` its description, while its targets are laid
/// out for size `size` and before it draws with them: the nth of the layout.
pub(crate) fn made(layout: u64, size: usize, words: [u32; 6]) {
    static NTH: Mutex<(u64, u32)> = Mutex::new((u64::MAX, 0));
    let nth = {
        let mut n = NTH.lock().unwrap_or_else(|e| e.into_inner());
        if n.0 != layout {
            *n = (layout, 0);
        }
        n.1 += 1;
        n.1 - 1
    };
    let mut g = CENSUS.lock().unwrap_or_else(|e| e.into_inner());
    let c = g.get_or_insert_with(|| Census::new(&crate::frame_budget::steps::RENDERS));
    c.note(layout, 0, size, Who::Target(nth), What::Made, &words);
}

/// The title's upscale of `frame` was recorded with `jitter`.
pub(crate) fn upscaled(frame: u64, jitter: [f32; 2]) {
    let mut g = CENSUS.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(|| Census::new(&crate::frame_budget::steps::RENDERS)).upscaled(frame, jitter);
}

/// Once every five seconds, on the presenting thread: the report when it is due.
pub(crate) fn tick() {
    if !on() {
        return;
    }
    let lines = CENSUS.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(Census::due);
    for line in lines.into_iter().flatten() {
        tracing::info!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZES: [Size; 5] = [[1120, 624], [1072, 608], [1040, 592], [992, 560], [960, 544]];

    fn rule(f: impl Fn(u32, u32) -> u32) -> Option<Rule> {
        Rule::find(&SIZES.map(|s| (s, f(s[0], s[1]))))
    }

    /// The rule found gives each size from every other, not only from the first.
    fn holds(what: &str, f: impl Fn(u32, u32) -> u32) -> Rule {
        let r = rule(&f).unwrap_or_else(|| panic!("no rule for {what}"));
        for from in SIZES {
            for to in SIZES {
                let says = r.at(f(from[0], from[1]), from, to).unwrap_or_else(|| panic!("{what}: {r:?} at {from:?}"));
                let is = f(to[0], to[1]);
                assert!(says == is || near(f32::from_bits(says), f32::from_bits(is)), "{what}: {r:?} {from:?} to {to:?}: {says:#x}, is {is:#x}");
            }
        }
        r
    }

    #[test]
    fn whole_numbers_a_title_makes_of_its_size() {
        assert_eq!(holds("W", |w, _| w).text(), "W");
        assert_eq!(holds("H", |_, h| h).text(), "H");
        assert_eq!(holds("half", |_, h| h / 2).text(), "H/2 up");
        assert_eq!(holds("groups of 8", |w, _| w.div_ceil(8)).text(), "W/8 up");
        assert_eq!(holds("tiles of 64", |w, _| w.div_ceil(64)).text(), "W/64 up");
        assert_eq!(holds("tiles of 64 down", |_, h| h / 64).text(), "H/64");
        assert_eq!(holds("last pixel", |w, _| w - 1).text(), "W-1");
        assert_eq!(holds("size in one word", |w, h| w | h << 16).text(), "W | H << 16");
        assert_eq!(holds("last pixel in one word", |w, h| (w - 1) | (h - 1) << 16).text(), "W-1 | H-1 << 16");
        assert_eq!(holds("beside a flag", |w, _| w.div_ceil(8) | 3 << 16).text(), "W/8 up | 3 << 16");
        assert_eq!(holds("tiles", |w, h| w.div_ceil(8) * h.div_ceil(8)).text(), "(W/8 up) * (H/8 up)");
        assert_eq!(holds("pixels", |w, h| w * h).text(), "(W) * (H)");
        holds("mips", |w, h| w.max(h).ilog2() + 1);
    }

    #[test]
    fn floats_a_title_makes_of_its_size() {
        type Make = fn(f32, f32) -> f32;
        let cases: [(&str, Make, &str); 12] = [
            ("W", |w, _| w, "float ~ W"),
            ("half H", |_, h| h * 0.5, "float ~ H"),
            ("1/W", |w, _| 1.0 / w, "float ~ 1/W"),
            ("2/H", |_, h| -2.0 / h, "float ~ 1/H"),
            ("aspect", |w, h| w / h, "float ~ W^1 H^-1"),
            ("pixels", |w, h| w * h, "float ~ W^1 H^1"),
            ("last pixel", |w, _| w - 1.0, "float, moves 1 a step of W"),
            ("last middle", |_, h| h - 0.5, "float, moves 1 a step of H"),
            ("last of half", |w, _| w * 0.5 - 1.0, "float, moves 0.5 a step of W"),
            ("edge", |w, _| 1.0 - 0.5 / w, "float 1 - k/W"),
            ("two texels in", |_, h| 1.0 - 2.0 / h, "float 1 - k/H"),
            ("cotangent over H", |_, h| 1.732_050_8 / h, "float ~ 1/H"),
        ];
        for (what, f, text) in cases {
            assert_eq!(holds(what, |w, h| f(w as f32, h as f32).to_bits()).text(), text, "{what}");
        }
    }

    #[test]
    fn what_does_not_follow_the_size_has_no_rule() {
        // Different numbers in no relation to the sides, and one that stays while another size moves it.
        assert_eq!(Rule::find(&[(SIZES[0], 7), (SIZES[1], 900), (SIZES[2], 31), (SIZES[3], 8), (SIZES[4], 2)]), None);
        assert_eq!(rule(|w, _| if w > 1000 { 5 } else { 9 }), None);
        assert_eq!(rule(|w, _| (w as f32).ln().to_bits()), None);
        // An address.
        assert_eq!(rule(|w, _| 0x4d20_0000 + w * 4096), None);
    }

    #[test]
    fn a_rule_guessed_from_two_sizes_has_to_hold_for_the_others() {
        // W/64 up and H/32 up both give 18 to 17 between these two, and part at the others.
        let two = [(SIZES[0], 18), (SIZES[1], 17)];
        assert!(Rule::find(&two).is_some());
        assert_eq!(holds("tiles", |w, _| w.div_ceil(64)).text(), "W/64 up");
    }

    #[test]
    fn the_census_tells_what_follows_moves_and_stays() {
        let mut c = Census::new(&SIZES);
        let who = || Who::Program("00aa".into(), 0);
        let mut frame = 0;
        for _ in 0..2 {
            for (i, [w, h]) in SIZES.into_iter().enumerate() {
                for _ in 0..3 {
                    frame += 1;
                    let words = [w, (1.0 / h as f32).to_bits(), frame as u32, 42, w ^ 0x5a5a_5a5a];
                    c.note(frame, 1, i, who(), What::Root(2), &words);
                    c.note(frame, 1, i, who(), What::Groups, &[w.div_ceil(8), h.div_ceil(8), 1]);
                }
                c.note(frame, 0, i, Who::Target(4), What::Made, &[w / 2, h / 2, 1, 1, 10, 1]);
            }
        }
        let lines = c.report();
        assert!(lines[0].contains("5 sizes seen; 3 blocks compared, 0 not seen"), "{}", lines[0]);
        assert!(lines[0].contains("1 programs"), "{}", lines[0]);
        assert!(lines[0].contains("6 words with a rule, 1 without; 0 words move with the jitter as a share of the picture, 0 with it in pixels, 1 by themselves"), "{}", lines[0]);
        // What has no rule comes first, with its values.
        assert!(lines[1].contains("00aa use 0, buffer at root 2: +0x0 W; +0x4 float ~ 1/H; +0x10 NO RULE 1120x624="), "{}", lines[1]);
        assert!(lines.iter().any(|l| l.contains("groups: +0x0 W/8 up; +0x4 H/8 up;")));
        assert!(lines.iter().any(|l| l.contains("render target 4, description: +0x0 W/2 up; +0x4 H/2 up;")));
        assert!(c.due().is_some());
        assert!(c.due().is_none(), "said once until much more is known");
    }

    #[test]
    fn what_moves_with_the_jitter_is_told_from_what_moves_by_itself() {
        // The upscaler's own sequence: halves and thirds.
        let halton = |mut i: u64, base: u64| {
            let (mut f, mut r) = (1.0f32, 0.0f32);
            while i > 0 {
                f /= base as f32;
                r += f * (i % base) as f32;
                i /= base;
            }
            r - 0.5
        };
        // Buffers written with the frame's jitter, and a frame ahead of it.
        for ahead in [0, 1] {
            let mut c = Census::new(&SIZES);
            let mut frame = 100;
            for (i, [w, h]) in SIZES.into_iter().enumerate() {
                for _ in 0..40 {
                    frame += 1;
                    let jitter = [halton(frame % 18 + 1, 2), halton(frame % 18 + 1, 3)];
                    c.upscaled(frame + ahead, jitter);
                    if !c.wants(&Who::Program("ff".into(), 0), What::Root(0), i) {
                        continue;
                    }
                    let [x, y] = [2.0 * jitter[0] / w as f32, -2.0 * jitter[1] / h as f32];
                    // Rows of a view times a jittered projection, and of its inverse.
                    let words = [
                        x,
                        0.482_f32 + x * -0.731,
                        -1.9 + x * 0.25 + y * 0.66,
                        jitter[0],
                        jitter[1] * 0.5 + 0.5,
                        (frame as f32 * 0.37).sin(),
                        frame as f32,
                        1.0 / w as f32,
                    ];
                    c.note(frame, 1, i, Who::Program("ff".into(), 0), What::Root(0), &words.map(f32::to_bits));
                }
            }
            let lines = c.report();
            assert!(lines[0].contains("1 words with a rule, 0 without; 3 words move with the jitter as a share of the picture, 2 with it in pixels, 2 by themselves"), "{ahead}: {}", lines[0]);
            assert!(lines[1].contains("+0xc moves with the jitter in pixels; +0x10 moves with the jitter in pixels; +0x1c float ~ 1/W;"), "{}", lines[1]);
        }
    }

    #[test]
    fn a_program_two_lists_of_a_frame_use_is_not_compared() {
        let mut c = Census::new(&SIZES);
        for (i, [w, _]) in SIZES.into_iter().enumerate() {
            for frame in 0..3 {
                for list in [1, 2] {
                    c.note(i as u64 * 10 + frame + 1, list, i, Who::Program("bb".into(), 0), What::Groups, &[w, list as u32, 1]);
                }
            }
        }
        assert!(c.report()[0].contains("0 blocks compared, 0 not seen at three sizes, 1 of programs two lists"));
    }

    #[test]
    fn too_few_sizes_say_nothing_and_enough_samples_are_enough() {
        let mut c = Census::new(&SIZES);
        let who = Who::Program("cc".into(), 0);
        for (i, [w, _]) in SIZES.into_iter().enumerate().take(2) {
            for frame in 0..5 {
                assert_eq!(c.wants(&who, What::Groups, i), frame < SAMPLES as u64);
                c.note(i as u64 * 10 + frame + 1, 1, i, who.clone(), What::Groups, &[w, 1, 1]);
            }
        }
        assert!(c.report()[0].contains("0 blocks compared, 1 not seen at three sizes"));
        assert!(c.due().is_none());
    }

    #[test]
    fn a_list_numbers_a_programs_uses_and_stops_looking() {
        let mut t = Tally::default();
        for i in 0..USES {
            assert_eq!(t.next("dd"), Some(Who::Program("dd".into(), i)));
        }
        assert_eq!(t.next("dd"), None);
        assert_eq!(t.next("ee"), Some(Who::Program("ee".into(), 0)));
        t.hand_over(1, 1, None, |_, _| None);
        assert_eq!(t.next("dd"), Some(Who::Program("dd".into(), 0)));
    }
}
