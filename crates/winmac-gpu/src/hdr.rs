//! mac: native HDR10 output (`WINMAC_HDR=1`, native Metal only, off by default).
//!
//! With `WINMAC_HDR=1` and a screen that has extended dynamic range (EDR)
//! headroom, `XDisplayTryEnableHdrMode` answers enabled with the screen's
//! luminance (`[least, most, most over the whole screen]` in nits). The title
//! then renders its scene plane in HDR10 (`DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020`,
//! BT.2020 in PQ) and its UI plane in sRGB. The bridge shows the scene plane's
//! PQ code values as they are on a `BGR10A2Unorm` layer tagged
//! `kCGColorSpaceITUR_2100_PQ`, and turns the SDR planes (the UI plane, the
//! FPS counter, panels) into PQ with diffuse white at the paper white.
//! Without the switch, or without headroom, nothing here runs and the title
//! renders SDR as before.
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// `DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020`, the colour space of an HDR10 plane.
#[cfg(any(windows, test))]
const HDR10: u32 = 12;

/// What the title and the layer were told, decided once.
#[cfg(windows)]
#[derive(Clone, Copy)]
struct Hdr {
    nits: [f32; 3],
    paper_white: f32,
}

#[cfg(windows)]
static HDR: std::sync::OnceLock<Option<Hdr>> = std::sync::OnceLock::new();

#[cfg(windows)]
fn decided() -> Option<Hdr> {
    *HDR.get_or_init(|| {
        if !wanted() {
            return None;
        }
        if !crate::metal::on() {
            tracing::warn!("WINMAC_HDR: HDR10 output needs the native Metal backend (WINMAC_GPU=metal); staying SDR");
            return None;
        }
        // The bridge decides by the same choice, so it has the menu's first.
        crate::metal::hdr_tell();
        let Some(d) = crate::metal::hdr_display() else {
            tracing::warn!("WINMAC_HDR: no Metal backend to ask the screen; staying SDR");
            return None;
        };
        if d.on == 0 {
            REFUSED.store(true, Ordering::Release);
            tracing::warn!(
                headroom_now = d.headroom_now,
                headroom_most = d.headroom_most,
                "WINMAC_HDR: no screen has extended dynamic range headroom over SDR white (more than 1.0); staying SDR"
            );
            return None;
        }
        let asked = std::env::var("WINMAC_HDR_MAX_NITS").ok();
        let nits = luminance(d.max_nits as f32, asked.as_deref());
        tracing::info!(
            headroom_now = d.headroom_now,
            headroom_most = d.headroom_most,
            screen_nits = d.max_nits,
            min_nits = nits[0],
            max_nits = nits[1],
            paper_white = d.paper_white,
            "WINMAC_HDR: HDR10 output on (BT.2020 PQ layer); the title is told these nits"
        );
        Some(Hdr { nits, paper_white: d.paper_white as f32 })
    })
}

/// The luminance the title maps its picture to, in nits: least, most, and most
/// over the whole screen. `None` for SDR. Decided once, so the title's
/// `XDisplayTryEnableHdrMode` and the Metal layer always agree.
pub fn display_info() -> Option<[f32; 3]> {
    #[cfg(windows)]
    {
        decided().map(|h| h.nits)
    }
    #[cfg(not(windows))]
    None
}

/// HDR10 output as the settings menu asks for it: 0 not at all, 1 off, 2 on.
static OUTPUT: AtomicU32 = AtomicU32::new(0);

/// Whether HDR10 output is asked for: by the settings menu, else by `WINMAC_HDR`.
pub fn wanted() -> bool {
    match OUTPUT.load(Ordering::Acquire) {
        0 => crate::switch::on("WINMAC_HDR"),
        v => v == 2,
    }
}

/// The title itself goes from HDR10 to SDR and back while it runs ([`title_switches`]).
static SWITCHES: AtomicBool = AtomicBool::new(false);

/// Said once the title is hooked so that it draws SDR when HDR is turned off, and HDR10 when it is turned on again
/// (`winmac_hle::settings::hdr_held_off`). Without it the bridge holds the HDR10 picture to what SDR has.
pub fn title_switches() {
    SWITCHES.store(true, Ordering::Release);
}

/// Where HDR10 output stands. The title takes HDR or SDR once, when its graphics start, so this is asked without deciding it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// The title has not asked yet, or it was told SDR because nobody asked for HDR.
    Sdr,
    /// HDR was asked for and no screen has room for it.
    NoScreen,
    /// The title draws HDR10.
    Hdr,
}

/// [`Standing`], now.
pub fn standing() -> Standing {
    #[cfg(windows)]
    match HDR.get() {
        Some(Some(_)) => return Standing::Hdr,
        Some(None) if REFUSED.load(Ordering::Acquire) => return Standing::NoScreen,
        _ => {}
    }
    Standing::Sdr
}

#[cfg(windows)]
static REFUSED: AtomicBool = AtomicBool::new(false);

/// The paper white the title's own curve runs at now, in nits (`winmac_hle::settings` reads it from the title): what the HUD's
/// and the picture's brightness count from. `WINMAC_HDR_TITLE_WHITE` wins.
pub fn title_white(nits: i32) {
    static LAST: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    if (100..=1000).contains(&nits)
        && LAST.swap(nits, Ordering::AcqRel) != nits
        && std::env::var_os("WINMAC_HDR_TITLE_WHITE").is_none()
    {
        ask(Tune::TitleWhite, Some(f64::from(nits)));
        tracing::info!(nits, "WINMAC_HDR: the paper white the title draws HDR at");
    }
}

/// Diffuse white of SDR pictures on the HDR10 layer, in nits (`WINMAC_HDR_PAPER_WHITE`,
/// 80 to 500, 203 unless set); `None` for SDR. The photo mode's PNG maps PQ back with it.
pub fn paper_white() -> Option<f32> {
    #[cfg(windows)]
    {
        decided().map(|h| h.paper_white)
    }
    #[cfg(not(windows))]
    None
}

/// What the player sets of the title's HDR10 picture (`tools/metal/bridge/hdr-options.h`), by its number there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tune {
    /// Nothing brighter than the screen can show now: 0 off, 1 on.
    Cap = 0,
    /// Highlights rolled off into that room: 0 off, 1 on.
    ToneMap = 1,
    /// The white of the title's HUD in nits, 0 as the title draws it.
    Hud = 2,
    /// The paper white the title's own curve runs at, in nits ([`title_white`]).
    TitleWhite = 3,
    /// The screen's brightest, in nits.
    Peak = 4,
    /// The picture's paper white, in nits.
    PaperWhite = 5,
    /// The screen's darkest, in nits.
    Black = 6,
    /// In per cent.
    Saturation = 7,
    /// 0 none, 1 xdr, 2 oled, 3 hdr400.
    Preset = 8,
    /// The left half as the title made it: 0 off, 1 on.
    Split = 9,
    /// How much the darkest parts are lifted, 0 to 4.
    Shadows = 10,
    /// HDR10 output itself: 0 off, 1 on. Given to a title that runs in HDR10, off holds the picture to what SDR has.
    Output = 11,
}

const TUNES: usize = 12;

impl Tune {
    /// The environment variable that says it where the settings menu does not.
    pub const fn environment(self) -> &'static str {
        match self {
            Tune::Cap => "WINMAC_HDR_CAP",
            Tune::ToneMap => "WINMAC_HDR_TONE_MAP",
            Tune::Hud => "WINMAC_HDR_HUD",
            Tune::TitleWhite => "WINMAC_HDR_TITLE_WHITE",
            Tune::Peak => "WINMAC_HDR_PEAK",
            Tune::PaperWhite => "WINMAC_HDR_SCENE_WHITE",
            Tune::Black => "WINMAC_HDR_BLACK",
            Tune::Saturation => "WINMAC_HDR_SATURATION",
            Tune::Preset => "WINMAC_HDR_PRESET",
            Tune::Split => "WINMAC_HDR_SPLIT",
            Tune::Shadows => "WINMAC_HDR_SHADOWS",
            Tune::Output => "WINMAC_HDR",
        }
    }
}

/// Nothing new asked.
const NONE: u32 = u32::MAX;
static ASKED: [AtomicU32; TUNES] = [const { AtomicU32::new(NONE) }; TUNES];
/// The one thing a present reads while nothing is asked.
static PENDING: AtomicBool = AtomicBool::new(false);

/// Asks for `option` to be `value` from the next present on; `None`: as its environment variable says.
pub fn ask(option: Tune, value: Option<f64>) {
    let mut value = value;
    if option == Tune::Output {
        OUTPUT.store(value.map_or(0, |v| if v == 0.0 { 1 } else { 2 }), Ordering::Release);
        // The title changes its picture itself, and each picture says what it is: nothing for the bridge to do.
        if SWITCHES.load(Ordering::Acquire) && standing() == Standing::Hdr {
            return;
        }
        // The bridge has no default for this one while the title runs: it is told what the default is.
        value = Some(f64::from(u8::from(wanted())));
    }
    // As the bridge takes it: thousandths and one more, so that 0 is "nothing asked".
    let code = value.map_or(0, |v| (v.clamp(0.0, 10_000.0) * 1000.0).round() as u32 + 1);
    ASKED[option as usize].store(code, Ordering::Release);
    PENDING.store(true, Ordering::Release);
}

/// Whether anything asked waits for the bridge.
#[cfg(any(windows, test))]
pub(crate) fn pending() -> bool {
    PENDING.load(Ordering::Acquire)
}

/// What waits for the bridge: each option's number and what it is given.
#[cfg(any(windows, test))]
pub(crate) fn take() -> Vec<(u64, u32)> {
    PENDING.store(false, Ordering::Release);
    (0..TUNES)
        .filter_map(|i| match ASKED[i].swap(NONE, Ordering::AcqRel) {
            NONE => None,
            v => Some((i as u64, v)),
        })
        .collect()
}

/// macOS reports no separate full-screen ceiling, so the title is given the
/// peak for both most and most over the whole screen. `WINMAC_HDR_MAX_NITS`
/// replaces the peak, held to 200 to 10000 nits (what HDR10 can carry).
#[cfg(any(windows, test))]
fn luminance(display: f32, asked: Option<&str>) -> [f32; 3] {
    let max = asked
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|n| n.is_finite())
        .map_or(display, |n| n.clamp(200.0, 10_000.0));
    [0.001, max, max]
}

/// Which presented plane carries the HDR10 scene: the one in colour space 12.
/// With HDR on the title may hand its UI plane first, so neither order nor size
/// tells the scene plane.
#[cfg(any(windows, test))]
pub(crate) fn scene_plane(colour_spaces: &[u32]) -> Option<usize> {
    colour_spaces.iter().position(|&c| c == HDR10)
}

/// What the "presented planes" log line calls the picture shown. `on`: HDR output is on
/// ([`display_info`]); `scene`: a plane in colour space 12 is shown ([`scene_plane`]). Only the colour
/// space tells HDR10: a 10-bit plane in an SDR colour space is an SDR picture.
#[cfg(any(windows, test))]
pub(crate) fn picture(on: bool, scene: bool) -> &'static str {
    match (on, scene) {
        (true, true) => "the title's own HDR10",
        (true, false) => "SDR, converted for the HDR10 layer",
        (false, _) => "SDR",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr_scene_is_the_plane_in_colour_space_12_wherever_it_is() {
        assert_eq!(scene_plane(&[0, HDR10]), Some(1));
        assert_eq!(scene_plane(&[HDR10, 0]), Some(0));
        assert_eq!(scene_plane(&[0, 0]), None);
        assert_eq!(scene_plane(&[]), None);
    }

    #[test]
    fn the_log_names_the_picture_by_its_colour_space() {
        // 0: SDR (sRGB), 1: linear scRGB, 12: HDR10. A 10-bit plane in any but 12 is SDR.
        for spaces in [vec![0], vec![1], vec![0, 0], vec![]] {
            assert_eq!(picture(true, scene_plane(&spaces).is_some()), "SDR, converted for the HDR10 layer", "{spaces:?}");
        }
        assert_eq!(picture(true, scene_plane(&[0, HDR10]).is_some()), "the title's own HDR10");
        assert_eq!(picture(false, true), "SDR");
    }

    #[test]
    fn what_the_menu_asks_is_given_once_in_thousandths_and_one_more() {
        // One test owns the statics.
        assert!(!pending());
        ask(Tune::Black, Some(0.05));
        ask(Tune::Cap, Some(0.0));
        ask(Tune::Peak, Some(10_000.0));
        ask(Tune::Hud, None);
        assert!(pending());
        assert_eq!(take(), vec![(0, 1), (2, 0), (4, 10_000_001), (6, 51)]);
        assert!(!pending() && take().is_empty());
        // HDR itself: the menu wins over the launcher's switch, and the bridge is told the default in words.
        assert!(!wanted());
        ask(Tune::Output, Some(1.0));
        assert!(wanted());
        assert_eq!(take(), vec![(11, 1001)]);
        ask(Tune::Output, None);
        assert!(!wanted());
        assert_eq!(take(), vec![(11, 1)]);
        // The title's paper white, once for each change; what no slider gives is left out.
        title_white(465);
        title_white(465);
        title_white(0);
        assert_eq!(take(), vec![(3, 465_001)]);
        assert_eq!(standing(), Standing::Sdr);
    }

    #[test]
    fn the_options_have_the_numbers_the_bridge_gives_them() {
        let bridge = include_str!("../../../tools/metal/bridge/hdr-options.h");
        let table = bridge.split("hdr_options[HDR_OPTIONS] = {").nth(1).unwrap().split("};").next().unwrap();
        let names: Vec<&str> = table.split('"').skip(1).step_by(2).collect();
        assert_eq!(names.len(), TUNES);
        use Tune::*;
        for t in [Cap, ToneMap, Hud, TitleWhite, Peak, PaperWhite, Black, Saturation, Preset, Split, Shadows, Output] {
            assert_eq!(names[t as usize], t.environment());
        }
    }

    #[test]
    fn hdr_asked_peak_is_held_to_what_hdr10_carries() {
        assert_eq!(luminance(1000.0, None), [0.001, 1000.0, 1000.0]);
        assert_eq!(luminance(1000.0, Some("600"))[1], 600.0);
        assert_eq!(luminance(1000.0, Some(" 600 "))[2], 600.0);
        assert_eq!(luminance(1000.0, Some("5"))[1], 200.0);
        assert_eq!(luminance(1000.0, Some("99999"))[1], 10_000.0);
        assert_eq!(luminance(1000.0, Some("bright"))[1], 1000.0);
        assert_eq!(luminance(1000.0, Some("NaN"))[1], 1000.0);
        assert_eq!(luminance(1000.0, Some("inf"))[1], 1000.0);
    }

    #[test]
    fn hdr_is_off_without_windows_or_the_switch() {
        // The host build has no bridge: never HDR.
        #[cfg(not(windows))]
        {
            assert_eq!(display_info(), None);
            assert_eq!(paper_white(), None);
        }
    }
}
