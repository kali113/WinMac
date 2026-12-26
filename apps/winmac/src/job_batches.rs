//! Room for more batches of jobs at once (`WINMAC_JOB_BATCHES=<2 to 16>`),
//! for the supported build only; from earlier GPL-3.0-or-later projects (see
//! NOTICE).
//!
//! Whoever cuts work into many jobs takes a note for the batch from a pool
//! the title makes once, at the start; the last of the batch's jobs to end
//! gives it back. With none left the title ends itself (title+0x8F67E7). The
//! pool is as large as a console needs, whose workers always have their
//! processors. On a computer that is busy with something else (a screen
//! share, a recording, a build) batches last longer. The one call that asks
//! how large this pool is to be gets a multiple of the title's own number.
//! A note is 38.5 KB, never touched before it is used.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// `call title+0x50C_EF40`, which knows the sizes of all the title's pools.
const ASKS: usize = 0x5AD_A160;
const CALL: [u8; 5] = [0xE8, 0xDB, 0x4D, 0x5F, 0xFF];
const SIZES: usize = 0x50C_EF40;
/// This pool's name there.
const POOL: u32 = 0x2B86_8553;
const MOST_TIMES: u32 = 16;
/// 154 MiB of notes.
const MOST: u32 = 4096;

type Sizes = extern "system" fn(usize, u32, u32, u32) -> u32;
static ENGINES: AtomicUsize = AtomicUsize::new(0);
static TIMES: OnceLock<u32> = OnceLock::new();

/// How many times as large the pool is to be; `None`: as the title has it.
fn times(value: Option<&str>) -> Option<u32> {
    value?.trim().parse::<u32>().ok().filter(|&n| n > 1).map(|n| n.min(MOST_TIMES))
}

/// Never fewer than the title asks for.
fn larger(notes: u32, times: u32) -> u32 {
    notes.saturating_mul(times).min(MOST).max(notes)
}

/// In place of the function at that one call.
extern "system" fn size(table: usize, buckets: u32, pool: u32, usual: u32) -> u32 {
    // SAFETY: stored before the call was changed: the title's function, with
    // its own arguments.
    let engines: Sizes = unsafe { std::mem::transmute(ENGINES.load(Ordering::Acquire)) };
    let its = engines(table, buckets, pool, usual);
    if pool != POOL {
        return its;
    }
    let ours = larger(its, TIMES.get().copied().unwrap_or(1));
    tracing::info!("job batches: room for {ours} at once, the title's own number is {its}");
    ours
}

/// Changes the call if the switch asks for it.
///
/// # Safety
/// `base` is the mapped title image; no title thread runs yet.
pub(super) unsafe fn install(base: usize) {
    let Some(n) = times(std::env::var("WINMAC_JOB_BATCHES").ok().as_deref()) else {
        return;
    };
    let _ = TIMES.set(n);
    ENGINES.store(base + SIZES, Ordering::Release);
    #[cfg(windows)]
    // SAFETY: a direct call of the image, whose bytes `call_site` compares;
    // the hook has the signature of the function called there.
    match unsafe { winmac_loader::detour::call_site(base + ASKS, &CALL, size as *const () as usize) } {
        Ok(()) => println!("job batches    room for {n} times as many"),
        Err(why) => println!("job batches    as the title has them: {why}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_call_is_of_the_function_that_knows_the_sizes() {
        let far = i32::from_le_bytes(CALL[1..].try_into().unwrap());
        assert_eq!((CALL[0], (ASKS + CALL.len()).wrapping_add_signed(far as isize)), (0xE8, SIZES));
    }

    #[test]
    fn the_pool_grows_by_what_was_asked_within_bounds() {
        assert_eq!([Some("2"), Some(" 4 "), Some("900")].map(times), [Some(2), Some(4), Some(MOST_TIMES)]);
        assert_eq!([None, Some(""), Some("0"), Some("1"), Some("many"), Some("-2")].map(times), [None; 6]);
        assert_eq!([larger(100, 4), larger(100, 1), larger(2000, 4), larger(5000, 4)], [400, 100, MOST, 5000]);
        assert_eq!(larger(u32::MAX, 2), u32::MAX);
    }

    #[test]
    fn only_this_pool_becomes_larger() {
        extern "system" fn engine(table: usize, buckets: u32, _pool: u32, usual: u32) -> u32 {
            assert_eq!((table, buckets), (0x1234, 7));
            usual + 99
        }
        ENGINES.store(engine as *const () as usize, Ordering::Release);
        let _ = TIMES.set(4);
        assert_eq!(size(0x1234, 7, POOL ^ 1, 1), 100);
        assert_eq!(size(0x1234, 7, POOL, 1), 400);
    }
}
