//! `WINMAC_FRAME_BUDGET=steps`: which of five render sizes the title should draw at, and when to change.
//!
//! A change makes the title lay out all its render targets again, which is one long frame (about 0.25 s,
//! docs/metal-frame-budget.md). So the aim is few changes, each to the size that fits, at a moment where a
//! long frame shows least:
//!
//! - **Which size.** The GPU time of another size is estimated from the time now: a share of a frame grows
//!   with the pixels, the rest does not. The share starts at [`SHARE`] and is measured at every change. From
//!   too slow the estimate names the largest size that fits, in one change.
//! - **When.** Down after ten seconds over the budget, up after thirty with room. A change then waits for a
//!   cut of the camera or a pause in the upscales (a menu, a loading screen), a decrease for
//!   [`WAIT_DOWN`] at most, an increase, which only sharpens, for [`WAIT_UP`].
//! - **No flapping.** An increase that had to be taken back makes the next one wait twice as long.
//! - **No change for nothing.** On some Macs and in some scenes a smaller picture does not shorten the frame.
//!   When two reports after a decrease show that, the larger size comes back at the next good moment and is
//!   left alone for [`USELESS_FOR`].
//!
//! Plain arithmetic on what it is given, time included, so the tests run everywhere.

/// The render sizes at 1920x1080 output, largest first: the percentage and what the size hook makes of it
/// (`apps/winmac` `hooks::scaled_side`, `scaled_height`; a test there compares them).
pub const SIZES: [(i32, [u32; 2]); 5] =
    [(58, [1120, 624]), (56, [1072, 608]), (54, [1040, 592]), (52, [992, 560]), (50, [960, 544])];

/// [`SIZES`]' render sizes alone.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) static RENDERS: [[u32; 2]; SIZES.len()] = {
    let mut sizes = [[0; 2]; SIZES.len()];
    let mut i = 0;
    while i < SIZES.len() {
        sizes[i] = SIZES[i].1;
        i += 1;
    }
    sizes
};

/// GPU time a rendered frame at 30 fps has, milliseconds.
const BUDGET: f64 = 1000.0 / 30.0;
/// What a decrease aims at, and the most an increase may be estimated to take.
const AIM_DOWN: f64 = 32.0;
const AIM_UP: f64 = 28.5;
/// The share of the GPU time that grows with the pixels until a change has shown it. Fixed and adaptive runs
/// in docs/metal-frame-budget.md differ by 1.6 to 4.4 ms of 36 for 25% fewer pixels: 0.18 to 0.49. Players
/// saw from 0 to 0.4.
const SHARE: f64 = 0.33;
/// A decrease that would save less than this is not worth its long frame.
const LEAST_GAIN: f64 = 0.7;
/// Reports (five seconds each) in a row before a decrease, and before an increase at first and at most.
const DOWN_AFTER: u32 = 2;
const UP_AFTER: u32 = 6;
const UP_AFTER_MOST: u32 = 48;
/// The longest wait for a good moment, seconds.
const WAIT_DOWN: f64 = 10.0;
const WAIT_UP: f64 = 120.0;
/// Seconds a change waits in any case: the new size's upscaler is made meanwhile (0.5 to 1 s).
const WAIT_LEAST: f64 = 1.5;
/// Seconds without an upscale that count as a pause.
const PAUSE: f64 = 0.4;
/// A decrease this many seconds after an increase takes it back; one this long after says it was right.
const TAKEN_BACK: f64 = 120.0;
/// A change's effect is read from the first two reports after it, both within this many seconds.
const READ_WITHIN: f64 = 25.0;
/// Seconds without another decrease after one that did not shorten the frame.
const USELESS_FOR: f64 = 900.0;

fn pixels(size: usize) -> f64 {
    let [w, h] = SIZES[size].1;
    f64::from(w) * f64::from(h)
}

/// The entry of [`SIZES`] a render size is.
pub(super) fn index_of(size: [u32; 2]) -> Option<usize> {
    SIZES.iter().position(|s| s.1 == size)
}

/// One five-second report.
#[derive(Clone, Copy)]
pub(super) struct Report {
    pub(super) frames: u32,
    /// Upscales in it by render size, in the order of [`SIZES`].
    pub(super) upscales: [u32; SIZES.len()],
    pub(super) gpu_ms: f64,
    pub(super) fps: f64,
}

/// A change that waits for its moment.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Waiting {
    to: usize,
    since: f64,
}

/// What a report or an upscale decided, for the log.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Said {
    /// A change to this size waits for a good moment; the GPU time it is estimated to take.
    Waits(usize, f64),
    /// The change that waited is no longer wanted.
    Dropped(usize),
    /// The smaller size did not shorten the frame (GPU time before and after): the one before it comes back.
    Useless(usize, f64, f64),
    /// The change is asked of the title now, and whether at a cut or a pause.
    Now(usize, bool),
}

/// A change made, until its effect has been read.
#[derive(Clone, Copy)]
struct Changed {
    when: f64,
    from: usize,
    /// The GPU time before it, and that of the first report after it.
    before: f64,
    first: Option<f64>,
}

pub(super) struct Steps {
    /// What the title's targets are laid out for; `None` before their first layout.
    allocated: Option<usize>,
    target: usize,
    sent: bool,
    waiting: Option<Waiting>,
    over: u32,
    under: u32,
    /// The largest size every report of the `under` run had room for.
    room_for: usize,
    up_after: u32,
    share: f64,
    changed: Option<Changed>,
    /// Until when a decrease is known to be of no use.
    useless_until: f64,
    /// When the last increase was made.
    raised: Option<f64>,
    last_gpu: f64,
    last_upscale: Option<f64>,
}

impl Steps {
    pub(super) const fn new() -> Self {
        Self {
            allocated: None,
            target: 0,
            sent: false,
            waiting: None,
            over: 0,
            under: 0,
            room_for: 0,
            up_after: UP_AFTER,
            share: SHARE,
            changed: None,
            useless_until: 0.0,
            raised: None,
            last_gpu: 0.0,
            last_upscale: None,
        }
    }

    /// The percentage to answer the title's size question with, and whether to ask it for a resize. Only its
    /// target allocator takes a new size: what the other callers get must agree with the live targets.
    pub(super) fn size(&mut self, allocating: bool) -> (i32, bool) {
        if allocating {
            self.allocated = Some(self.target);
            self.sent = false;
            self.clear();
        }
        let active = self.allocated.unwrap_or(0);
        let request = active != self.target && !self.sent;
        self.sent |= request;
        (SIZES[active].0, request)
    }

    /// The size a change waits for, so that what can be made ahead is (the upscaler's scaler).
    pub(super) fn next(&self) -> Option<[u32; 2]> {
        self.waiting.map(|w| SIZES[w.to].1)
    }

    /// The size the targets are laid out for, while no other is asked for.
    pub(super) fn steady(&self) -> Option<usize> {
        self.allocated.filter(|&a| a == self.target)
    }

    fn clear(&mut self) {
        (self.over, self.under) = (0, 0);
    }

    /// The GPU time a frame of `gpu_ms` at size `from` would take at size `to`.
    fn estimate(&self, gpu_ms: f64, from: usize, to: usize) -> f64 {
        gpu_ms * (1.0 + self.share * (pixels(to) / pixels(from) - 1.0))
    }

    /// Takes the share of the GPU time that follows the pixels from the last change, from the mean of the first
    /// two reports after it. The scene moves on meanwhile, so it only pulls the share half way. `Some`: the
    /// change was a decrease and saved nothing worth its long frame.
    fn measure(&mut self, now: f64, at: usize, gpu_ms: f64) -> Option<Said> {
        let c = self.changed.as_mut()?;
        if now - c.when > READ_WITHIN || c.before <= 0.0 || c.from == at {
            self.changed = None;
            return None;
        }
        let Some(first) = c.first else {
            c.first = Some(gpu_ms);
            return None;
        };
        let Changed { from, before, .. } = *c;
        self.changed = None;
        let after = (first + gpu_ms) / 2.0;
        let share = (after / before - 1.0) / (pixels(at) / pixels(from) - 1.0);
        if share.is_finite() && share <= 1.3 {
            self.share = ((self.share + share.max(0.0)) / 2.0).clamp(0.05, 0.9);
        }
        (at > from && before - after < LEAST_GAIN).then(|| {
            self.useless_until = now + USELESS_FOR;
            self.clear();
            self.waiting = Some(Waiting { to: from, since: now });
            Said::Useless(from, before, after)
        })
    }

    pub(super) fn report(&mut self, now: f64, r: Report) -> Option<Said> {
        let at = self.target;
        let others: u32 = r.upscales.iter().enumerate().filter(|&(i, _)| i != at).map(|(_, n)| n).sum();
        // A loading screen, a change inside the report, or a frame drawn some other way: it says nothing.
        if self.allocated != Some(at) || r.frames < 30 || others != 0 || r.upscales[at].abs_diff(r.frames) > 3 || r.gpu_ms <= 0.0 {
            self.clear();
            return None;
        }
        if let Some(said) = self.measure(now, at, r.gpu_ms) {
            return Some(said);
        }
        self.last_gpu = r.gpu_ms;
        if self.raised.is_some_and(|t| now - t > TAKEN_BACK) {
            self.raised = None;
            self.up_after = UP_AFTER;
        }

        let useless = now < self.useless_until;
        let too_slow = r.gpu_ms > BUDGET && r.fps < 29.9 && !useless;
        self.over = if too_slow { self.over + 1 } else { 0 };
        let room = (0..at).find(|&to| r.fps >= 29.9 && self.estimate(r.gpu_ms, at, to) <= AIM_UP);
        match room {
            Some(to) => {
                self.room_for = if self.under == 0 { to } else { self.room_for.max(to) };
                self.under += 1;
            }
            None => self.under = 0,
        }

        if let Some(w) = self.waiting {
            let still = if w.to > at { r.gpu_ms > AIM_DOWN } else { room.is_some() || useless };
            if !still {
                self.waiting = None;
                self.clear();
                return Some(Said::Dropped(w.to));
            }
            return None;
        }
        let to = if self.over >= DOWN_AFTER && at + 1 < SIZES.len() {
            let fits = (at + 1..SIZES.len()).find(|&to| self.estimate(r.gpu_ms, at, to) <= AIM_DOWN);
            let to = fits.unwrap_or(SIZES.len() - 1);
            if r.gpu_ms - self.estimate(r.gpu_ms, at, to) < LEAST_GAIN {
                return None;
            }
            to
        } else if self.under >= self.up_after {
            self.room_for
        } else {
            return None;
        };
        self.clear();
        self.waiting = Some(Waiting { to, since: now });
        Some(Said::Waits(to, self.estimate(r.gpu_ms, at, to)))
    }

    /// One upscale; `cut`: the title says its history is of no use (a cut of the camera).
    pub(super) fn upscale(&mut self, now: f64, cut: bool) -> Option<Said> {
        let paused = self.last_upscale.replace(now).is_some_and(|last| now - last >= PAUSE);
        let w = self.waiting?;
        let quiet = (cut || paused) && now - w.since >= WAIT_LEAST;
        let most = if w.to > self.target { WAIT_DOWN } else { WAIT_UP };
        if !quiet && now - w.since < most {
            return None;
        }
        self.waiting = None;
        self.go(now, w.to);
        Some(Said::Now(w.to, quiet))
    }

    fn go(&mut self, now: f64, to: usize) {
        let from = self.target;
        if to < from {
            self.raised = Some(now);
        } else if self.raised.take().is_some_and(|t| now - t <= TAKEN_BACK) {
            self.up_after = (self.up_after * 2).min(UP_AFTER_MOST);
        }
        self.changed = Some(Changed { when: now, from, before: self.last_gpu, first: None });
        self.target = to;
        self.clear();
    }

    /// The next size round, whatever the load (`WINMAC_FRAME_BUDGET_TOGGLE`), once the last change is in.
    pub(super) fn force(&mut self) -> Option<usize> {
        if self.allocated != Some(self.target) {
            return None;
        }
        self.waiting = None;
        self.target = (self.target + 1) % SIZES.len();
        self.clear();
        Some(self.target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The title as the controller sees it: a scene whose full-size GPU time follows `scene`, `share` of it with
    /// the pixels, capped at 30 fps. The title takes a size a tenth of a second after it is asked for.
    struct Title {
        steps: Steps,
        now: f64,
        share: f64,
        changes: Vec<(f64, usize)>,
        slow_reports: u32,
        reports: u32,
    }

    impl Title {
        fn new(share: f64) -> Self {
            let mut steps = Steps::new();
            assert_eq!(steps.size(true), (58, false));
            Self { steps, now: 0.0, share, changes: Vec::new(), slow_reports: 0, reports: 0 }
        }

        fn run(&mut self, seconds: f64, scene: impl Fn(f64) -> f64, cut: impl Fn(f64) -> bool) {
            let end = self.now + seconds;
            while self.now < end {
                let (mut spent, mut gpu, mut frames, mut upscales) = (0.0, 0.0, 0u32, [0u32; SIZES.len()]);
                while spent < 5.0 {
                    let at = self.steps.allocated.unwrap();
                    let ms = scene(self.now) * (1.0 + self.share * (pixels(at) / pixels(0) - 1.0));
                    let mut frame = (ms / 1000.0).max(1.0 / 30.0);
                    let _ = self.steps.upscale(self.now, cut(self.now));
                    if self.steps.size(false).1 {
                        self.steps.size(true);
                        self.changes.push((self.now, self.steps.target));
                        frame += 0.25;
                    }
                    upscales[at] += 1;
                    frames += 1;
                    gpu += ms;
                    spent += frame;
                    self.now += frame;
                }
                let report = Report { frames, upscales, gpu_ms: gpu / f64::from(frames), fps: f64::from(frames) / spent };
                self.reports += 1;
                self.slow_reports += u32::from(report.fps < 29.0);
                self.steps.report(self.now, report);
            }
        }
    }

    fn report(at: usize, gpu_ms: f64, fps: f64) -> Report {
        let mut upscales = [0; SIZES.len()];
        upscales[at] = 150;
        Report { frames: 150, upscales, gpu_ms, fps }
    }

    #[test]
    fn a_heavy_scene_takes_one_change_to_the_size_that_fits() {
        // A little too heavy: one of the middle sizes, not the smallest. Much too heavy: the smallest at once.
        for (ms, share, to) in [(33.8, 0.4, 3), (34.8, 0.4, 4), (40.0, 0.4, 4)] {
            let mut t = Title::new(share);
            t.run(300.0, |_| ms, |_| false);
            assert_eq!(t.changes.len(), 1, "{ms} ms: {:?}", t.changes);
            assert_eq!(t.changes[0].1, to, "{ms} ms");
            assert!(t.changes[0].0 < 10.5 + WAIT_DOWN + 1.0);
        }
    }

    #[test]
    fn a_light_scene_is_left_alone_and_so_is_one_held_up_elsewhere() {
        let mut t = Title::new(0.4);
        t.run(300.0, |_| 30.0, |_| false);
        assert!(t.changes.is_empty());
        // The GPU has time, the frame rate is low: the processor's doing.
        let mut s = Steps::new();
        s.size(true);
        for i in 0..20 {
            assert_eq!(s.report(f64::from(i) * 5.0, report(0, 25.0, 24.0)), None);
        }
        // Above the budget, but at 30 fps.
        for i in 20..40 {
            assert_eq!(s.report(f64::from(i) * 5.0, report(0, 34.0, 30.0)), None);
        }
    }

    #[test]
    fn a_scene_that_eases_gets_its_size_back_once() {
        let mut t = Title::new(0.4);
        t.run(60.0, |_| 40.0, |_| false);
        assert_eq!(t.steps.target, 4);
        t.run(300.0, |_| 22.0, |_| false);
        assert_eq!(t.steps.target, 0);
        assert_eq!(t.changes.len(), 2, "{:?}", t.changes);
    }

    #[test]
    fn a_change_waits_for_a_cut_or_a_pause() {
        let mut s = Steps::new();
        s.size(true);
        assert_eq!(s.report(5.0, report(0, 40.0, 25.0)), None);
        assert!(matches!(s.report(10.0, report(0, 40.0, 25.0)), Some(Said::Waits(4, ms)) if ms < 40.0));
        assert_eq!(s.next(), Some([960, 544]));
        assert_eq!(s.upscale(10.1, false), None);
        assert_eq!(s.upscale(10.2, false), None);
        assert_eq!(s.size(false), (58, false));
        // Too early: the size's upscaler is still being made.
        assert_eq!(s.upscale(10.3, true), None);
        assert_eq!(s.upscale(10.0 + WAIT_LEAST, true), Some(Said::Now(4, true)));
        assert_eq!(s.next(), None);
        // The title is asked once; only its allocator takes the size.
        assert_eq!(s.size(false), (58, true));
        assert_eq!(s.size(false), (58, false));
        assert_eq!(s.size(true), (50, false));

        // A pause does as well as a cut, and without either a decrease comes after its longest wait.
        let armed = || {
            let mut s = Steps::new();
            s.size(true);
            s.report(5.0, report(0, 40.0, 25.0));
            s.report(10.0, report(0, 40.0, 25.0));
            assert_eq!(s.upscale(10.0, false), None);
            s
        };
        assert_eq!(armed().upscale(10.0 + PAUSE, false), None);
        assert_eq!(armed().upscale(10.0 + WAIT_LEAST, false), Some(Said::Now(4, true)));
        let mut s = armed();
        let frames = |from: f64, to: f64| (1..).map(move |i| from + f64::from(i) / 30.0).take_while(move |&t| t < to);
        for t in frames(10.0, 10.0 + WAIT_DOWN) {
            assert_eq!(s.upscale(t, false), None);
        }
        assert_eq!(s.upscale(10.0 + WAIT_DOWN, false), Some(Said::Now(4, false)));
    }

    #[test]
    fn a_change_no_longer_wanted_is_dropped() {
        let mut s = Steps::new();
        s.size(true);
        s.report(5.0, report(0, 40.0, 25.0));
        s.report(10.0, report(0, 40.0, 25.0));
        assert_eq!(s.report(15.0, report(0, 28.0, 30.0)), Some(Said::Dropped(4)));
        assert_eq!(s.upscale(15.1, true), None);
        assert_eq!(s.size(false), (58, false));
    }

    #[test]
    fn mixed_reports_and_loading_screens_say_nothing() {
        let mut s = Steps::new();
        // Before the first layout.
        for i in 0..4 {
            assert_eq!(s.report(f64::from(i) * 5.0, report(0, 40.0, 25.0)), None);
        }
        s.size(true);
        let mut mixed = report(0, 40.0, 25.0);
        mixed.upscales[4] = 1;
        let loading = Report { upscales: [20, 0, 0, 0, 0], ..report(0, 40.0, 25.0) };
        for other in [mixed, loading, Report { frames: 20, ..report(0, 40.0, 25.0) }] {
            s.report(20.0, report(0, 40.0, 25.0));
            assert_eq!(s.report(25.0, other), None);
            assert_eq!(s.report(30.0, report(0, 40.0, 25.0)), None, "the run starts again");
            s.report(35.0, other);
        }
    }

    #[test]
    fn a_load_that_swings_does_not_make_the_size_swing() {
        // Half a minute light, half a minute heavy, for forty minutes.
        for share in [0.2, 0.33, 0.5] {
            let mut t = Title::new(share);
            t.run(2400.0, |now| if (now / 30.0) as u64 % 2 == 0 { 26.0 } else { 37.0 }, |_| false);
            assert!(t.changes.len() <= 3, "{share}: {:?}", t.changes);
        }
        // Two minutes each: worth following, but less and less often when it keeps being taken back.
        let mut t = Title::new(0.33);
        t.run(2400.0, |now| if (now / 100.0) as u64 % 2 == 0 { 22.0 } else { 37.0 }, |_| false);
        let gaps: Vec<f64> = t.changes.windows(2).map(|w| w[1].0 - w[0].0).collect();
        assert!(gaps.iter().all(|&g| g > 20.0), "{:?}", t.changes);
        assert!(t.changes.len() <= 12, "{:?}", t.changes);
    }

    #[test]
    fn it_learns_how_much_of_a_frame_follows_the_pixels() {
        for share in [0.15, 0.6] {
            let mut t = Title::new(share);
            for _ in 0..4 {
                t.run(150.0, |_| 40.0, |_| false);
                t.run(400.0, |_| 20.0, |_| false);
            }
            assert!((t.steps.share - share).abs() < 0.08, "{share}: {}", t.steps.share);
        }
    }

    #[test]
    fn a_smaller_picture_that_saves_nothing_is_given_back_and_left_alone() {
        // Heavy for something the pixels have no part in.
        let mut t = Title::new(0.0);
        t.run(USELESS_FOR, |_| 40.0, |_| false);
        assert_eq!(t.changes.iter().map(|c| c.1).collect::<Vec<_>>(), [4, 0], "{:?}", t.changes);
        // Tried again much later, and given back again.
        t.run(3.0 * USELESS_FOR, |_| 40.0, |_| false);
        assert_eq!(t.steps.allocated, Some(0));
        assert!(t.changes.len() <= 8, "{:?}", t.changes);
    }

    #[test]
    fn a_little_too_heavy_with_nothing_to_gain_stays() {
        let mut s = Steps::new();
        s.size(true);
        s.share = 0.1;
        s.target = 3;
        s.size(true);
        for i in 0..10 {
            assert_eq!(s.report(f64::from(i) * 5.0, report(3, 34.0, 29.0)), None);
        }
    }

    #[test]
    fn the_forced_round_visits_every_size_once_each_is_in() {
        let mut s = Steps::new();
        assert_eq!(s.force(), None);
        s.size(true);
        for want in [1, 2, 3, 4, 0, 1] {
            assert_eq!(s.force(), Some(want));
            assert_eq!((s.force(), s.steady()), (None, None));
            assert!(s.size(false).1);
            assert_eq!(s.size(true), (SIZES[want].0, false));
            assert_eq!(s.steady(), Some(want));
        }
    }

    #[test]
    fn sizes_fall_and_keep_the_grid() {
        for pair in [0, 1, 2, 3] {
            assert!(pixels(pair) > pixels(pair + 1));
        }
        for (i, (_, [w, h])) in SIZES.iter().enumerate() {
            assert!(w % 16 == 0 && h % 16 == 0 && h % 64 != 0);
            assert_eq!(index_of([*w, *h]), Some(i));
        }
        assert_eq!(index_of([1280, 720]), None);
    }
}
