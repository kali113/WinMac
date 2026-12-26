//! `WINMAC_LAMP_SHADOWS=<least>[/<ms>]` (macOS, off unless set): how many lamps get a new shadow map in a frame follows
//! the GPU's time, between `least` and the title's own limit.
//!
//! The title sorts its lamps by worth in every frame and gives the first 12 (Series S) a new shadow map; by night that
//! limit is full, and everybody in a lamp's reach is drawn into its map again. A lamp that gets none keeps its old map
//! and its shadow fades out over two seconds, so the limit may move while the title runs. Three times a second the mean
//! GPU time of a frame is held against the time a frame has (`ms`; without it the frame-rate limit's): over 92 % of it
//! two lamps less (three when it is over the whole), under 85 % one more. Single frames swing by some 3 ms around the
//! mean, so 30 fps want a mean well under 33.3.
//!
//! Only the place in the title's data and the code that reads it are kept here (docs/asset-policy.md); with another
//! build of the title the bytes differ, and nothing is written.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

/// The function that gives the limit (`movzx eax, byte ptr [rip + d]`; `ret`), its bytes, and where the limit is.
const READS: usize = 0x55b_bfc0;
const BYTES: [u8; 8] = [0x0f, 0xb6, 0x05, 0x2d, 0x19, 0x52, 0x01, 0xc3];
const LIMIT: usize = 0x6ad_d8f4;

/// Frames in one look at the GPU's time.
const LOOK: u32 = 10;

/// The address of the limit; 0: the switch is off, or not this build.
static AT: AtomicUsize = AtomicUsize::new(0);
static STATE: Mutex<Option<Lamps>> = Mutex::new(None);

/// The switch's value: the fewest lamps, and a frame's time in milliseconds where it is given.
fn asked(value: &str) -> Option<(u8, Option<f64>)> {
    let (least, ms) = value.trim().split_once('/').map_or((value.trim(), None), |(l, m)| (l.trim(), Some(m.trim())));
    let least = least.parse::<u8>().ok().filter(|n| (1..=16).contains(n))?;
    match ms {
        None => Some((least, None)),
        Some(ms) => ms.parse::<f64>().ok().filter(|m| (4.0..=200.0).contains(m)).map(|m| (least, Some(m))),
    }
}

/// Before the title runs: looks for the limit in the image mapped at `base`.
///
/// # Safety
/// The title's image is mapped at `base`, whole.
pub unsafe fn find(base: usize) {
    let Ok(value) = std::env::var("WINMAC_LAMP_SHADOWS") else { return };
    if value.trim().is_empty() || value.trim() == "0" {
        return;
    }
    let Some((least, ms)) = asked(&value) else {
        tracing::warn!(value, "WINMAC_LAMP_SHADOWS: not <1 to 16>[/<milliseconds>]; the title's own limit stays");
        return;
    };
    let rate = std::env::var("WINMAC_FRAME_RATE").ok().and_then(|v| v.trim().parse::<f64>().ok()).filter(|r| *r >= 10.0);
    let ms = ms.unwrap_or(1000.0 / rate.unwrap_or(30.0));
    // SAFETY: inside the image (the caller's).
    if unsafe { std::slice::from_raw_parts((base + READS) as *const u8, BYTES.len()) } == BYTES {
        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Lamps::new(least, ms));
        AT.store(base + LIMIT, Ordering::Release);
        tracing::info!(least, ms, "WINMAC_LAMP_SHADOWS: the lamps with new shadows follow the GPU's time");
    } else {
        tracing::warn!("WINMAC_LAMP_SHADOWS: not the build it was written for; the title's own limit stays");
    }
}

/// After a frame's present. `gpu_ns`: the GPU's busy time so far; it may begin anew at 0.
pub(crate) fn frame(gpu_ns: u64) {
    let at = AT.load(Ordering::Acquire);
    if at == 0 {
        return;
    }
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(lamps) = state.as_mut() else { return };
    // SAFETY: a byte of the title's data (`find`), read and written whole; the title's own threads do the same.
    let limit = unsafe { &*(at as *const AtomicU8) };
    if let Some(now) = lamps.frame(gpu_ns, limit.load(Ordering::Relaxed)) {
        limit.store(now, Ordering::Relaxed);
        tracing::info!(lamps = now, of = lamps.own, gpu_ms = format_args!("{:.1}", lamps.ms), "WINMAC_LAMP_SHADOWS");
    }
}

struct Lamps {
    least: u8,
    /// The time a frame has, in milliseconds.
    budget: f64,
    /// The title's own limit, as last seen, and what was written last (0: nothing yet).
    own: u8,
    wrote: u8,
    frames: u32,
    began: u64,
    /// The mean of the last look.
    ms: f64,
}

impl Lamps {
    const fn new(least: u8, budget: f64) -> Self {
        Self { least, budget, own: 0, wrote: 0, frames: 0, began: 0, ms: 0.0 }
    }

    /// One frame more; `held` is the limit in the title's data now. The limit to write, if another one.
    fn frame(&mut self, gpu_ns: u64, held: u8) -> Option<u8> {
        // Another value than the last one written is the title's own (its start, its quality settings).
        if held != self.wrote {
            self.own = held;
            self.wrote = held;
        }
        if gpu_ns < self.began || self.frames == 0 {
            (self.began, self.frames) = (gpu_ns, 1);
            return None;
        }
        self.frames += 1;
        if self.frames <= LOOK {
            return None;
        }
        self.ms = (gpu_ns - self.began) as f64 / 1e6 / f64::from(self.frames - 1);
        (self.began, self.frames) = (gpu_ns, 1);
        let least = self.least.min(self.own);
        let next = if self.ms > self.budget {
            self.wrote.saturating_sub(3).max(least)
        } else if self.ms > 0.92 * self.budget {
            self.wrote.saturating_sub(2).max(least)
        } else if self.ms < 0.85 * self.budget {
            (self.wrote + 1).min(self.own)
        } else {
            self.wrote
        };
        (next != self.wrote).then(|| {
            self.wrote = next;
            next
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `seconds` at 30 frames a second with a GPU time that depends on the limit; the limit at the end.
    fn run(lamps: &mut Lamps, held: &mut u8, clock: &mut u64, seconds: u32, ms: impl Fn(u8) -> f64) -> u8 {
        for _ in 0..seconds * 30 {
            *clock += (ms(*held) * 1e6) as u64;
            if let Some(n) = lamps.frame(*clock, *held) {
                *held = n;
            }
        }
        *held
    }

    #[test]
    fn the_limit_follows_the_load_and_comes_back() {
        let (mut l, mut held, mut clock) = (Lamps::new(3, 1000.0 / 30.0), 12, 0);
        assert_eq!(run(&mut l, &mut held, &mut clock, 5, |_| 26.0), 12, "room to spare: the title's own");
        // By night a lamp costs 0.18 ms: it settles where the time is under 92 % of the frame's, and stays.
        let night = |n: u8| 29.6 + 0.18 * f64::from(n);
        let settled = run(&mut l, &mut held, &mut clock, 10, night);
        assert!((4..=6).contains(&settled) && night(settled) <= 0.92 * 1000.0 / 30.0, "{settled}");
        let again = run(&mut l, &mut held, &mut clock, 10, night);
        assert_eq!(settled, again, "no going back and forth");
        // A fight: the fewest, never under them.
        assert_eq!(run(&mut l, &mut held, &mut clock, 5, |_| 50.0), 3);
        // Calm: all of them again, one at a time.
        assert!(run(&mut l, &mut held, &mut clock, 2, |_| 26.0) < 12);
        assert_eq!(run(&mut l, &mut held, &mut clock, 8, |_| 26.0), 12);
    }

    #[test]
    fn a_new_limit_of_the_titles_own_counts() {
        let (mut l, mut held, mut clock) = (Lamps::new(3, 33.3), 12, 0);
        run(&mut l, &mut held, &mut clock, 3, |_| 40.0);
        assert_eq!(held, 3);
        held = 16; // the player chose a higher shadow quality
        assert_eq!(run(&mut l, &mut held, &mut clock, 3, |_| 25.0), 16);
        held = 2; // less than the least asked for: stays as the title has it
        assert_eq!(run(&mut l, &mut held, &mut clock, 3, |_| 40.0), 2);
    }

    #[test]
    fn a_clock_that_begins_anew_is_no_load() {
        let mut l = Lamps::new(3, 33.3);
        for k in 1..=10u64 {
            assert_eq!(l.frame(k * 26_000_000, 12), None);
        }
        for k in 0..40u64 {
            assert_eq!(l.frame(k * 26_000_000, 12), None, "the report's swap to 0");
        }
    }

    #[test]
    fn the_switch_is_read() {
        assert_eq!(asked(" 3 "), Some((3, None)));
        assert_eq!(asked("4/33.3"), Some((4, Some(33.3))));
        for wrong in ["", "0", "17", "x", "3/", "3/1", "3/x"] {
            assert_eq!(asked(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_code_reads_the_place() {
        assert_eq!((&BYTES[..3], BYTES[7]), (&[0x0f, 0xb6, 0x05][..], 0xc3));
        assert_eq!(READS + 7 + i32::from_le_bytes(BYTES[3..7].try_into().unwrap()) as usize, LIMIT);
    }
}
