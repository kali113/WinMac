//! mac: `WINMAC_METAL_SHADOW_WATCH=1` (off unless set; with `WINMAC_METAL_SHADOW_REFRESH=spans` or `shown`): a big shadow
//! typed view whose memory nothing wrote is read once a frame in place of before every submission.
//!
//! The refresh reads title memory into a buffer and compares it with the shadow, 17 times a frame in the city: 0.28 to
//! 0.29 MiB each time in every log, whether 7 shadows are shown or 38, and hardly ever a changed byte. So nearly all
//! of it is one table that never changes, some 5 MiB a frame copied and then compared on the submitting thread.
//!
//! Here a shadow of at least [`LEAST`] bytes is given a write watch ([`crate::watch`], as a texture's memory is), and a
//! refresh leaves it out when nothing was seen to write it since it was last read. The watch does not see all writers: a
//! shader that writes the memory through a buffer view says nothing on this path. So the watch is only believed after it
//! agreed with the bytes in [`PROOF`] frames, the bytes are still compared once a frame, and a shadow that changed while
//! its watch said nothing is read before every submission from then on, as without the switch ([`Trust`]). One the title
//! keeps writing is let go too: each guarded block costs a write fault.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::watch::Tracked;

/// `WINMAC_METAL_SHADOW_WATCH=1`.
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_METAL_SHADOW_WATCH");
        if on {
            tracing::info!("WINMAC_METAL_SHADOW_WATCH=1: big shadow typed views nothing wrote are read once a frame, not before each submission");
        }
        on
    })
}

/// The bytes a shadow has at least to be watched: one guarded block. Smaller ones cost next to nothing to read.
pub(super) const LEAST: usize = 64 << 10;
/// The frames in a row in which a shadow's bytes must be found as its quiet watch said before it is believed.
const PROOF: u32 = 16;
/// The refreshes that may find a watch hit, since the shadow was last believed, before the watch is let go.
const NOISY: u32 = 8;

/// How far a shadow's watch is believed.
#[derive(Debug, Default, PartialEq, Eq)]
struct Trust {
    /// Frames in a row that found the bytes as the quiet watch said.
    quiet: u32,
    /// Refreshes that found the watch hit since `quiet` was last [`PROOF`].
    noisy: u32,
    /// The frame the bytes were last compared in.
    read_in: Option<u64>,
    /// The watch is of no use here: every refresh reads.
    over: bool,
}

impl Trust {
    /// Whether a refresh in frame `frame` may leave the shadow out; `quiet`: its watch saw no write since it was read.
    fn skips(&self, quiet: bool, frame: u64) -> bool {
        quiet && !self.over && self.quiet >= PROOF && self.read_in == Some(frame)
    }

    /// A refresh in frame `frame` read the bytes: whether the watch had been quiet, and whether they had changed.
    fn read(&mut self, quiet: bool, changed: bool, frame: u64) {
        if quiet && changed {
            // Written where the watch does not see it.
            self.over = true;
        } else if quiet {
            if self.read_in != Some(frame) {
                self.quiet = (self.quiet + 1).min(PROOF);
                if self.quiet == PROOF {
                    self.noisy = 0;
                }
            }
        } else {
            self.quiet = 0;
            self.noisy += 1;
            self.over |= self.noisy > NOISY;
        }
        self.read_in = Some(frame);
    }
}

/// A shadow with a watch: what [`super::ShadowTyped::source`] says of it, and what is known of its writers.
pub(super) struct Watched {
    pub(super) item: super::ShadowSource,
    trust: Trust,
    tracked: Option<Tracked>,
}

static WATCHED: AtomicUsize = AtomicUsize::new(0);
static LET_GO: AtomicU64 = AtomicU64::new(0);
static LEFT_OUT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

impl Watched {
    fn new(item: super::ShadowSource) -> Self {
        Self { item, trust: Trust::default(), tracked: None }
    }

    /// Before a refresh in frame `frame` reads the shadow: `None` where it may be left out, else whether its watch was
    /// quiet. The memory is guarded from here on, so a write while it is read is found by the next refresh.
    pub(super) fn before(&mut self, frame: u64) -> Option<bool> {
        if self.trust.over {
            return Some(false);
        }
        let (at, len) = (self.item.0 as usize, self.item.1);
        if self.tracked.is_none() {
            // As a texture's: memory that is not the runtime's, or not all of it, has no watch.
            self.tracked = crate::watch::track(at, len, true).filter(|t| t.bit().is_some() && t.untracked(at, at + len).is_empty());
            self.trust.over = self.tracked.is_none();
        }
        let Some(tracked) = &self.tracked else { return Some(false) };
        let quiet = tracked.clean();
        if self.trust.skips(quiet, frame) {
            LEFT_OUT[0].fetch_add(1, Ordering::Relaxed);
            LEFT_OUT[1].fetch_add(len as u64, Ordering::Relaxed);
            return None;
        }
        if !quiet {
            tracked.take(at, at + len);
        }
        Some(quiet)
    }

    /// The refresh in frame `frame` read the shadow, whose watch had been `quiet`: whether it had `changed`.
    pub(super) fn after(&mut self, quiet: bool, changed: bool, frame: u64) {
        if self.trust.over {
            return;
        }
        self.trust.read(quiet, changed, frame);
        if self.trust.over {
            LET_GO.fetch_add(1, Ordering::Relaxed);
            self.tracked = None;
        }
    }

    /// The refresh in frame `frame` could not read the shadow: the next one tries again, with a new watch.
    pub(super) fn failed(&mut self, frame: u64) {
        self.after(false, false, frame);
        self.tracked = None;
    }
}

/// Takes the shadows worth watching out of `items`, a plan's, into `watched`: those there already stay as they are, and
/// those no longer in the plan go.
pub(super) fn sort_out(items: &mut Vec<super::ShadowSource>, watched: &mut Vec<Watched>) {
    let mut old = std::mem::take(watched);
    items.retain(|item| {
        if item.1 < LEAST {
            return true;
        }
        watched.push(match old.iter().position(|w| w.item == *item) {
            Some(at) => old.swap_remove(at),
            None => Watched::new(*item),
        });
        false
    });
    WATCHED.store(watched.len(), Ordering::Relaxed);
}

/// The line with the frame summary.
pub(super) fn log(frames: f64) {
    if !on() {
        return;
    }
    let [reads, bytes] = std::array::from_fn(|i| LEFT_OUT[i].swap(0, Ordering::Relaxed) as f64 / frames.max(1.0));
    tracing::info!(
        "metal shadow watch: {} big shadows; a frame: {reads:.1} reads of {:.2} MiB left out as nothing wrote them; watches let go since the start {}",
        WATCHED.load(Ordering::Relaxed),
        bytes / 1048576.0,
        LET_GO.load(Ordering::Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Refreshes `n` frames from `*frame` on, `times` each, with a quiet watch: how many were left out.
    fn quiet(t: &mut Trust, frame: &mut u64, n: u64, times: u32) -> u32 {
        let mut left_out = 0;
        for _ in 0..n {
            *frame += 1;
            for _ in 0..times {
                if t.skips(true, *frame) {
                    left_out += 1;
                } else {
                    t.read(true, false, *frame);
                }
            }
        }
        left_out
    }

    #[test]
    fn a_quiet_watch_is_believed_after_its_proof_and_checked_each_frame() {
        let (mut t, mut frame) = (Trust::default(), 0);
        t.read(false, false, frame);
        assert_eq!(quiet(&mut t, &mut frame, u64::from(PROOF) - 1, 17), 0, "not believed yet, however often a frame asks");
        assert_eq!(quiet(&mut t, &mut frame, 1, 17), 16, "believed from the frame that completes the proof on");
        assert_eq!(quiet(&mut t, &mut frame, 10, 17), 160, "the first refresh of each frame still reads");
        assert!(!t.skips(false, frame), "a write that was seen is read");
        t.read(false, true, frame);
        assert_eq!(quiet(&mut t, &mut frame, u64::from(PROOF) - 1, 17), 0, "and asks for a proof again");
    }

    #[test]
    fn a_write_the_watch_did_not_see_ends_it() {
        let (mut t, mut frame) = (Trust::default(), 0);
        quiet(&mut t, &mut frame, 40, 3);
        assert!(t.skips(true, frame));
        t.read(true, true, frame + 1);
        assert!(t.over);
        assert!(!t.skips(true, frame + 1));
        t.read(true, false, frame + 1);
        assert_eq!(quiet(&mut t, &mut frame, 100, 3), 0, "for good");
    }

    #[test]
    fn a_shadow_the_title_keeps_writing_loses_its_watch() {
        let mut t = Trust::default();
        for frame in 0..u64::from(NOISY) {
            t.read(false, true, frame);
            assert!(!t.over);
        }
        t.read(false, true, 99);
        assert!(t.over);
        // One written now and then keeps it: each proof starts the count again.
        let (mut t, mut frame) = (Trust::default(), 0);
        for _ in 0..50 {
            t.read(false, true, frame);
            quiet(&mut t, &mut frame, u64::from(PROOF) + 4, 2);
        }
        assert!(!t.over);
    }

    /// Two copies of the same memory over thousands of refreshes while it is written now and then, one read every time
    /// and one as its watch says: always the same bytes.
    #[test]
    fn a_watched_shadow_holds_what_reading_every_time_gives() {
        const PAGES: usize = 3;
        let base = crate::watch::tests::pool(PAGES + 1);
        // Starts and ends inside a block, and next to memory written all the time.
        let (at, len) = (base + 0x1800, (PAGES << 16) - 0x2000);
        // SAFETY: committed memory of ours, written by this thread only.
        let title = |k: usize| unsafe { &*((at + k) as *const std::sync::atomic::AtomicU8) };
        let (mut always, mut watched) = (vec![0u8; len], vec![0u8; len]);
        let mut w = Watched::new((at as u64, len, watched.as_mut_ptr() as usize, None));
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut below = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) % n
        };
        let (mut left_out, mut writes) = (0, 0);
        for refresh in 0..6000u64 {
            let frame = refresh / 6;
            if below(400) == 0 {
                title(below(len as u64) as usize).store(below(255) as u8 + 1, Ordering::Relaxed);
                writes += 1;
            }
            let mut now = vec![0u8; len];
            assert!(crate::host::read_into(at as *const u8, &mut now));
            super::super::copy_if_changed(&now, &mut always, None);
            match w.before(frame) {
                None => left_out += 1,
                Some(quiet) => {
                    let changed = super::super::copy_if_changed(&now, &mut watched, None);
                    w.after(quiet, changed, frame);
                }
            }
            assert!(always == watched, "refresh {refresh}");
        }
        assert!(writes > 5);
        assert!(!w.trust.over);
        assert!(left_out > 1500, "{left_out} of 6000 reads left out");
        // A read that failed is tried again by the next refresh, not only in the next frame.
        let believed = |w: &mut Watched, from: u64| {
            for frame in from..from + 2 * u64::from(PROOF) {
                if let Some(quiet) = w.before(frame) {
                    w.after(quiet, false, frame);
                }
            }
            assert_eq!(w.before(from + 2 * u64::from(PROOF) - 1), None);
        };
        believed(&mut w, 1500);
        assert_eq!(w.before(1600), Some(true));
        w.failed(1600);
        assert_eq!(w.before(1600), Some(false));
        w.after(false, false, 1600);
        // Written where the watch does not see it (a shader's write stands for all such): right again in the next frame,
        // and read every time from then on.
        believed(&mut w, 2000);
        let frame = 2000 + 2 * u64::from(PROOF);
        let quiet = w.before(frame).expect("the first refresh of a frame reads");
        assert!(quiet);
        w.after(quiet, true, frame);
        assert!(w.trust.over && w.tracked.is_none());
        assert_eq!(w.before(frame), Some(false));
        drop(w);
        crate::watch::tests::free(base);
    }

    #[test]
    fn a_plan_made_again_keeps_the_watches_of_the_shadows_still_in_it() {
        let item = |at: u64, len: usize| (at, len, 0x1000 + at as usize, None);
        let (big, other, small) = (item(0x10_0000, LEAST), item(0x90_0000, 3 * LEAST), item(0x50_0000, LEAST - 1));
        let mut watched = Vec::new();
        let mut items = vec![big, small, other];
        sort_out(&mut items, &mut watched);
        assert_eq!(items, [small]);
        assert_eq!(watched.iter().map(|w| w.item).collect::<Vec<_>>(), [big, other]);
        watched[1].trust.quiet = 7;
        let mut items = vec![other, small];
        sort_out(&mut items, &mut watched);
        assert_eq!(items, [small]);
        assert_eq!(watched.len(), 1);
        assert_eq!((watched[0].item, watched[0].trust.quiet), (other, 7));
    }
}
