//! mac: texture memory nothing has asked for in a while goes back
//! (`WINMAC_IDLE_TEXTURE_MEMORY=<seconds>`, off unless set).
//!
//! Three things keep texture bytes after their last use, each up to a limit
//! of its own and with no regard to time: the storage queue's cache of
//! unpacked reads (`winmac_hle` `dscache`), the staging chunks uploads went
//! through, and the Metal textures no heap slot names. In a session standing
//! still they hold what the last drive left there. With the switch, what has
//! not been used for that many seconds is let go, a little at a time. All
//! three only save work that can be done again: a read is unpacked again, a
//! chunk or a texture made again.
//!
//! Nothing here has a thread or a timer: the texture eviction pass
//! (`crate::metal::texture::evict_unused`, every 15 frames) calls [`tick`],
//! and one call in a while does something. The time is kept as frames, by a
//! few samples of which frame was current when, so that the stamps the
//! chunks and textures already carry answer for it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// The switch.
pub const SWITCH: &str = "WINMAC_IDLE_TEXTURE_MEMORY";

/// The seconds of the switch's value: none when unset, 0 or not a number;
/// at least 5 (shorter would throw away what a turn of the camera asks for
/// again), at most an hour.
fn rule(value: Option<&str>) -> Option<u32> {
    match value?.trim().parse::<u32>() {
        Ok(0) | Err(_) => None,
        Ok(n) => Some(n.clamp(5, 3600)),
    }
}

/// How long something stays unused before it goes, in seconds; none: off.
pub fn after() -> Option<u32> {
    static AFTER: OnceLock<Option<u32>> = OnceLock::new();
    *AFTER.get_or_init(|| {
        let after = rule(std::env::var(SWITCH).ok().as_deref());
        if let Some(seconds) = after {
            tracing::info!("{SWITCH}={seconds}: texture memory unused for {seconds} s goes back");
        }
        after
    })
}

/// Seconds since the first call: the clock of the stamps.
pub fn now() -> u32 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs() as u32
}

/// Which frame was current at a few times, at most [`SAMPLES`] of them over
/// the time the switch asks for.
#[derive(Default)]
struct Clock(VecDeque<(u32, u64)>);

/// Samples over the switch's time.
const SAMPLES: u32 = 12;

impl Clock {
    /// Notes `frame` at `now`, and answers the newest frame at least `after`
    /// seconds old: what was last used at or before it is idle. None while
    /// no sample is that old.
    fn at(&mut self, now: u32, frame: u64, after: u32) -> Option<u64> {
        let apart = (after / SAMPLES).max(1);
        if self.0.back().is_none_or(|&(t, _)| now >= t.saturating_add(apart)) {
            self.0.push_back((now, frame));
        }
        // The first sample stays the newest that is old enough.
        while self.0.get(1).is_some_and(|&(t, _)| now.saturating_sub(t) >= after) {
            self.0.pop_front();
        }
        self.0.front().filter(|&&(t, _)| now.saturating_sub(t) >= after).map(|&(_, f)| f)
    }
}

/// Lets go of idle entries of a cache in another crate: given the seconds,
/// answers the bytes that went. A call is short.
pub type Sweep = fn(u32) -> u64;
static SWEEP: OnceLock<Sweep> = OnceLock::new();

/// The storage queue's cache registers its sweep when it is first used.
pub fn register(sweep: Sweep) {
    let _ = SWEEP.set(sweep);
}

/// What went back since the start: the cache's bytes, staging chunks and
/// their bytes, textures and their bytes.
static GONE: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
pub(crate) const CACHE_BYTES: usize = 0;
pub(crate) const CHUNKS: usize = 1;
pub(crate) const CHUNK_BYTES: usize = 2;
pub(crate) const TEXTURES: usize = 3;
pub(crate) const TEXTURE_BYTES: usize = 4;

pub(crate) fn add(what: usize, n: u64) {
    if n != 0 {
        GONE[what].fetch_add(n, Relaxed);
    }
}

/// The eviction pass at `frame`: the cache's sweep, the line, and the frame
/// at or before which a last use is idle. None: off, or too early to say.
pub(crate) fn tick(frame: u64) -> Option<u64> {
    let after = after()?;
    static CLOCK: Mutex<Clock> = Mutex::new(Clock(VecDeque::new()));
    let now = now();
    let cutoff = CLOCK.lock().unwrap_or_else(|e| e.into_inner()).at(now, frame, after);
    if let Some(sweep) = SWEEP.get() {
        add(CACHE_BYTES, sweep(after));
    }
    say(now);
    cutoff
}

/// Once a minute at most, and only when more went back since the last line.
fn say(now: u32) {
    static SAID: Mutex<(u32, [u64; 5])> = Mutex::new((0, [0; 5]));
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if now.saturating_sub(said.0) < 60 {
        return;
    }
    let gone: [u64; 5] = std::array::from_fn(|i| GONE[i].load(Relaxed));
    if gone == said.1 {
        return;
    }
    *said = (now, gone);
    drop(said);
    let mb = |b: u64| b as f64 / 1_048_576.0;
    tracing::info!(
        "idle texture memory ({SWITCH}), given back since the start: {:.1} MiB of unpacked reads, {} staging chunks \
         ({:.1} MiB), {} textures ({:.1} MiB)",
        mb(gone[CACHE_BYTES]),
        gone[CHUNKS],
        mb(gone[CHUNK_BYTES]),
        gone[TEXTURES],
        mb(gone[TEXTURE_BYTES]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_takes_seconds_and_nothing_else() {
        for off in [None, Some(""), Some("0"), Some("off"), Some("-5"), Some("60s")] {
            assert_eq!(rule(off), None, "{off:?}");
        }
        assert_eq!(rule(Some("60")), Some(60));
        assert_eq!(rule(Some(" 90 ")), Some(90));
        assert_eq!(rule(Some("1")), Some(5));
        assert_eq!(rule(Some("999999")), Some(3600));
    }

    #[test]
    fn the_clock_never_calls_a_newer_frame_idle_and_keeps_few_samples() {
        for after in [5u32, 60, 3600] {
            let mut clock = Clock::default();
            // 30 frames a second, looked at twice a second; then a pause of
            // the picture, then on.
            let mut seen: Vec<(u32, u64)> = Vec::new();
            for step in 0..(after * 2 * 4) {
                let now = step / 2;
                let frame = 100 + u64::from(step) * 15;
                seen.push((now, frame));
                let idle = clock.at(now, frame, after);
                assert!(clock.0.len() <= SAMPLES as usize + 3, "{after}: {}", clock.0.len());
                assert_eq!(idle.is_some(), now >= after);
                if let Some(idle) = idle {
                    // Current at least `after` seconds ago...
                    let &(at, _) = seen.iter().find(|s| s.1 >= idle).unwrap();
                    assert!(now - at >= after);
                    // ...and not much longer.
                    assert!(now - at <= after + (after / SAMPLES).max(1) + 1, "{after}: {}", now - at);
                }
            }
            let (now, frame) = *seen.last().unwrap();
            let late = clock.at(now + 10 * after, frame + 1, after).unwrap();
            assert!(late <= frame, "the frame before a pause is idle after it, not the one that ends it");
        }
    }
}
