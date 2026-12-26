//! macOS port (`WINMAC_SLEEP_PLAIN=1`; off unless set): our own threads'
//! short sleeps without a timer, and no yield where there is nothing to wait.
//!
//! `std::thread::sleep` makes a waitable timer for every sleep, sets it,
//! waits on it and closes it. On Windows that is cheap. Under Wine a timer
//! lives in Wine's server, so each sleep is a round of requests to another
//! process, and the threads that look at something every few milliseconds
//! (the pads, the world detail's hold) make hundreds of rounds a second. For
//! no time at all it calls `Sleep(0)`, which Wine makes a `sched_yield`: on
//! macOS that can hold the thread back for a scheduler quantum (10 ms) while
//! every core is busy. A frame's wait for a tick that has passed is such a
//! sleep, so every frame slower than the title's interval had one.
//!
//! With the switch a sleep is a wait on a word of its own that nobody writes
//! or wakes, with a time limit (`RtlWaitOnAddress`: what std's own parking
//! waits with; Wine keeps it inside the process), and a sleep for no time
//! returns at once. Such a wait can end late by a part of its length:
//! [`sleep`] takes that for a thread that only looks now and then, and
//! [`sleep_exact`] asks in shrinking parts where the end matters.
//!
//! The idea is adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use std::time::{Duration, Instant};

/// The switch.
const SWITCH: &str = "WINMAC_SLEEP_PLAIN";

/// Below this [`sleep_exact`] asks for all that is left at once.
const LAST_PART: Duration = Duration::from_micros(200);

/// Whether `WINMAC_SLEEP_PLAIN=1` is set (read and said once).
fn plain() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on(SWITCH);
        if on {
            tracing::info!("{SWITCH}=1: our threads' short sleeps make no timer, and a frame's wait that is over does not yield");
        }
        on
    })
}

/// `std::thread::sleep(time)`, or with the switch one wait without a timer:
/// never shorter than `time`, perhaps longer by a part of it.
pub fn sleep(time: Duration) {
    if plain() { wait_out(time, |left| left) } else { std::thread::sleep(time) }
}

/// [`sleep`] for a wait whose end matters: with the switch it asks for four
/// fifths of what is left until little is.
pub fn sleep_exact(time: Duration) {
    if plain() { wait_out(time, part) } else { std::thread::sleep(time) }
}

/// How much of `left` [`sleep_exact`] asks for next.
fn part(left: Duration) -> Duration {
    if left > LAST_PART { left / 5 * 4 } else { left }
}

/// Waits until `time` has passed, `ask` saying how much of what is left to
/// ask for each time.
fn wait_out(time: Duration, ask: impl Fn(Duration) -> Duration) {
    if time.is_zero() {
        return;
    }
    let started = Instant::now();
    let mut left = time;
    while !left.is_zero() {
        wait(ask(left));
        left = time.saturating_sub(started.elapsed());
    }
}

/// A time limit as the kernel takes it: 100 ns units, rounded up, at least
/// one, negative for a time from now.
#[cfg_attr(not(windows), allow(dead_code))]
fn limit(time: Duration) -> i64 {
    -(time.as_nanos().div_ceil(100).clamp(1, i64::MAX as u128) as i64)
}

/// One wait of about `time`; it may end early.
#[cfg(windows)]
fn wait(time: Duration) {
    use std::ffi::c_void;
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlWaitOnAddress(address: *const c_void, compare: *const c_void, size: usize, timeout: *const i64) -> i32;
    }
    let (word, same, limit) = (std::sync::atomic::AtomicU32::new(0), 0u32, limit(time));
    // SAFETY: reads four bytes of each of two words of this frame and the time limit, for as long as it runs.
    unsafe { RtlWaitOnAddress(word.as_ptr().cast(), (&raw const same).cast(), size_of::<u32>(), &limit) };
}

#[cfg(not(windows))]
fn wait(time: Duration) {
    std::thread::sleep(time);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_limit_is_in_100_ns_units_rounded_up() {
        assert_eq!(limit(Duration::from_millis(8)), -80_000);
        assert_eq!(limit(Duration::from_nanos(101)), -2);
        assert_eq!(limit(Duration::from_nanos(1)), -1);
        assert_eq!(limit(Duration::MAX), -i64::MAX);
    }

    #[test]
    fn an_exact_sleep_asks_in_shrinking_parts_and_ends() {
        let mut left = Duration::from_millis(16);
        let mut asked = 0;
        while !left.is_zero() {
            let ask = part(left);
            assert!(!ask.is_zero() && ask <= left);
            left -= ask;
            asked += 1;
            assert!(asked < 10, "{left:?}");
        }
        assert_eq!(part(LAST_PART), LAST_PART);
    }

    /// No sleep ends before its time, and none asks for a wait when there is
    /// nothing to wait for.
    #[test]
    fn a_sleep_is_never_shorter_than_asked() {
        for time in [Duration::from_micros(150), Duration::from_millis(2), Duration::from_millis(8)] {
            for exact in [false, true] {
                for _ in 0..10 {
                    let started = Instant::now();
                    if exact { wait_out(time, part) } else { wait_out(time, |left| left) }
                    assert!(started.elapsed() >= time, "{time:?}, exact: {exact}");
                }
            }
        }
        wait_out(Duration::ZERO, |_| unreachable!("nothing to wait for"));
    }

    /// Fifty sleeps of 8 ms by std's timer and by ours, for a run outside
    /// the title: `cargo test -p winmac-gpu pause -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement"]
    fn how_long_sleeps_take() {
        for ms in [4, 8, 16] {
            let time = Duration::from_millis(ms);
            let took = |sleep: &dyn Fn()| {
                let started = Instant::now();
                (0..50).for_each(|_| sleep());
                started.elapsed() / 50
            };
            println!(
                "{ms} ms: std {:?}, plain {:?}, exact {:?}",
                took(&|| std::thread::sleep(time)),
                took(&|| wait_out(time, |left| left)),
                took(&|| wait_out(time, part))
            );
        }
    }
}
