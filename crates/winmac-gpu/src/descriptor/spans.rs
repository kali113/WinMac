// SPDX-License-Identifier: GPL-3.0-or-later
//! mac: the shader-visible heaps' address ranges, looked at without a lock (`WINMAC_VIEW_QUICK=1`, off unless set).
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! The title makes its views in slots of its own memory and copies them to its heap after, tens of thousands of records
//! a frame. Each making asked the list of heaps whether its slot lies in one of them, under a lock all threads share, and
//! counted itself on a line all threads share: two writes to lines that go from core to core, for a slot that lies in
//! none. Here the ranges are words that change only when a heap comes or goes, and a thread counts for itself and
//! adds up every [`EACH`].
//!
//! With the switch off nothing here runs: no range is set, no count is taken, and [`super::mirror`] takes the heaps'
//! lock as before. With it on, a slot in no heap returns from `mirror` without the lock; a slot that may lie in a heap
//! (or there are more heaps than pairs) takes the lock exactly as before.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::Registration;

/// Whether writes look at the ranges first.
#[inline]
pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = FORCED.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_VIEW_QUICK");
        if on {
            tracing::info!("WINMAC_VIEW_QUICK=1: views made outside the shader-visible heaps take no lock, and are counted by thread");
        }
        on
    })
}

#[cfg(test)]
thread_local! {
    static FORCED: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Start and end of up to four heaps; a free pair holds nothing (`u64::MAX`, 0).
pub(super) struct Spans {
    pairs: [[AtomicU64; 2]; 4],
    /// More heaps than pairs: every address may lie in one.
    more: AtomicBool,
}

/// Those of `super::SHADER_HEAPS`.
pub(super) static HEAPS: Spans = Spans::new();

impl Spans {
    const fn new() -> Spans {
        Spans { pairs: [const { [AtomicU64::new(u64::MAX), AtomicU64::new(0)] }; 4], more: AtomicBool::new(false) }
    }

    /// Whether `at` may lie in a heap.
    #[inline]
    pub(super) fn may_hold(&self, at: u64) -> bool {
        self.more.load(Ordering::Acquire) || self.pairs.iter().any(|[start, end]| at >= start.load(Ordering::Acquire) && at < end.load(Ordering::Acquire))
    }

    /// The heaps are `heaps` now; called with their list locked for writing. A heap that stays keeps its pair, so that a
    /// thread looking meanwhile finds it.
    pub(super) fn set(&self, heaps: &[Registration]) {
        let there = |pair: &[AtomicU64; 2]| (pair[0].load(Ordering::Relaxed), pair[1].load(Ordering::Relaxed));
        let mut more = false;
        let new: Vec<_> = heaps.iter().map(|&(start, end, _)| (start, end)).filter(|h| !self.pairs.iter().any(|p| there(p) == *h)).collect();
        for pair in &self.pairs {
            if there(pair) != (u64::MAX, 0) && !heaps.iter().any(|&(start, end, _)| (start, end) == there(pair)) {
                pair[0].store(u64::MAX, Ordering::Release);
                pair[1].store(0, Ordering::Release);
            }
        }
        for (start, end) in new {
            match self.pairs.iter().find(|p| there(p) == (u64::MAX, 0)) {
                Some(pair) => {
                    pair[1].store(end, Ordering::Release);
                    pair[0].store(start, Ordering::Release);
                }
                None => more = true,
            }
        }
        self.more.store(more, Ordering::Release);
    }
}

/// A thread's counts are added to those of all every this many.
const EACH: u32 = 256;

/// Counts one more by the thread: [`EACH`] of them now and then, 0 otherwise.
#[inline]
pub(super) fn counted() -> u64 {
    thread_local! {
        static MINE: Cell<u32> = const { Cell::new(0) };
    }
    let n = MINE.get() + 1;
    MINE.set(n % EACH);
    if n == EACH { u64::from(EACH) } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ranges hold what the list of heaps holds, as heaps come and go, also more of them than there are pairs.
    #[test]
    fn the_ranges_are_those_of_the_list() {
        let spans = Spans::new();
        let mut heaps: Vec<Registration> = Vec::new();
        let mut seed = 7u64;
        let mut next = |n: u64| {
            seed = seed.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
            (seed >> 33) % n
        };
        let mut full = 0;
        for round in 0..4000 {
            if next(2) == 0 && !heaps.is_empty() {
                let k = next(heaps.len() as u64) as usize;
                heaps.remove(k);
            } else if heaps.len() < 7 {
                let start = 0x1000 * (1 + next(200));
                super::super::register_heap(&mut heaps, (start, start + 0x1000 * (1 + next(5))), round);
            }
            spans.set(&heaps);
            full += usize::from(heaps.len() > 4);
            for page in 0..220u64 {
                for at in [page * 0x1000, page * 0x1000 + 0xfff] {
                    let in_one = heaps.iter().any(|&(start, end, _)| (start..end).contains(&at));
                    assert!(spans.may_hold(at) || !in_one, "{at:#x} of {heaps:x?}");
                    if heaps.len() <= 4 {
                        assert_eq!(spans.may_hold(at), in_one, "{at:#x} of {heaps:x?}");
                    }
                }
            }
        }
        assert!(full > 100);
        spans.set(&[]);
        assert!(!spans.may_hold(0) && !spans.may_hold(u64::MAX) && !spans.may_hold(0x5000));
    }

    #[test]
    fn a_threads_counts_add_up() {
        std::thread::spawn(|| {
            let sum: u64 = (0..EACH * 3 + 10).map(|_| counted()).sum();
            assert_eq!(sum, u64::from(EACH) * 3);
        })
        .join()
        .unwrap();
    }

    /// With the switch off (or unset) the ranges are never consulted by callers; here only the default itself:
    /// no forced value and no environment means off.
    #[test]
    fn off_without_the_switch() {
        FORCED.set(None);
        assert_eq!(on(), std::env::var_os("WINMAC_VIEW_QUICK").is_some_and(|v| v != "0"));
    }
}
