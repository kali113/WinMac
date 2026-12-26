//! Depth of field and heat haze left out where the title decides on them
//! (`WINMAC_EFFECTS_AT_SOURCE=1`), for the supported build only; from earlier
//! GPL-3.0-or-later projects (see NOTICE).
//!
//! `WINMAC_DEPTH_OF_FIELD=0` and `WINMAC_HEAT_HAZE=0` (and the same two
//! settings of the F10 menu) make the result of the effects' shaders empty
//! (`winmac_gpu::postfx`): the title still records and the GPU still runs the
//! passes. The title has a way of its own without each, for frames that want
//! none: it asks one function whether a frame has shimmering air before it
//! draws anything of it, and its depth of field works in one of several ways,
//! 0 being not at all. With this switch an effect the player leaves out takes
//! that way, so its passes are neither recorded nor run. An effect the player
//! keeps is the title's own, and a change counts from the next frame on.
//!
//! The shaders' part stays as it is; with the passes gone it has nothing left
//! to empty.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use winmac_hle::settings::options::ScreenEffect;

/// Whether a frame has shimmering air: `fn(settings) -> u8`, asked once a
/// frame ahead of its passes. Push rsi ; sub rsp, 20h.
#[cfg(windows)]
const HAZE: usize = 0xAA_1290;
#[cfg(windows)]
const HAZE_ENTRY: [u8; 5] = [0x56, 0x48, 0x83, 0xEC, 0x20];
/// Where the title keeps its depth of field object (null before it is made).
const FOCUS: usize = 0x9E2_4E70;
/// In the object: the way it works in (0: not at all, as when it could not be
/// set up), and the way it was set up for.
const WAY: usize = 0x1B8;
const MADE_FOR: usize = 0xA4;

static BASE: AtomicUsize = AtomicUsize::new(0);
static ENGINES_HAZE: AtomicUsize = AtomicUsize::new(0);
/// The way was made 0 by us, so it is ours to put back.
static FOCUS_OFF: AtomicBool = AtomicBool::new(false);

fn wanted(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

/// In place of the title's question. Its first answer of a frame comes before
/// anything reads the depth of field's way, so that is set here too.
extern "system" fn haze(settings: usize) -> u8 {
    let kept = winmac_hle::settings::screen_effect_kept;
    // SAFETY: the title's own object, on the thread that is about to lay the
    // frame out.
    unsafe { focus(BASE.load(Ordering::Relaxed) + FOCUS, kept(ScreenEffect::DepthOfField)) };
    // SAFETY: stored before the detour was placed: the function as it was,
    // with its own argument.
    let ask = || unsafe {
        let engines: extern "system" fn(usize) -> u8 = std::mem::transmute(ENGINES_HAZE.load(Ordering::Acquire));
        engines(settings)
    };
    if kept(ScreenEffect::HeatHaze) { ask() } else { 0 }
}

/// Sets the way of the object whose address is at `at` (null: there is none
/// yet). A way that is the title's own is never written over while the effect
/// is kept.
///
/// # Safety
/// `at` holds null or the address of an object that nobody else uses now.
unsafe fn focus(at: usize, kept: bool) {
    // SAFETY: the caller's promise.
    unsafe {
        let object = (at as *const usize).read();
        if object == 0 {
            return;
        }
        let way = (object + WAY) as *mut u32;
        if !kept {
            if way.read() != 0 {
                way.write(0);
                FOCUS_OFF.store(true, Ordering::Relaxed);
            }
        } else if FOCUS_OFF.swap(false, Ordering::Relaxed) {
            way.write(((object + MADE_FOR) as *const u32).read());
        }
    }
}

/// Places the hook if the switch asks for it.
///
/// # Safety
/// `base` is the mapped title image; no title thread runs yet.
pub(super) unsafe fn install(base: usize) {
    if !wanted(std::env::var("WINMAC_EFFECTS_AT_SOURCE").ok().as_deref()) {
        return;
    }
    BASE.store(base, Ordering::Relaxed);
    #[cfg(windows)]
    // SAFETY: the start of a function of the image, whose first bytes (whole
    // instructions, none relative) `detour` compares; the hook has its
    // signature.
    match unsafe {
        winmac_loader::detour::detour(base + HAZE, &HAZE_ENTRY, &[], haze as *const () as usize, &ENGINES_HAZE)
    } {
        Ok(()) => println!("effects        depth of field and heat haze go at their source when left out"),
        Err(why) => println!("effects        left to the shaders: {why}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One object as the title keeps it, and the word that names it.
    struct Title {
        object: Vec<u32>,
    }

    impl Title {
        fn new(way: u32) -> Self {
            let mut object = vec![0xA5A5_A5A5; 0x2A0 / 4];
            (object[WAY / 4], object[MADE_FOR / 4]) = (way, 4);
            Self { object }
        }

        fn frame(&mut self, kept: bool) -> u32 {
            let named = self.object.as_mut_ptr() as usize;
            // SAFETY: this test's own memory.
            unsafe {
                focus(&raw const named as usize, kept);
                ((named + WAY) as *const u32).read()
            }
        }
    }

    // (One test: whether the way is ours to put back is the program's.)
    #[test]
    fn depth_of_field_stops_when_left_out_and_comes_back_as_it_was_made() {
        let mut title = Title::new(4);
        assert_eq!([true, false, false, true, true].map(|kept| title.frame(kept)), [4, 0, 0, 4, 4]);
        let whole = Title::new(4).object;
        assert_eq!(title.object, whole, "nothing else of the object changes");
        // A way the title chose itself stays while the effect is kept, 0 included.
        assert_eq!(Title::new(2).frame(true), 2);
        let mut off = Title::new(0);
        assert_eq!([false, true].map(|kept| off.frame(kept)), [0, 0], "the title's own 0 is not ours to undo");
        // There is no object yet.
        let none = 0usize;
        // SAFETY: a null address is read and nothing else.
        unsafe { focus(&raw const none as usize, false) };
        assert!(!FOCUS_OFF.load(Ordering::Relaxed));
    }

    #[test]
    fn a_kept_haze_is_the_titles_own_answer() {
        extern "system" fn engine(settings: usize) -> u8 {
            settings as u8 + 1
        }
        // The image is a word in this test: no depth of field object.
        let none = 0usize;
        BASE.store((&raw const none as usize).wrapping_sub(FOCUS), Ordering::Relaxed);
        ENGINES_HAZE.store(engine as *const () as usize, Ordering::Release);
        if winmac_hle::settings::screen_effect_kept(ScreenEffect::HeatHaze) {
            assert_eq!([haze(0), haze(6)], [1, 7]);
        } else {
            assert_eq!([haze(0), haze(6)], [0, 0]);
        }
    }

    #[test]
    fn only_a_clear_yes_turns_it_on() {
        assert!([Some("1"), Some(" on "), Some("TRUE")].into_iter().all(wanted));
        assert!([None, Some(""), Some("0"), Some("off"), Some("2")].into_iter().all(|v| !wanted(v)));
    }
}
