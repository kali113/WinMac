//! macOS port, diagnostics: `WINMAC_METAL_HITCH_WAITS=1` (off unless set; with
//! `WINMAC_METAL_HITCH_MS`) adds `waits` to a long frame's `metal hitch` line:
//! per kind, the time all threads together spent in it, how often, and the
//! longest one. A wait counts in the frame it ends in. Threads run at once and
//! kinds nest, so the sums can pass the frame's length. Only fixed names and
//! numbers are kept.

use std::cell::Cell;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub enum Wait {
    /// A draw or dispatch waits for its pipeline.
    Pipeline,
    /// A Metal pipeline is built (mostly on background workers).
    PipelineBuild,
    /// A shader is translated, or its translation read back.
    Translate,
    /// A thread waits for the GPU to finish a submission (before memory is given up).
    Gpu,
    /// The title's thread waits for room in the present queue.
    PresentQueue,
    /// A thread waits for the queued submissions to reach Metal.
    SubmitFlush,
    /// The title's `ReadFile`, or a storage request reading its file.
    FileRead,
}

const NAMES: [&str; 7] = ["pipeline", "pipeline_build", "translate", "gpu", "present_queue", "submit_flush", "file_read"];

/// The sums since the last frame.
struct Sums {
    total_ns: [AtomicU64; NAMES.len()],
    longest_ns: [AtomicU64; NAMES.len()],
    count: [AtomicU64; NAMES.len()],
}

static SUMS: Sums = Sums::new();

thread_local! {
    /// The kinds this thread is timing now: one kind inside itself counts once.
    static INSIDE: Cell<u32> = const { Cell::new(0) };
}

/// Times one wait until it is dropped.
pub struct Scope<'a> {
    sums: &'a Sums,
    kind: usize,
    started: Instant,
}

impl Drop for Scope<'_> {
    fn drop(&mut self) {
        INSIDE.set(INSIDE.get() & !(1 << self.kind));
        self.sums.add(self.kind, self.started.elapsed());
    }
}

impl Sums {
    const fn new() -> Sums {
        Sums {
            total_ns: [const { AtomicU64::new(0) }; NAMES.len()],
            longest_ns: [const { AtomicU64::new(0) }; NAMES.len()],
            count: [const { AtomicU64::new(0) }; NAMES.len()],
        }
    }

    fn scope(&self, kind: Wait) -> Option<Scope<'_>> {
        let kind = kind as usize;
        let inside = INSIDE.get();
        if inside & (1 << kind) != 0 {
            return None;
        }
        INSIDE.set(inside | (1 << kind));
        Some(Scope { sums: self, kind, started: Instant::now() })
    }

    fn add(&self, kind: usize, took: Duration) {
        let ns = took.as_nanos() as u64;
        self.total_ns[kind].fetch_add(ns, Ordering::Relaxed);
        self.longest_ns[kind].fetch_max(ns, Ordering::Relaxed);
        self.count[kind].fetch_add(1, Ordering::Relaxed);
    }

    /// Ends a frame: the sums start again, and a slow frame gets them as text.
    fn end_frame(&self, slow: bool) -> Option<String> {
        let mut line = String::new();
        for (kind, name) in NAMES.iter().enumerate() {
            let count = self.count[kind].swap(0, Ordering::Relaxed);
            let total = self.total_ns[kind].swap(0, Ordering::Relaxed);
            let longest = self.longest_ns[kind].swap(0, Ordering::Relaxed);
            if slow && count != 0 {
                let comma = if line.is_empty() { "" } else { ", " };
                let _ = write!(line, "{comma}{name}={:.1}ms/{count} max {:.1}", total as f64 / 1e6, longest as f64 / 1e6);
            }
        }
        if slow && line.is_empty() {
            line.push_str("none");
        }
        slow.then_some(line)
    }
}

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let var = |name| std::env::var(name).unwrap_or_default();
        var("WINMAC_METAL_HITCH_WAITS").trim() == "1" && var("WINMAC_METAL_HITCH_MS").trim().parse::<u64>().is_ok_and(|ms| ms != 0)
    })
}

/// Times a wait of `kind` until the result is dropped; `None` with the switch off.
pub fn scope(kind: Wait) -> Option<Scope<'static>> {
    if on() {
        SUMS.scope(kind)
    } else {
        None
    }
}

/// At each present: the waits for the frame's line, if it was slow and the switch is on.
pub(crate) fn end_frame(slow: bool) -> Option<String> {
    if on() {
        SUMS.end_frame(slow)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_slow_frame_gets_sums_counts_and_the_longest() {
        let sums = Sums::new();
        sums.add(Wait::Gpu as usize, 380 * MS);
        sums.add(Wait::FileRead as usize, 2 * MS);
        sums.add(Wait::FileRead as usize, 10 * MS);
        assert_eq!(sums.end_frame(true).unwrap(), "gpu=380.0ms/1 max 380.0, file_read=12.0ms/2 max 10.0");
        assert_eq!(sums.end_frame(true).unwrap(), "none");
    }

    #[test]
    fn a_fast_frame_logs_nothing_and_its_waits_are_dropped() {
        let sums = Sums::new();
        sums.add(Wait::Gpu as usize, MS);
        assert_eq!(sums.end_frame(false), None);
        assert_eq!(sums.end_frame(true).unwrap(), "none");
    }

    #[test]
    fn one_kind_inside_itself_counts_once_and_another_kind_counts_too() {
        let sums = Sums::new();
        {
            let _outer = sums.scope(Wait::Pipeline).unwrap();
            assert!(sums.scope(Wait::Pipeline).is_none());
            drop(sums.scope(Wait::Translate).unwrap());
            assert!(sums.scope(Wait::Pipeline).is_none());
        }
        assert!(sums.scope(Wait::Pipeline).is_some());
        let line = sums.end_frame(true).unwrap();
        assert!(line.starts_with("pipeline=") && line.contains("ms/2 max ") && line.contains("translate="), "{line}");
    }

    #[test]
    fn waits_on_threads_at_once_add_up() {
        let sums = Sums::new();
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..100 {
                        sums.add(Wait::Gpu as usize, MS);
                    }
                });
            }
        });
        assert_eq!(sums.end_frame(true).unwrap(), "gpu=400.0ms/400 max 1.0");
    }

    #[test]
    fn nothing_is_timed_or_logged_with_the_switch_off() {
        if std::env::var_os("WINMAC_METAL_HITCH_WAITS").is_none() {
            assert!(scope(Wait::Gpu).is_none());
            assert_eq!(end_frame(true), None);
        }
    }
}
