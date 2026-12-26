//! macOS port (`WINMAC_CLOCK_DIRECT=1`; off unless set): the title's `QueryPerformanceCounter` without a call
//! into Wine.
//!
//! Wine asks macOS for the time on each call, by way of its Unix side. The processor's time stamp counter
//! tells the same time: Rosetta gives `rdtsc` as the Mac's own clock in nanoseconds, and Wine's count is that
//! clock in steps of 100 ns. So a division takes the place of the call.
//!
//! Whether the two are one clock is not taken for granted. At the start both are read a hundred times over
//! two milliseconds and must go in step; on another machine, or with another Wine, the title keeps Wine's
//! function. They may stand apart by a fixed amount, which is added ([`APART`]): macOS has a clock that stops
//! while the Mac sleeps and one that doesn't, so the amount is looked at again every second, and the title's
//! clock is never off from Wine's for longer.
//!
//! Only the title's own import is answered here. For the title under Rosetta only: a native ARM64 Wine reads
//! its clock natively.
//! The idea comes from earlier GPL-3.0-or-later projects (see NOTICE).
#![allow(non_snake_case)]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Performance::{
    QueryPerformanceCounter as HostCounter, QueryPerformanceFrequency as HostFrequency,
};

use crate::{HleModule, hle_export};

/// The switch.
pub(crate) const SWITCH: &str = "WINMAC_CLOCK_DIRECT";

/// Nanoseconds in a step of Wine's count, and its steps in a second.
const STEP: u64 = 100;
const STEPS_A_SECOND: i64 = 10_000_000;
/// How far apart, in steps, the two may be before the title's count is moved: 0.1 ms.
const LOOSE: i64 = 1000;

/// What is added to our count to give Wine's.
static APART: AtomicI64 = AtomicI64::new(0);

/// The time stamp counter in Wine's steps.
#[inline(always)]
fn count() -> i64 {
    // SAFETY: rdtsc is on every x86-64 CPU.
    (unsafe { std::arch::x86_64::_rdtsc() } / STEP) as i64
}

/// Wine's count.
fn host() -> i64 {
    let mut count = 0;
    // SAFETY: a valid place for the count.
    unsafe { HostCounter(&mut count) };
    count
}

/// How far `host` is ahead of `ours`, looked at once: `host` read between two of ours. The narrowest of a
/// few looks, since the thread may lose its core during one.
fn apart(ours: impl Fn() -> i64, host: impl Fn() -> i64) -> i64 {
    (0..8)
        .map(|_| {
            let before = ours();
            let theirs = host();
            (ours() - before, theirs - before)
        })
        .min()
        .map_or(0, |(_, ahead)| ahead)
}

/// How far `host` is ahead if it goes in step with `ours`: a hundred times, over the time `pause` takes.
fn in_step(ours: impl Fn() -> i64, host: impl Fn() -> i64, pause: impl Fn()) -> Option<i64> {
    let ahead = apart(&ours, &host);
    (0..100)
        .all(|_| {
            pause();
            let before = ours() + ahead;
            let theirs = host();
            let after = ours() + ahead;
            // One step each way: both counts are cut off to whole ones.
            before - 1 <= theirs && theirs <= after + 1
        })
        .then_some(ahead)
}

/// Asked for, and the two clocks are one.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        if std::env::var(SWITCH).ok().as_deref() != Some("1") {
            return false;
        }
        let mut frequency = 0;
        // SAFETY: a valid place for the frequency.
        unsafe { HostFrequency(&mut frequency) };
        let pause = || {
            let due = Instant::now() + Duration::from_micros(20);
            while Instant::now() < due {
                std::hint::spin_loop();
            }
        };
        let ahead = (frequency == STEPS_A_SECOND).then(|| in_step(count, host, pause)).flatten();
        let Some(ahead) = ahead else {
            tracing::warn!("{SWITCH}: the time stamp counter does not go in step with Wine's clock here, the title keeps Wine's");
            return false;
        };
        APART.store(ahead, Relaxed);
        let kept = std::thread::Builder::new().name("winmac clock".into()).spawn(|| {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                keep_together(count, host);
            }
        });
        tracing::info!(ahead, kept = kept.is_ok(), "{SWITCH}: the title's clock from the time stamp counter");
        kept.is_ok()
    })
}

/// Moves [`APART`] if Wine's clock and the title's have come apart, as after the Mac slept.
fn keep_together(ours: impl Fn() -> i64, host: impl Fn() -> i64) {
    let (now, was) = (apart(ours, host), APART.load(Relaxed));
    if (now - was).abs() > LOOSE {
        APART.store(now, Relaxed);
        tracing::info!(steps = now - was, "{SWITCH}: the title's clock was moved to Wine's");
    }
}

extern "system" fn QueryPerformanceCounter(out: *mut i64) -> i32 {
    // SAFETY: the title's call: a place for the count.
    unsafe { out.write_unaligned(count() + APART.load(Relaxed)) };
    1
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "clock_direct",
        dlls: &["kernel32.dll", "kernelbase.dll", "api-ms-win-core-profile-*"],
        exports: vec![hle_export!(QueryPerformanceCounter)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A clock that goes on by `step` at each look.
    fn clock(from: i64, step: i64) -> impl Fn() -> i64 {
        let at = Cell::new(from);
        move || {
            at.set(at.get() + step);
            at.get()
        }
    }

    #[test]
    fn clocks_in_step_are_taken_and_others_refused() {
        // One clock in nanoseconds; both sides cut off to steps of 100, one of them a fixed amount ahead.
        let at = Cell::new(1_000_000_007u64);
        let now = || {
            at.set(at.get() + 37);
            at.get()
        };
        let ours = || (now() / STEP) as i64;
        assert!(in_step(ours, ours, || ()).is_some_and(|a| a.abs() <= 1));
        let ahead = 5_000_000;
        assert!(in_step(ours, || ours() + ahead, || ()).is_some_and(|a| (a - ahead).abs() <= 1));
        // Three times as fast (a PC's time stamp counter), a little fast, and one that stands.
        let pause = || at.set(at.get() + 20_000);
        assert_eq!(in_step(ours, || (now() * 3 / STEP) as i64, pause), None);
        assert_eq!(in_step(ours, || (now() * 1001 / 1000 / STEP) as i64, pause), None);
        assert_eq!(in_step(ours, || 0, pause), None);
    }

    #[test]
    fn a_look_that_was_held_up_does_not_count() {
        // Every second look at our clock comes late.
        let (ours, calls) = (clock(0, 1), Cell::new(0));
        let host = || {
            calls.set(calls.get() + 1);
            if calls.get() % 2 == 0 {
                (0..5000).for_each(|_| { std::hint::black_box(ours()); });
            }
            ours() + 700
        };
        assert_eq!(apart(&ours, host), 701);
    }

    /// The title's count is Wine's again a look after they came apart, and is left alone while they agree.
    #[test]
    fn the_titles_clock_follows_wines_when_the_mac_slept() {
        APART.store(40, Relaxed);
        let fixed = || 1_000_000;
        keep_together(fixed, || 1_000_000 + 40 + LOOSE);
        assert_eq!(APART.load(Relaxed), 40);
        keep_together(fixed, || 1_000_000 + 90_000_000);
        assert_eq!(APART.load(Relaxed), 90_000_000);
        let mut out = 0;
        let before = count() + 90_000_000;
        assert_eq!(QueryPerformanceCounter(&mut out), 1);
        assert!(before <= out && out <= count() + 90_000_000);
        APART.store(0, Relaxed);
    }

    #[test]
    fn answers_for_every_name_of_the_dll() {
        let module = module();
        for dll in ["KERNEL32.dll", "kernelbase.dll", "api-ms-win-core-profile-l1-1-0.dll"] {
            assert!(module.serves(dll));
        }
        assert!(!module.serves("api-ms-win-core-processthreads-l1-1-0.dll"));
    }
}
