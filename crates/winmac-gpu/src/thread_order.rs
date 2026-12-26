//! `WINMAC_THREAD_ORDER=1`: which of the title's threads macOS runs first.
//!
//! On the console the title places its threads on cores itself, and a priority only settles who goes first on one
//! core. On a Mac all of them share the cores there are, and Wine turns the priorities into ranks of macOS's
//! scheduler. The title asks `HIGHEST` for its 13 job threads, above the 8 that record command lists (`NORMAL`), above
//! WinMac's submit and completion threads and above the threads of Metal and of Wine's server, which nothing raises. So
//! on a Mac with 4 fast cores the job threads take those, and the few threads that every frame passes through one
//! after the other (the title's main and render threads, then submit and completion) wait for a core or run on a slow
//! one.
//!
//! With the switch the many go below the few:
//!
//! | the title asks | who | gets |
//! |---|---|---|
//! | `TIME_CRITICAL` | the main and the render thread, the mixer | `HIGHEST` |
//! | `ABOVE_NORMAL` | | as asked |
//! | (WinMac's own) | submit, completion | `NORMAL`, as before |
//! | `NORMAL` | the threads that record | `BELOW_NORMAL` |
//! | `HIGHEST` | the job threads | `LOWEST` |
//! | `BELOW_NORMAL`, `LOWEST` | path searches, streaming | `LOWEST` |
//! | `IDLE` | | as asked |
//!
//! WinMac's streaming and pipeline workers move down with them. The process stays above normal
//! (`WINMAC_PROCESS_PRIORITY`), so none of these falls behind other programs' ordinary threads.
//!
//! Measured with `metal::frame_cost::a_busy_frame_takes`, not in the title: on a MacBook Air M5 a frame took 73.4 ms
//! instead of 80.9 (11 rounds of 22 frames each, taking turns). `TIME_CRITICAL` left as asked made no clear difference
//! there (72.6), nor did submit and completion one step up (`ABOVE_NORMAL`).

use std::sync::OnceLock;

const TIME_CRITICAL: i32 = 15;
const HIGHEST: i32 = 2;
const NORMAL: i32 = 0;
const BELOW_NORMAL: i32 = -1;
const LOWEST: i32 = -2;

/// Whether `WINMAC_THREAD_ORDER` is on.
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_THREAD_ORDER");
        if on {
            tracing::info!("the title's job threads run below its main, render and recording threads (WINMAC_THREAD_ORDER)");
        }
        on
    })
}

/// The Windows priority a thread gets that asks for `asked`; with the switch off, `asked`.
pub fn given(asked: i32) -> i32 {
    if on() { ordered(asked) } else { asked }
}

/// What the title is told of a thread whose Windows priority is `given`: a priority that [`given()`] answers with
/// `given` again, so that a thread that reads its priority, changes it and puts it back ends where it was.
pub fn asked(given: i32) -> i32 {
    if on() { unordered(given) } else { given }
}

fn ordered(asked: i32) -> i32 {
    match asked {
        // Wine makes TIME_CRITICAL a fixed real-time rank, ahead of everything on the Mac. HIGHEST still shares.
        3..=TIME_CRITICAL => HIGHEST,
        HIGHEST => LOWEST,
        NORMAL => BELOW_NORMAL,
        BELOW_NORMAL => LOWEST,
        // ABOVE_NORMAL, LOWEST, IDLE, and what is no level (THREAD_MODE_BACKGROUND_BEGIN and _END).
        other => other,
    }
}

fn unordered(given: i32) -> i32 {
    match given {
        HIGHEST => TIME_CRITICAL,
        BELOW_NORMAL => NORMAL,
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABOVE_NORMAL: i32 = 1;

    #[test]
    fn the_job_threads_go_below_those_every_frame_waits_on() {
        let [main, jobs, record, search] = [TIME_CRITICAL, HIGHEST, NORMAL, BELOW_NORMAL].map(ordered);
        // WinMac's submit and completion threads run at NORMAL.
        assert!(main > NORMAL && NORMAL > record && record > jobs, "main, submit, recording, jobs");
        assert!(jobs >= search);
        assert!(main < 3, "HIGHEST at most: above it Wine asks macOS for a real-time rank");
        for as_asked in [ABOVE_NORMAL, LOWEST, -15, 0x10000, 0x20000] {
            assert_eq!(ordered(as_asked), as_asked);
        }
    }

    #[test]
    fn a_priority_read_and_put_back_changes_nothing() {
        for asked in [TIME_CRITICAL, HIGHEST, ABOVE_NORMAL, NORMAL, BELOW_NORMAL, LOWEST, -15] {
            let given = ordered(asked);
            assert_eq!(ordered(unordered(given)), given, "asked {asked}");
        }
        // What GetThreadPriority returns on an error stays that.
        assert_eq!(unordered(0x7fff_ffff), 0x7fff_ffff);
    }
}
