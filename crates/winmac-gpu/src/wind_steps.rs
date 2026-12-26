//! Fewer steps for the title's wind (`WINMAC_WIND_STEPS=<n>`, mac; off by default).
//!
//! Every frame the title works out how air moves round the player, on a grid of 64 x 64 x 32
//! cells. One part of it, `CS_ProjectionIteration`, is run ten times in a row: each run smooths the
//! pressure once more, reading one texture and writing the other, in turn. With `n` only the first
//! `n` runs are done. The wind is then a little less exact; nothing else reads the pressure.
//!
//! The runs left out are always an even number, so the last one done writes the texture the title
//! reads next. How many runs the title makes is known from the row before: the first row after the
//! start is run whole. A shorter row than the one before may end on the wrong texture, once.
//!
//! Plain std, so its tests run everywhere.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

/// The program (the first 16 digits of its container's hash).
pub(crate) const PROGRAM: &str = "a25ed0e3d4d521ba";

/// The runs of the last whole row.
static LAST: AtomicU32 = AtomicU32::new(0);

/// How many runs of a row are done; `None`: all.
pub(crate) fn keep() -> Option<u32> {
    static KEEP: OnceLock<Option<u32>> = OnceLock::new();
    *KEEP.get_or_init(|| {
        let raw = std::env::var("WINMAC_WIND_STEPS").unwrap_or_default();
        let keep = parse(&raw);
        match keep {
            Some(n) => tracing::info!("WINMAC_WIND_STEPS={n}: the title's wind pressure is smoothed {n} times a frame"),
            None if matches!(raw.trim(), "" | "0") => {}
            None => tracing::warn!(value = %raw, "WINMAC_WIND_STEPS: not an even number of 2 or more; off"),
        }
        keep
    })
}

fn parse(value: &str) -> Option<u32> {
    value.trim().parse().ok().filter(|n| *n >= 2 && n % 2 == 0)
}

/// A command list's place in a row of runs.
#[derive(Default)]
pub(crate) struct Row(u32);

impl Row {
    /// Whether the list's next dispatch is left out; `step`: it is a run of the program.
    pub(crate) fn leaves_out(&mut self, step: bool, keep: u32) -> bool {
        let out = self.next(step, keep, &LAST);
        if out {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::info!(row = LAST.load(Ordering::Relaxed), keep, "the first step of the wind's pressure left out"));
        }
        out
    }

    fn next(&mut self, step: bool, keep: u32, last: &AtomicU32) -> bool {
        if !step {
            if self.0 > 0 {
                last.store(std::mem::take(&mut self.0), Ordering::Relaxed);
            }
            return false;
        }
        let at = self.0;
        self.0 += 1;
        let row = last.load(Ordering::Relaxed);
        row % 2 == 0 && (keep..row).contains(&at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The runs done in a row of `runs`.
    fn row(runs: u32, keep: u32, last: &AtomicU32) -> Vec<u32> {
        let mut r = Row::default();
        let done = (0..runs).filter(|_| !r.next(true, keep, last)).count() as u32;
        assert!(!r.next(false, keep, last), "another program is never left out");
        vec![done, last.load(Ordering::Relaxed)]
    }

    #[test]
    fn the_first_row_is_whole_and_later_ones_are_short() {
        let last = AtomicU32::new(0);
        assert_eq!(row(10, 4, &last), [10, 10]);
        assert_eq!(row(10, 4, &last), [4, 10]);
        assert_eq!(row(10, 4, &last), [4, 10]);
    }

    /// Whatever the row's length, an even number is left out once the length is known.
    #[test]
    fn an_even_number_is_left_out() {
        for runs in 1..=20 {
            for keep in [2, 4, 6, 8, 10] {
                let last = AtomicU32::new(0);
                row(runs, keep, &last);
                let done = row(runs, keep, &last)[0];
                assert_eq!((runs - done) % 2, 0, "{runs} runs, {keep} kept");
                assert!(done >= runs.min(keep));
            }
        }
        // A longer row than the one before still ends on the right texture.
        for more in [11, 12, 13] {
            let last = AtomicU32::new(10);
            assert_eq!((more - row(more, 4, &last)[0]) % 2, 0);
        }
    }

    #[test]
    fn the_switch_takes_even_numbers_only() {
        assert_eq!(parse("4"), Some(4));
        assert_eq!(parse(" 6 "), Some(6));
        for bad in ["", "0", "1", "5", "-2", "x"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
