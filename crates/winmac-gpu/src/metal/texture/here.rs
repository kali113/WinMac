//! Which texture upload batches stay on the thread that asks
//! (`WINMAC_UPLOAD_HERE_KB`): waking helpers for a few pages takes more
//! processor time than reading them, because every helper looks for more work
//! before it sleeps again.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use super::DirtyWork;

/// The most a batch may read and still stay here: a slip of the keyboard
/// must not put a whole area's textures on one thread.
const MOST_KB: usize = 4096;

/// Batches of two textures or more kept here and shared out, since the last [`take`].
static BATCHES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(crate) fn take() -> [u64; 2] {
    BATCHES.each_ref().map(|n| n.swap(0, Ordering::Relaxed))
}

/// `WINMAC_UPLOAD_HERE_KB`'s value in bytes; 0: every batch of two or more is shared out.
fn parse(value: Option<&str>) -> usize {
    value.and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0).min(MOST_KB) << 10
}

fn limit() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        let limit = parse(std::env::var("WINMAC_UPLOAD_HERE_KB").ok().as_deref());
        if limit > 0 {
            tracing::info!(kib = limit >> 10, "WINMAC_UPLOAD_HERE_KB: texture upload batches up to this size stay on the thread that asks");
        }
        limit
    })
}

/// Bytes a texture's upload reads at most: the changed pages of one uploaded
/// before (`copy`), all of one that never was, whose changed pages are not
/// known, or that is here for a finer level alone.
fn reads(uploaded: bool, copy: &[(usize, usize)], whole: usize) -> usize {
    if uploaded && !copy.is_empty() {
        copy.iter().map(|&(from, to)| to.saturating_sub(from)).sum::<usize>().min(whole)
    } else {
        whole
    }
}

fn fits(mut bytes: impl Iterator<Item = usize>, limit: usize) -> bool {
    limit > 0 && bytes.try_fold(0usize, |sum, b| sum.checked_add(b).filter(|&sum| sum <= limit)).is_some()
}

/// Whether `work` stays on this thread: one texture always does.
pub(super) fn stays(work: &[DirtyWork]) -> bool {
    let whole = |w: &DirtyWork| w.tex.layout.as_ref().map_or(0, |l| l.size as usize);
    if work.len() < 2 {
        return true;
    }
    let here = fits(work.iter().map(|w| reads(w.tracked && w.tried, &w.copy, whole(w))), limit());
    BATCHES[usize::from(!here)].fetch_add(1, Ordering::Relaxed);
    here
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_or_unreadable_shares_every_batch_out() {
        for v in [None, Some(""), Some("0"), Some("on"), Some("-1")] {
            assert_eq!(parse(v), 0, "{v:?}");
        }
        assert!(!fits([1, 1].into_iter(), 0));
        assert!(!fits([0, 0].into_iter(), 0));
    }

    #[test]
    fn the_value_is_kib_and_has_an_end() {
        assert_eq!(parse(Some(" 256 ")), 256 << 10);
        assert_eq!(parse(Some("999999")), MOST_KB << 10);
    }

    #[test]
    fn a_batch_stays_up_to_the_limit_and_not_past_it() {
        assert!(fits([100, 156].into_iter(), 256));
        assert!(!fits([100, 157].into_iter(), 256));
        assert!(!fits([usize::MAX, 2].into_iter(), 256));
    }

    #[test]
    fn a_first_upload_counts_whole_and_a_later_one_by_its_pages() {
        let pages = [(0x1000, 0x2000), (0x8000, 0x9000)];
        assert_eq!(reads(true, &pages, 1 << 20), 0x2000);
        assert_eq!(reads(true, &pages, 0x1800), 0x1800);
        assert_eq!(reads(false, &pages, 1 << 20), 1 << 20);
        assert_eq!(reads(true, &[], 1 << 20), 1 << 20);
    }

    /// Processor time of the whole process for batches of small reads, shared
    /// out as today and kept here.
    #[test]
    #[ignore = "release timing of the shared pool"]
    fn small_batch_timing() {
        use rayon::prelude::*;
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let cpu_us = || {
            let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
            let [a, b, c, d] = &mut t;
            // SAFETY: four times of ours to fill in.
            unsafe { GetProcessTimes(GetCurrentProcess(), a, b, c, d) };
            t[2..].iter().map(|t| (u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)) as f64 / 10.0).sum::<f64>()
        };
        let title = vec![7u8; 8 << 20];
        println!("{} threads in the shared pool", rayon::current_num_threads());
        for (jobs, bytes) in [(2, 16 << 10), (4, 16 << 10), (8, 16 << 10), (4, 64 << 10), (8, 128 << 10)] {
            let read = |i: usize| {
                let own = title[i * bytes..(i + 1) * bytes].to_vec();
                std::hint::black_box(own.chunks_exact(8).fold(0u64, |h, c| {
                    (h ^ u64::from_le_bytes(c.try_into().unwrap())).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(5)
                }));
            };
            let mut took = [(0.0, 0.0); 2];
            for (here, took) in took.iter_mut().enumerate() {
                let (began, mut wall) = (cpu_us(), std::time::Duration::ZERO);
                const ROUNDS: usize = 400;
                for _ in 0..ROUNDS {
                    let start = std::time::Instant::now();
                    if here == 0 {
                        (0..jobs).into_par_iter().for_each(read);
                    } else {
                        (0..jobs).for_each(read);
                    }
                    wall += start.elapsed();
                    // As far apart as frames are, so the pool sleeps in between.
                    std::thread::sleep(std::time::Duration::from_millis(3));
                }
                *took = ((cpu_us() - began) / ROUNDS as f64, wall.as_secs_f64() * 1e6 / ROUNDS as f64);
            }
            println!(
                "{jobs} textures of {} KiB: shared {:.0} us of processor, {:.0} us to finish; here {:.0} and {:.0}",
                bytes >> 10, took[0].0, took[0].1, took[1].0, took[1].1
            );
        }
    }
}
