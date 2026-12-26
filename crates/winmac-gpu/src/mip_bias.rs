//! `WINMAC_MIP_BIAS`: an opt-in texture LOD bias added to the samplers the
//! title makes (`CreateSampler` and `CreateSamplerX`), off by default. Unset or
//! empty: the title's own bias, the descriptor untouched.
//!
//! - `auto`: `log2(render_width / display_width) - 1.0`, added to the title's
//!   bias only while an upscaler (MetalFX / FSR 4) is active (else nothing).
//!   At 720 to 1080, 1440, 2160: -1.585, -2.0, -2.585.
//! - `auto-soft`: `log2(render_width / display_width)` only (softer bound when
//!   `auto` shimmers): -0.585, -1.0, -1.585.
//! - a finite number (`-1.5`, `0.5`): that offset.
//!
//! The offset is added to the title's incoming `MipLODBias` and the sum is
//! clamped to the D3D12 range (`[-16.0, 15.99]`). Kept as the title made them:
//! comparison samplers, minimum and maximum reduction samplers, samplers whose
//! LOD range is flat (no mip filter, or `min_lod >= max_lod`), and point
//! samplers (point minification and magnification, not anisotropic).
//!
//! Timing: `auto` and `auto-soft` read the active render/display ratio at the
//! moment a sampler descriptor is built. Samplers created before the first
//! upscaler context or dispatch receive offset `0.0` until recreated; static
//! samplers in root signatures are not touched. One INFO line logs the mode;
//! once, after 30 s or 256 samplers, a second logs the histogram of incoming
//! title biases and changed/kept counts, after which the enabled path is
//! lock-free.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(windows)]
use windows::Win32::Graphics::Direct3D12::*;

/// The environment variable name.
pub(crate) const SWITCH: &str = "WINMAC_MIP_BIAS";

/// D3D12 sampler `MipLODBias` bounds (`D3D12_MIP_LOD_BIAS_MIN` / `_MAX`).
pub(crate) const MIP_LOD_BIAS_MIN: f32 = -16.0;
pub(crate) const MIP_LOD_BIAS_MAX: f32 = 15.99;

/// `D3D12_COMPARISON_FUNC_NONE` (0) and `D3D12_COMPARISON_FUNC_NEVER` (1).
const COMPARISON_FUNC_NONE: i32 = 0;
const COMPARISON_FUNC_NEVER: i32 = 1;

/// Samplers seen after which the summary is logged (or [`SUMMARY_AFTER`]).
const SUMMARY_SAMPLERS: u64 = 256;
const SUMMARY_AFTER: Duration = Duration::from_secs(30);
/// The most an offset can be (the D3D12 range's size).
const MAX_OFFSET: f32 = 16.0;

/// The scene's width over the display's width while an upscaler is active, as
/// `f32` bits (`0`: upscaler off or unknown). Updated via [`set_scale`].
static RENDER_RATIO: AtomicU32 = AtomicU32::new(0);
/// Set once the one-time histogram summary has been logged so steady-state
/// sampler creation never touches the stats mutex.
static SUMMARISED: AtomicBool = AtomicBool::new(false);

/// Combines the console sampler's primary LOD bias (`words[11]`) and secondary
/// LOD bias (`words[12]`, signed 1.4 field clamped to `[-2.0, 31.0 / 16.0]`)
/// before any optional host-wide adjustment in this module. Preserves a lone
/// primary bias bitwise.
pub(crate) fn level_bias(primary: f32, secondary: f32) -> f32 {
    let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
    let primary = finite(primary);
    let secondary = finite(secondary).clamp(-2.0, 31.0 / 16.0);
    let sum = if secondary == 0.0 {
        primary
    } else {
        primary + secondary
    };
    sum.clamp(MIP_LOD_BIAS_MIN, MIP_LOD_BIAS_MAX)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    Off,
    Auto,
    AutoSoft,
    Offset(f32),
}

/// The mode a value names; anything unreadable is off.
pub(crate) fn parse(value: &str) -> Mode {
    let value = value.trim();
    if value.eq_ignore_ascii_case("auto") {
        return Mode::Auto;
    }
    if value.eq_ignore_ascii_case("auto-soft") {
        return Mode::AutoSoft;
    }
    match value.parse::<f32>() {
        Ok(v) if v.is_finite() => Mode::Offset(v.clamp(-MAX_OFFSET, MAX_OFFSET)),
        _ => Mode::Off,
    }
}

/// The mode configured by `WINMAC_MIP_BIAS` at startup.
fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| std::env::var(SWITCH).map_or(Mode::Off, |v| parse(&v)))
}

/// Updates the render-to-display width ratio used by `WINMAC_MIP_BIAS=auto`
/// and `auto-soft`. Pass `Some(render_width / display_width)` while an
/// upscaler is active, or `None` when off.
pub(crate) fn set_scale(ratio: Option<f32>) {
    let bits = ratio
        .filter(|r| r.is_finite() && *r > 0.0)
        .map_or(0, f32::to_bits);
    RENDER_RATIO.store(bits, Relaxed);
}

fn render_ratio() -> Option<f32> {
    let bits = RENDER_RATIO.load(Relaxed);
    (bits != 0).then(|| f32::from_bits(bits))
}

fn describe(mode: Mode) -> String {
    match mode {
        Mode::Off => "off, the title's own bias".into(),
        Mode::Auto => "auto, log2(render/display) - 1 with upscaler on, else 0".into(),
        Mode::AutoSoft => "auto-soft, log2(render/display) with upscaler on, else 0".into(),
        Mode::Offset(v) => format!("offset {v:+.3}"),
    }
}

/// The offset to add for `mode`, given the scene's width over the display's
/// (`None`: upscaler off). Always finite.
pub(crate) fn offset(mode: Mode, ratio: Option<f32>) -> f32 {
    let log = |ratio: Option<f32>| {
        ratio
            .filter(|r| r.is_finite() && *r > 0.0)
            .map(f32::log2)
    };
    let v = match mode {
        Mode::Off => 0.0,
        Mode::Auto => log(ratio).map_or(0.0, |l| l - 1.0),
        Mode::AutoSoft => log(ratio).unwrap_or(0.0),
        Mode::Offset(v) => v,
    };
    if v.is_finite() {
        v.clamp(-MAX_OFFSET, MAX_OFFSET)
    } else {
        0.0
    }
}

/// What became of one sampler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Changed,
    /// The offset was 0 or the sum clamped back to the same bias.
    Same,
    Comparison,
    Reduction,
    FlatLod,
    Point,
}

/// Core bias adjustment on raw D3D12 sampler fields (`filter`, `comparison`,
/// `min_lod`, `max_lod`, `bias`).
fn apply_fields(
    filter: i32,
    comparison: i32,
    min_lod: f32,
    max_lod: f32,
    bias: f32,
    offset: f32,
) -> (f32, Verdict) {
    let reduction = (filter >> 7) & 3;
    let is_comparison = reduction == 1
        || (comparison != COMPARISON_FUNC_NONE && comparison != COMPARISON_FUNC_NEVER);
    if is_comparison {
        (bias, Verdict::Comparison)
    } else if reduction != 0 {
        (bias, Verdict::Reduction)
    } else if min_lod >= max_lod {
        (bias, Verdict::FlatLod)
    } else if filter & 0x40 == 0 && filter & 0x14 == 0 {
        (bias, Verdict::Point)
    } else if offset == 0.0 {
        (bias, Verdict::Same)
    } else {
        let base = if bias.is_nan() { 0.0 } else { bias };
        let new = (base + offset).clamp(MIP_LOD_BIAS_MIN, MIP_LOD_BIAS_MAX);
        if new == bias {
            (bias, Verdict::Same)
        } else {
            (new, Verdict::Changed)
        }
    }
}

/// Applies `offset` to a 13-word host `D3D12_SAMPLER_DESC` layout:
/// `[Filter, AddressU, AddressV, AddressW, MipLODBias, MaxAnisotropy,
/// ComparisonFunc, BorderColor[0..4], MinLOD, MaxLOD]`.
fn apply_words(mut words: [u32; 13], offset: f32) -> ([u32; 13], Verdict) {
    let filter = words[0] as i32;
    let bias = f32::from_bits(words[4]);
    let comparison = words[6] as i32;
    let min_lod = f32::from_bits(words[11]);
    let max_lod = f32::from_bits(words[12]);
    let (new_bias, verdict) = apply_fields(filter, comparison, min_lod, max_lod, bias, offset);
    if verdict == Verdict::Changed {
        words[4] = new_bias.to_bits();
    }
    (words, verdict)
}

#[cfg(windows)]
fn apply(mut desc: D3D12_SAMPLER_DESC, offset: f32) -> (D3D12_SAMPLER_DESC, Verdict) {
    let (new_bias, verdict) = apply_fields(
        desc.Filter.0,
        desc.ComparisonFunc.0,
        desc.MinLOD,
        desc.MaxLOD,
        desc.MipLODBias,
        offset,
    );
    if verdict == Verdict::Changed {
        desc.MipLODBias = new_bias;
    }
    (desc, verdict)
}

/// Bucket edges of the title's own biases (upper bounds, the last open).
const EDGES: [f32; 6] = [-1.0, -0.5, -0.01, 0.01, 0.5, 1.0];
const LABELS: [&str; 7] = ["<-1", "-1..-0.5", "-0.5..0", "0", "0..0.5", "0.5..1", ">1"];

#[derive(Default)]
struct Stats {
    first: Option<Instant>,
    announced: bool,
    summarised: bool,
    total: u64,
    buckets: [u64; 7],
    changed: u64,
    same: u64,
    kept: [u64; 4],
}

impl Stats {
    fn add(&mut self, own: f32, verdict: Verdict) {
        self.total += 1;
        let own = if own.is_nan() { 0.0 } else { own };
        self.buckets[EDGES.iter().position(|&e| own < e).unwrap_or(EDGES.len())] += 1;
        match verdict {
            Verdict::Changed => self.changed += 1,
            Verdict::Same => self.same += 1,
            Verdict::Comparison => self.kept[0] += 1,
            Verdict::Reduction => self.kept[1] += 1,
            Verdict::FlatLod => self.kept[2] += 1,
            Verdict::Point => self.kept[3] += 1,
        }
    }

    fn summary(&self) -> String {
        let hist = LABELS
            .iter()
            .zip(self.buckets)
            .map(|(l, n)| format!("{l}: {n}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "{SWITCH}: {} samplers; the title's own biases {hist}; changed {}, unchanged by the sum {}, kept: comparison {}, min/max {}, flat LOD range {}, point {}",
            self.total,
            self.changed,
            self.same,
            self.kept[0],
            self.kept[1],
            self.kept[2],
            self.kept[3]
        )
    }
}

fn stats() -> &'static Mutex<Stats> {
    static STATS: OnceLock<Mutex<Stats>> = OnceLock::new();
    STATS.get_or_init(Mutex::default)
}

fn record_stats(mode: Mode, ratio: Option<f32>, own_bias: f32, verdict: Verdict) {
    if SUMMARISED.load(Relaxed) {
        return;
    }
    let mut stats = stats().lock().unwrap_or_else(|e| e.into_inner());
    let first = *stats.first.get_or_insert_with(Instant::now);
    if !stats.announced {
        stats.announced = true;
        tracing::info!(
            "{SWITCH}: {}; offset now {:+.3} (render/display {})",
            describe(mode),
            offset(mode, ratio),
            ratio.map_or("n/a, upscaler off".to_string(), |r| format!("{r:.3}"))
        );
    }
    stats.add(own_bias, verdict);
    if !stats.summarised && (stats.total >= SUMMARY_SAMPLERS || first.elapsed() >= SUMMARY_AFTER) {
        stats.summarised = true;
        SUMMARISED.store(true, Relaxed);
        tracing::info!("{}", stats.summary());
    }
}

/// Adjusts a 13-word host `D3D12_SAMPLER_DESC` with the configured bias offset.
/// Off (the default): `words` unchanged at the cost of one `OnceLock` read.
pub(crate) fn adjust_words(words: [u32; 13]) -> [u32; 13] {
    let mode = mode();
    if mode == Mode::Off {
        return words;
    }
    let ratio = render_ratio();
    let own = f32::from_bits(words[4]);
    let (out, verdict) = apply_words(words, offset(mode, ratio));
    record_stats(mode, ratio, own, verdict);
    out
}

/// Decodes a console sampler description and applies the configured bias offset.
#[cfg(windows)]
pub(crate) fn adjust_console(words: &[u32; 27], aniso_point_mip: bool) -> D3D12_SAMPLER_DESC {
    adjust(crate::sampler::console(words, aniso_point_mip))
}

/// The sampler the title made, with the switch's offset on its bias. Off (the
/// default): `desc` as it came, at the cost of one `OnceLock` read.
#[cfg(windows)]
pub(crate) fn adjust(desc: D3D12_SAMPLER_DESC) -> D3D12_SAMPLER_DESC {
    let mode = mode();
    if mode == Mode::Off {
        return desc;
    }
    let ratio = render_ratio();
    let own = desc.MipLODBias;
    let (out, verdict) = apply(desc, offset(mode, ratio));
    record_stats(mode, ratio, own, verdict);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a 13-word host sampler descriptor (bilinear + linear mips by default).
    fn words(edit: impl FnOnce(&mut [u32; 13])) -> [u32; 13] {
        let mut w = [0u32; 13];
        w[0] = 0x15; // MIN_MAG_MIP_LINEAR, plain reduction
        w[1] = 3; // CLAMP
        w[2] = 3;
        w[3] = 3;
        w[5] = 1; // MaxAnisotropy
        w[6] = COMPARISON_FUNC_NEVER as u32;
        w[11] = 0.0f32.to_bits(); // MinLOD
        w[12] = 1000.0f32.to_bits(); // MaxLOD
        edit(&mut w);
        w
    }

    #[test]
    fn level_bias_combines_primary_and_secondary_and_preserves_lone_primary() {
        for (primary, secondary, expected) in [
            (0.0f32, -1.5f32, -1.5),
            (-0.25, -2.0, -2.25),
            (1.0, 3.0, 2.9375),
            (f32::NAN, -4.0, -2.0),
            (0.5, f32::INFINITY, 0.5),
            (15.0, 1.0, MIP_LOD_BIAS_MAX),
            (-15.0, -2.0, MIP_LOD_BIAS_MIN),
        ] {
            assert_eq!(level_bias(primary, secondary), expected);
        }
        // A lone primary bias is preserved bitwise (including -0.0).
        for primary in [-1.5f32, -0.0, 0.5] {
            assert_eq!(level_bias(primary, 0.0).to_bits(), primary.to_bits());
        }
    }

    #[test]
    fn the_switch_parses() {
        assert_eq!(parse(""), Mode::Off);
        assert_eq!(parse("nonsense"), Mode::Off);
        assert_eq!(parse("NaN"), Mode::Off);
        assert_eq!(parse("inf"), Mode::Off);
        assert_eq!(parse(" auto "), Mode::Auto);
        assert_eq!(parse("AUTO-SOFT"), Mode::AutoSoft);
        assert_eq!(parse("-1.5"), Mode::Offset(-1.5));
        assert_eq!(parse("0.5"), Mode::Offset(0.5));
        assert_eq!(parse("-99"), Mode::Offset(-MAX_OFFSET));
    }

    #[test]
    fn the_offsets_follow_the_guide() {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-3;
        let r = |render: f32, display: f32| Some(render / display);
        assert!(close(offset(Mode::Auto, r(720.0, 1080.0)), -1.585));
        assert!(close(offset(Mode::Auto, r(720.0, 1440.0)), -2.0));
        assert!(close(offset(Mode::Auto, r(720.0, 2160.0)), -2.585));
        assert!(close(offset(Mode::AutoSoft, r(720.0, 1080.0)), -0.585));
        assert!(close(offset(Mode::AutoSoft, r(720.0, 1440.0)), -1.0));
        assert!(close(offset(Mode::AutoSoft, r(720.0, 2160.0)), -1.585));
        for ratio in [
            None,
            Some(0.0),
            Some(-1.0),
            Some(f32::NAN),
            Some(f32::INFINITY),
        ] {
            assert_eq!(offset(Mode::Auto, ratio), 0.0, "{ratio:?}");
            assert_eq!(offset(Mode::AutoSoft, ratio), 0.0, "{ratio:?}");
        }
        assert_eq!(offset(Mode::Offset(0.5), None), 0.5);
        assert_eq!(offset(Mode::Offset(f32::NAN), None), 0.0);
        assert_eq!(offset(Mode::Off, r(720.0, 1080.0)), 0.0);
    }

    #[test]
    fn the_offset_adds_to_the_titles_bias_and_clamps() {
        let own = words(|w| w[4] = (-0.5f32).to_bits());
        let (d, v) = apply_words(own, -1.5);
        assert_eq!((f32::from_bits(d[4]), v), (-2.0, Verdict::Changed));
        let mut back = d;
        back[4] = own[4];
        assert_eq!(back, own);

        let (d, _) = apply_words(own, -100.0);
        assert_eq!(f32::from_bits(d[4]), MIP_LOD_BIAS_MIN);
        let (d, _) = apply_words(own, 100.0);
        assert_eq!(f32::from_bits(d[4]), MIP_LOD_BIAS_MAX);

        let (d, v) = apply_words(own, 0.0);
        assert_eq!((f32::from_bits(d[4]), v), (-0.5, Verdict::Same));

        let at_min = words(|w| w[4] = (-16.0f32).to_bits());
        assert_eq!(apply_words(at_min, -1.0).1, Verdict::Same);
    }

    #[test]
    fn secondary_bias_stacks_with_one_host_offset_and_survives_exclusions() {
        let combined = level_bias(-0.25, -1.5);
        let plain = words(|w| w[4] = combined.to_bits());
        let compare = words(|w| {
            w[0] = 0x95; // comparison reduction
            w[4] = combined.to_bits();
            w[6] = 4; // LESS_EQUAL
        });
        for (mode, expected) in [
            (Mode::Off, -1.75),
            (Mode::Offset(0.5), -1.25),
            (Mode::Auto, -3.75),
        ] {
            let extra = offset(mode, Some(0.5));
            assert_eq!(f32::from_bits(apply_words(plain, extra).0[4]), expected);
            let (kept, why) = apply_words(compare, extra);
            assert_eq!((f32::from_bits(kept[4]), why), (-1.75, Verdict::Comparison));
        }
    }

    #[test]
    fn the_kinds_kept_keep_the_titles_bias() {
        let bias = 0.25f32.to_bits();
        let kept = |d: [u32; 13], why: Verdict| {
            let (out, v) = apply_words(d, -2.0);
            assert_eq!(v, why);
            assert_eq!(f32::from_bits(out[4]), 0.25);
        };
        kept(
            words(|w| {
                w[0] = 0x95;
                w[4] = bias;
                w[6] = 4;
            }),
            Verdict::Comparison,
        );
        kept(
            words(|w| {
                w[0] = 0x115; // MINIMUM reduction
                w[4] = bias;
            }),
            Verdict::Reduction,
        );
        kept(
            words(|w| {
                w[0] = 0x195; // MAXIMUM reduction
                w[4] = bias;
            }),
            Verdict::Reduction,
        );
        kept(
            words(|w| {
                w[4] = bias;
                w[11] = 3.0f32.to_bits();
                w[12] = 3.0f32.to_bits();
            }),
            Verdict::FlatLod,
        );
        kept(
            words(|w| {
                w[0] = 0x01; // MIN_MAG_POINT_MIP_LINEAR
                w[4] = bias;
            }),
            Verdict::Point,
        );
        // Point mag alone (min linear), or anisotropic, are biased.
        assert_eq!(
            apply_words(
                words(|w| {
                    w[0] = 0x11; // MIN_LINEAR_MAG_POINT_MIP_LINEAR
                    w[4] = bias;
                }),
                -2.0
            )
            .1,
            Verdict::Changed
        );
        assert_eq!(
            apply_words(
                words(|w| {
                    w[0] = 0x55; // ANISOTROPIC
                    w[4] = bias;
                    w[5] = 8;
                }),
                -2.0
            )
            .1,
            Verdict::Changed
        );
    }

    #[test]
    fn unset_leaves_the_descriptor_alone() {
        if mode() != Mode::Off {
            return;
        }
        for d in [
            words(|w| w[4] = (-0.75f32).to_bits()),
            words(|w| {
                w[0] = 0x95;
                w[6] = 4;
            }),
            words(|w| {
                w[11] = 0.0f32.to_bits();
                w[12] = 0.0f32.to_bits();
            }),
        ] {
            assert_eq!(adjust_words(d), d);
        }
        assert_eq!(stats().lock().unwrap_or_else(|e| e.into_inner()).total, 0);
    }

    #[test]
    fn the_histogram_buckets_the_titles_biases() {
        let mut s = Stats::default();
        for (own, v) in [
            (-2.0, Verdict::Changed),
            (-1.0, Verdict::Changed),
            (0.0, Verdict::Same),
            (0.0, Verdict::Point),
            (0.4, Verdict::Comparison),
            (7.0, Verdict::Reduction),
            (f32::NAN, Verdict::FlatLod),
        ] {
            s.add(own, v);
        }
        assert_eq!(s.buckets, [1, 1, 0, 3, 1, 0, 1]);
        assert_eq!(
            (s.total, s.changed, s.same, s.kept),
            (7, 2, 1, [1, 1, 1, 1])
        );
        assert!(s.summary().contains("7 samplers"));
    }

    #[test]
    fn set_scale_updates_and_clears_render_ratio() {
        set_scale(Some(0.6667));
        assert_eq!(render_ratio(), Some(0.6667));
        set_scale(Some(0.0));
        assert_eq!(render_ratio(), None);
        set_scale(Some(-0.5));
        assert_eq!(render_ratio(), None);
        set_scale(Some(f32::NAN));
        assert_eq!(render_ratio(), None);
        set_scale(Some(0.5));
        assert_eq!(render_ratio(), Some(0.5));
        set_scale(None);
        assert_eq!(render_ratio(), None);
    }
}
