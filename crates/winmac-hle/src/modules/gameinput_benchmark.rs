// WinMac by sahib453 and the WinMac contributors, https://github.com/sahib453/WinMac. GPL-3.0-or-later, credit required: see NOTICE.
//! The input driver of a benchmark scene (`WINMAC_BENCHMARK=1` with `WINMAC_SCENE=<file>`, docs/scenes.md). It waits
//! for gameplay frames to settle, arms the scene, then feeds its pad readings to the title and ends the title after the
//! measured time. It ignores all host input while the scene plays, so a run needs nobody at the keyboard.
use super::PadState;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

const READY_SECONDS: u64 = 3;
const WARMUP_DEADLINE: Duration = Duration::from_secs(600);

struct Session {
    start: Option<Instant>,
    deadline: Instant,
    ready_since: Option<Instant>,
    last_frames: u64,
    logged_begin: bool,
    measure_start: Option<Instant>,
    measure_end_logged: bool,
    paused: bool,
    finished: bool,
}

static SESSION: OnceLock<Mutex<Session>> = OnceLock::new();

fn session() -> Option<MutexGuard<'static, Session>> {
    if !winmac_loader::scene::wanted() || !winmac_gpu::wine_darwin() {
        return None;
    }
    let cell = SESSION.get_or_init(|| {
        Mutex::new(Session {
            start: None,
            deadline: Instant::now() + WARMUP_DEADLINE,
            ready_since: None,
            last_frames: 0,
            logged_begin: false,
            measure_start: None,
            measure_end_logged: false,
            paused: false,
            finished: false,
        })
    });
    Some(cell.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Called once per input poll. `None` means the benchmark is not driving yet:
/// normal input reaches the title so scripted keys can pass the start screens.
pub(super) fn apply(now: u64, keys: &mut Vec<super::KeyState>) -> Option<PadState> {
    let Some(mut state) = session() else {
        return None;
    };
    if state.finished {
        keys.clear();
        return Some(PadState::default());
    }
    let clock = Instant::now();
    if clock > state.deadline {
        finish(&mut state, "scene timed out");
        return Some(PadState::default());
    }
    if state.start.is_none() {
        let title = crate::modules::title_controls::look();
        let (frames, _draws) = winmac_gpu::queue::last_presented();
        if frames == 0 || !title.playing {
            state.ready_since = None;
            state.last_frames = frames;
            return None;
        }
        if frames > state.last_frames {
            state.last_frames = frames;
        }
        let since = *state.ready_since.get_or_insert(clock);
        if clock.duration_since(since) < Duration::from_secs(READY_SECONDS) {
            return None;
        }
        state.ready_since = None;
        if !winmac_loader::scene::arm() {
            finish(&mut state, "scene unavailable");
            return Some(PadState::default());
        }
        state.start = Some(clock);
        state.deadline = clock + Duration::from_secs_f32(winmac_loader::scene::seconds() + 270.);
        tracing::info!("benchmark scene: armed");
    }
    keys.clear();
    let title = crate::modules::title_controls::look();
    // Only a pause inside the measured time spoils a comparison: the teleport to the start always makes one.
    if (!title.playing || title.map)
        && !state.paused
        && state.logged_begin
        && !state.measure_end_logged
    {
        state.paused = true;
        tracing::warn!("benchmark scene: gameplay paused");
    }
    match winmac_loader::scene::sample() {
        winmac_loader::scene::Sample::Running(input, measured) => {
            if measured {
                if !state.logged_begin {
                    state.logged_begin = true;
                    state.measure_start = Some(clock);
                    tracing::info!("benchmark begin {now}");
                    tracing::info!(
                        "benchmark frame start {}",
                        winmac_gpu::queue::last_presented().0
                    );
                } else if !state.measure_end_logged
                    && state.measure_start.is_some_and(|start| {
                        clock.duration_since(start).as_secs_f32() >= winmac_loader::scene::seconds()
                    })
                {
                    state.measure_end_logged = true;
                    tracing::info!(
                        "benchmark frame end {}",
                        winmac_gpu::queue::last_presented().0
                    );
                    tracing::info!(
                        "benchmark measured {}",
                        winmac_loader::scene::seconds() as u64 * 1_000_000
                    );
                }
            }
            Some(PadState {
                buttons: input.buttons,
                left_trigger: input.left_trigger,
                right_trigger: input.right_trigger,
                left_x: input.left_x,
                left_y: input.left_y,
                right_x: input.right_x,
                right_y: input.right_y,
            })
        }
        winmac_loader::scene::Sample::Done(success) => {
            if success {
                if !state.measure_end_logged {
                    tracing::info!(
                        "benchmark frame end {}",
                        winmac_gpu::queue::last_presented().0
                    );
                }
                finish(&mut state, "complete");
            } else {
                finish(&mut state, "scene interrupted");
            }
            Some(PadState::default())
        }
    }
}

fn finish(state: &mut Session, why: &'static str) {
    if state.finished {
        return;
    }
    state.finished = true;
    tracing::info!("benchmark end {why}");
    crate::modules::lifecycle::end_title(why, Box::new(|| {}));
}
