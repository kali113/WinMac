//! Optional control of the render size on the supported build's 1080p balanced path: two sizes (`adaptive`)
//! or five ([`steps`]). Measured on M5 Pro only, `steps` not yet. A resize rebuilds targets, so ignore brief spikes.
#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub mod steps;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Off,
    Observe,
    Adaptive,
    Steps,
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("WINMAC_FRAME_BUDGET").as_deref() {
        Ok("observe") => Mode::Observe,
        Ok("adaptive") => Mode::Adaptive,
        Ok("steps") => Mode::Steps,
        _ => Mode::Off,
    })
}

/// Whether the render size follows the load.
pub fn adaptive() -> bool {
    matches!(mode(), Mode::Adaptive | Mode::Steps)
}
pub(crate) fn enabled() -> bool {
    mode() != Mode::Off
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Tier {
    #[default]
    Balanced,
    Half,
}

impl Tier {
    fn percent(self) -> i32 {
        match self {
            Self::Balanced => 58,
            Self::Half => 50,
        }
    }
}

#[derive(Default)]
struct Control {
    allocated: Option<Tier>,
    target: Tier,
    sent: bool,
    streak: u8,
}

impl Control {
    // Only the title's target allocator can commit a change. Ordinary size
    // queries feed shader constants and must agree with the live textures.
    fn size(&mut self, allocating: bool) -> (i32, bool) {
        if allocating {
            self.allocated = Some(self.target);
            self.sent = false;
            self.streak = 0;
        }
        let active = self.allocated.unwrap_or_default();
        let request = active != self.target && !self.sent;
        self.sent |= request;
        (active.percent(), request)
    }

    // Each report covers five seconds. Require actual temporal dispatches at
    // the allocated size. Loading screens and mixed windows break a streak.
    fn update(&mut self, frames: u32, balanced: u32, half: u32, gpu_ms: f64, fps: f64) {
        let (matched, other, pressure, needed, next) = match self.target {
            Tier::Balanced => (
                balanced,
                half,
                gpu_ms > 1000.0 / 30.0 && fps < 29.9,
                2,
                Tier::Half,
            ),
            Tier::Half => (
                half,
                balanced,
                gpu_ms > 0. && gpu_ms < 23. && fps >= 29.9,
                6,
                Tier::Balanced,
            ),
        };
        if self.allocated != Some(self.target)
            || !pressure
            || frames < 30
            || other != 0
            || matched.abs_diff(frames) > 3
        {
            self.streak = 0;
            return;
        }
        self.streak += 1;
        if self.streak == needed {
            self.target = next;
            self.streak = 0;
            tracing::info!(
                percent = next.percent(),
                gpu_ms,
                fps,
                "requesting render target resize"
            );
        }
    }
}

static CONTROL: Mutex<Control> = Mutex::new(Control {
    allocated: None,
    target: Tier::Balanced,
    sent: false,
    streak: 0,
});

/// [`steps`]' state (`WINMAC_FRAME_BUDGET=steps`), and the time it counts from.
static STEPS: Mutex<steps::Steps> = Mutex::new(steps::Steps::new());

fn seconds() -> f64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64()
}

fn say(said: Option<steps::Said>) {
    let size = |i: usize| steps::SIZES[i].1;
    match said {
        None => {}
        Some(steps::Said::Waits(to, gpu_ms)) => {
            tracing::info!(size = ?size(to), estimated_gpu_ms = format_args!("{gpu_ms:.1}"), "a render size change waits for a cut or a pause");
        }
        Some(steps::Said::Dropped(to)) => tracing::info!(size = ?size(to), "the render size change is no longer wanted"),
        Some(steps::Said::Useless(to, before, after)) => tracing::info!(
            size = ?size(to),
            gpu_ms_before = format_args!("{before:.1}"),
            gpu_ms_after = format_args!("{after:.1}"),
            "the smaller render size did not shorten the frame: going back at the next cut or pause"
        ),
        Some(steps::Said::Now(to, quiet)) => tracing::info!(size = ?size(to), at_a_cut_or_pause = quiet, "requesting render target resize"),
    }
}

/// For the bridge, in the flags of an upscale from `input` to `output`: the render size a change may go to, so
/// that its temporal scaler is made ahead, and whether the scaler of `input` is one to make at the next start
/// ([`size_flags`]).
pub(crate) fn next_size_flags(input: [u32; 2], output: [u32; 2]) -> u64 {
    if !adaptive() || output != [1920, 1080] {
        return 0;
    }
    let Some(size) = steps::index_of(input) else { return 0 };
    let next = match mode() {
        // The one a change waits for.
        Mode::Steps => STEPS.lock().unwrap().next(),
        // The other of the two.
        _ => match input {
            [1120, 624] => Some([960, 544]),
            [960, 544] => Some([1120, 624]),
            _ => None,
        },
    };
    size_flags(next, size != 0)
}

/// Width and height of `next` in units of 16 pixels in bits 32 to 39 and 40 to 47 (0: none); bit 48: the size
/// drawn now is not the one the next start begins at.
fn size_flags(next: Option<[u32; 2]>, smaller: bool) -> u64 {
    u64::from(smaller) << 48 | next.map_or(0, |[w, h]| u64::from(w / 16) << 32 | u64::from(h / 16) << 40)
}

/// Diagnostic: `WINMAC_FRAME_BUDGET_TOGGLE=<n>` changes the size every `n`
/// temporal dispatches, for timing a size change in a fixed scene.
fn toggle() -> u32 {
    static EVERY: OnceLock<u32> = OnceLock::new();
    *EVERY.get_or_init(|| {
        std::env::var("WINMAC_FRAME_BUDGET_TOGGLE").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0)
    })
}

/// When the last resize was requested, and when the allocator took it.
static RESIZE: Mutex<Option<(std::time::Instant, Option<std::time::Instant>)>> = Mutex::new(None);

/// Called from the title's size hook on the verified balanced path.
pub fn balanced_size(allocating: bool, request: impl FnOnce()) -> i32 {
    let (percent, ask) = match mode() {
        Mode::Steps => STEPS.lock().unwrap().size(allocating),
        _ => CONTROL.lock().unwrap().size(allocating),
    };
    if ask {
        *RESIZE.lock().unwrap() = Some((std::time::Instant::now(), None));
        request();
    }
    if allocating {
        if let Some(r) = RESIZE.lock().unwrap().as_mut() {
            r.1 = Some(std::time::Instant::now());
        }
        LAYOUTS.fetch_add(1, Ordering::Relaxed);
        RUN.lock().unwrap().1 = 0;
        tracing::info!(percent, "allocating render targets");
    }
    percent
}

/// Temporal dispatches since the last report by render size, in the order of [`steps::SIZES`].
static UPSCALES: [AtomicU32; steps::SIZES.len()] = [const { AtomicU32::new(0) }; steps::SIZES.len()];
static SEEN: AtomicU32 = AtomicU32::new(0);

/// How often the title's targets were laid out, for [`laid_out`].
static LAYOUTS: AtomicU32 = AtomicU32::new(0);
/// The size of the last temporal dispatch and how many in a row had it, for [`settled`].
static RUN: Mutex<(usize, u32)> = Mutex::new((0, 0));

/// `WINMAC_SIZE_CENSUS` with `steps`: which of [`steps::SIZES`] the title draws at, some frames after its
/// last change and with none under way.
pub(crate) fn settled() -> Option<usize> {
    const FRAMES: u32 = 8;
    let (size, run) = *RUN.lock().unwrap();
    (mode() == Mode::Steps && run >= FRAMES && STEPS.lock().unwrap().steady() == Some(size)).then_some(size)
}

/// `WINMAC_SIZE_CENSUS` with `steps`: between a layout of the targets and the first upscale with them, which
/// layout it is and the size it is for.
pub(crate) fn laid_out() -> Option<(u64, usize)> {
    if mode() != Mode::Steps || RUN.lock().unwrap().1 != 0 {
        return None;
    }
    let size = STEPS.lock().unwrap().steady()?;
    Some((u64::from(LAYOUTS.load(Ordering::Relaxed)), size))
}

/// One temporal dispatch; `cut`: the title resets its history (a cut of the camera).
pub(crate) fn temporal(input: [u32; 2], output: [u32; 2], cut: bool) {
    if !enabled() || output != [1920, 1080] {
        return;
    }
    let Some(size) = steps::index_of(input) else { return };
    UPSCALES[size].fetch_add(1, Ordering::Relaxed);
    {
        let mut run = RUN.lock().unwrap();
        *run = (size, if run.0 == size { run.1.saturating_add(1) } else { 1 });
    }
    if mode() == Mode::Steps {
        let said = STEPS.lock().unwrap().upscale(seconds(), cut);
        say(said);
    }
    let every = toggle();
    if every != 0 && adaptive() {
        let n = SEEN.fetch_add(1, Ordering::Relaxed) + 1;
        if n % every == 0 && mode() == Mode::Steps {
            if let Some(to) = STEPS.lock().unwrap().force() {
                tracing::info!(percent = steps::SIZES[to].0, n, "forced render target resize");
            }
        } else if n % every == 0 {
            let mut c = CONTROL.lock().unwrap();
            if c.allocated == Some(c.target) {
                c.target = if c.target == Tier::Balanced { Tier::Half } else { Tier::Balanced };
                c.streak = 0;
                tracing::info!(percent = c.target.percent(), n, "forced render target resize");
            }
        }
    }
    let mut resize = RESIZE.lock().unwrap();
    if let Some((asked, Some(allocated))) = *resize {
        *resize = None;
        tracing::info!(
            since_request_ms = asked.elapsed().as_millis() as u64,
            since_allocation_ms = allocated.elapsed().as_millis() as u64,
            ?input,
            "first temporal dispatch after a resize"
        );
    }
}

#[derive(Default)]
pub(crate) struct Budget {
    pub(crate) intervals: Vec<u64>,
}
impl Budget {
    pub(crate) fn report(&mut self, frames: u32, gpu_ms: f64, fps: f64) {
        crate::size_census::tick();
        let upscales: [u32; steps::SIZES.len()] = std::array::from_fn(|i| UPSCALES[i].swap(0, Ordering::Relaxed));
        let (balanced, half) = (upscales[0], upscales[steps::SIZES.len() - 1]);
        match mode() {
            Mode::Adaptive => CONTROL
                .lock()
                .unwrap()
                .update(frames, balanced, half, gpu_ms, fps),
            Mode::Steps => {
                let said = STEPS.lock().unwrap().report(seconds(), steps::Report { frames, upscales, gpu_ms, fps });
                say(said);
            }
            Mode::Off | Mode::Observe => {}
        }
        self.intervals.sort_unstable();
        let percentile = |p: usize| {
            let rank = (self.intervals.len() * p).div_ceil(100);
            self.intervals
                .get(rank.saturating_sub(1))
                .copied()
                .unwrap_or(0)
                / 1000
        };
        tracing::info!(
            p50_us = percentile(50),
            p95_us = percentile(95),
            p99_us = percentile(99),
            over_40ms = self.intervals.iter().filter(|&&t| t > 40_000_000).count(),
            balanced,
            half,
            between = ?&upscales[1..steps::SIZES.len() - 1],
            "metal frame budget"
        );
        self.intervals.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_size_fits_its_bits() {
        assert_eq!(size_flags(None, false), 0);
        assert_eq!(size_flags(None, true), 1 << 48);
        for (_, [w, h]) in steps::SIZES {
            let f = size_flags(Some([w, h]), false);
            assert_eq!(f >> 48, 0);
            assert_eq!(((f >> 32) as u32 & 255) * 16, w);
            assert_eq!(((f >> 40) as u32 & 255) * 16, h);
            assert_eq!(f as u32, 0);
        }
    }

    #[test]
    fn ignore_startup_cpu_limits_and_mixed_sizes() {
        let mut c = Control::default();
        for _ in 0..4 {
            c.update(120, 120, 0, 40., 24.);
        }
        assert_eq!(c.size(true), (58, false));
        for _ in 0..4 {
            c.update(120, 120, 0, 30., 24.);
        }
        for _ in 0..4 {
            c.update(120, 119, 1, 40., 24.);
        }
        for _ in 0..4 {
            c.update(150, 150, 0, 34., 30.);
        }
        assert_eq!(c.size(false), (58, false));
    }

    #[test]
    fn waits_for_matching_passes_and_allocator() {
        let mut c = Control::default();
        c.size(true);
        for _ in 0..3 {
            c.update(125, 125, 0, 39., 25.);
            c.update(125, 0, 0, 39., 25.);
            c.update(125, 125, 0, 28., 25.);
            assert_eq!(c.size(false), (58, false));
        }
        c.update(125, 125, 0, 39., 25.);
        c.update(125, 125, 0, 39., 25.);
        assert_eq!(c.size(false), (58, true));
        assert_eq!(c.size(false), (58, false));
        assert_eq!(c.size(true), (50, false));
        for _ in 0..6 {
            c.update(150, 150, 0, 20., 30.);
        }
        for _ in 0..5 {
            c.update(150, 0, 150, 20., 30.);
        }
        assert_eq!(c.size(false), (50, false));
        c.update(150, 0, 150, 20., 30.);
        assert_eq!(c.size(false), (50, true));
        assert_eq!(c.size(true), (58, false));
    }
}
