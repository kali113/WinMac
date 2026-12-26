// SPDX-License-Identifier: GPL-3.0-or-later
//! mac: two safeties around compacting copies of ray-tracing structures (`WINMAC_RT_COPY_SAFE=1`, off unless set).
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! 1. The compacted size [`super::SizeSlot`] holds is taken only while nothing has refitted the structure since the
//!    full build it was written after ([`compacts`]): a refit writes no size, and Metal asks for a target of the
//!    compacted size or more when copying compacted, so a refitted source is copied at its full size instead.
//! 2. A size slot is handed out again only [`super::RESTING_FRAMES`] frames the GPU has run after its record went,
//!    as the positions' pool ranges are (`super::RESTING`): a slot whose write is still in flight is not rewritten.
//!
//! With the switch off, a slot goes back at once and a compacted size is taken as before, word for word.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Whether the two safeties work.
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_RT_COPY_SAFE");
        if on {
            tracing::info!(
                "WINMAC_RT_COPY_SAFE=1: a bottom level refitted since its build is copied at its full size, and the compacted sizes' slots rest {} frames",
                super::RESTING_FRAMES
            );
        }
        on
    })
}

/// Whether a copy can take the compacted size the library wrote after the source's full build: it is there, it is
/// smaller than the source's object, and with `safe` ([`on`]) no update came since (`updates`: refits, and full
/// builds in their place).
pub(super) fn compacts(written: u64, object: u64, updates: u32, safe: bool) -> bool {
    written > 0 && written < object && (!safe || updates == 0)
}

/// Compacting copies made at full size because the source had been refitted ([`on`]), since the start.
static COPIES_REFITTED: AtomicU64 = AtomicU64::new(0);

/// Counts one such copy and returns the count so far.
pub(super) fn note_refitted() -> u64 {
    COPIES_REFITTED.fetch_add(1, Ordering::Relaxed) + 1
}

/// The [`super::SizeSlot`]s nothing holds any more, each with the frame it was let go in, the oldest first.
#[derive(Default)]
struct SlotsResting(VecDeque<(u64, u64)>);

static SLOTS_RESTING: Mutex<SlotsResting> = Mutex::new(SlotsResting(VecDeque::new()));

impl SlotsResting {
    fn put(&mut self, frame: u64, at: u64) {
        self.0.push_back((frame, at));
    }

    /// Those let go [`super::RESTING_FRAMES`] frames or more before `finished`, the newest frame the GPU has run whole.
    fn ready(&mut self, finished: u64) -> Vec<u64> {
        let mut out = Vec::new();
        while self.0.front().is_some_and(|&(frame, _)| frame + super::RESTING_FRAMES <= finished) {
            out.extend(self.0.pop_front().map(|(_, at)| at));
        }
        out
    }
}

/// Lets slot `at` go at `frame`: it is handed out again by [`take_ready`], not before.
pub(super) fn rest(frame: u64, at: u64) {
    SLOTS_RESTING.lock().unwrap_or_else(|e| e.into_inner()).put(frame, at);
}

/// The rested slots whose frames have run by `finished`, in the order they went.
pub(super) fn take_ready(finished: u64) -> Vec<u64> {
    SLOTS_RESTING.lock().unwrap_or_else(|e| e.into_inner()).ready(finished)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With the switch off the rule is the old one, word for word; with it on, no update since the build.
    #[test]
    fn the_compacting_rule() {
        for written in [0u64, 1, 99, 100, 101] {
            for object in [100u64, 200] {
                for updates in [0u32, 1, 7] {
                    assert_eq!(compacts(written, object, updates, false), written > 0 && written < object, "{written} {object} {updates}");
                    assert_eq!(compacts(written, object, updates, true), written > 0 && written < object && updates == 0, "{written} {object} {updates}");
                }
            }
        }
    }

    /// A slot comes back once, in the order it went, and never before the GPU has run four frames past its going.
    #[test]
    fn a_slot_rests_in_order() {
        let mut resting = SlotsResting::default();
        assert!(resting.ready(100).is_empty());
        resting.put(10, 4);
        resting.put(10, 12);
        resting.put(11, 8);
        assert!(resting.ready(13).is_empty(), "nothing is four frames rested at 13");
        assert_eq!(resting.ready(14), [4, 12], "the two of frame 10, in their order");
        assert!(resting.ready(14).is_empty(), "each comes back once");
        assert_eq!(resting.ready(15), [8]);
        assert!(resting.ready(1000).is_empty());
    }
}
