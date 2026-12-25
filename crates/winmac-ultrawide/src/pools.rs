//! `WINMAC_SERIES_S_POOLS=fit`: the Series S profile's two render pools grow with the picture, not to Series X's size.
//!
//! At any size but the title's own, `patches::resolution` gives the Series S profile the pools of Series X: 2199 MB of
//! render targets for 1277, and 710 MB of pages for 297. 2560x1080 needed more than the stock pools, but the same 1.3 GB
//! also went to 1728x1080 and 1280x800, whose output is smaller than the 1920x1080 the stock pools are made for.
//!
//! Every target is a share of the output, a share of the UI plane, or of a fixed size. So no target grows by more than
//! the larger of the two shares does, and the stock pools times that, with an eighth on top for padding and for the
//! title's own upscaler (used at these sizes in place of FidelityFX), hold them. Never more than without the switch.

use crate::options::{DisableUpscaling, Options};
use crate::patches::Patch;

/// The switch: `fit`; anything else leaves the pools as they were.
pub const SWITCH: &str = "WINMAC_SERIES_S_POOLS";

/// Series S's size of the render-target heap (row 0, heap 2, 8 bytes).
pub(crate) const HEAP: usize = 0x6186250 + 8 + 2 * 8;
/// `mov eax, <pages of 64 KB>` of Series S's page pool.
pub(crate) const PAGES: usize = 0x1d488ac;

/// What the stock pools are made for: the output, and the UI plane Series S draws at 3840x2160 whatever the output.
const STOCK_OUTPUT: u64 = 1920 * 1080;
const STOCK_UI: u64 = 3840 * 2160;

/// Whether the switch asks for it. Not with a render size of the user's own: that changes the targets' share of the
/// output, which [`grown`] takes as the title's.
pub(crate) fn wanted(var: &dyn Fn(&str) -> Option<String>) -> bool {
    var(SWITCH).is_some_and(|v| v.trim().eq_ignore_ascii_case("fit"))
        && ["WINMAC_RENDER_SCALE", "WINMAC_RENDER_SIZE"].iter().all(|own| var(own).is_none_or(|v| v.trim().is_empty()))
}

/// `stock` times the larger of the output's and the UI plane's growth (1 at least), and an eighth more.
fn grown(stock: u64, output: (u32, u32), ui: (u32, u32)) -> u64 {
    let px = |(w, h): (u32, u32)| u64::from(w) * u64::from(h);
    let by = |now: u64, then: u64| (stock * now.max(then)).div_ceil(then);
    let most = by(px(output), STOCK_OUTPUT).max(by(px(ui), STOCK_UI));
    most + most.div_ceil(8)
}

/// Lowers the two pools in `patches` to what `o`'s size needs. Only where the title renders at its own share of the
/// output: a native render needs 9/4 of the pixels and keeps the pools it had.
pub(crate) fn fit(patches: &mut [Patch], o: &Options, ui: (u32, u32)) {
    let Some(output) = o.res.filter(|_| o.disable_upscaling == DisableUpscaling::Off) else {
        return;
    };
    for (at, old, new) in patches {
        match *at {
            HEAP => {
                let (Ok(stock), Ok(large)) = (<[u8; 8]>::try_from(&old[..]), <[u8; 8]>::try_from(&new[..])) else {
                    continue;
                };
                // Whole MiB, as the title's own sizes and the larger ones are.
                let size = grown(u64::from_le_bytes(stock), output, ui).next_multiple_of(1 << 20);
                if size < u64::from_le_bytes(large) {
                    *new = size.to_le_bytes().to_vec();
                }
            }
            PAGES if old.len() == 5 && new.len() == 5 && old[0] == 0xb8 => {
                let count = |b: &[u8]| u64::from(u32::from_le_bytes([b[1], b[2], b[3], b[4]]));
                let pages = grown(count(old), output, ui);
                if pages < count(new) {
                    new[1..].copy_from_slice(&(pages as u32).to_le_bytes());
                }
            }
            _ => {}
        }
    }
}

/// The start's line with the switch: the two pools as `patches` leave them. `None` without the 16:10 and ultrawide sizes'
/// pools among them (a size of the title's own keeps the stock ones).
pub(crate) fn line(patches: &[Patch]) -> Option<String> {
    let new = |at: usize| patches.iter().find(|p| p.0 == at).map(|p| &p.2);
    let heap = u64::from_le_bytes(new(HEAP)?.get(..8)?.try_into().ok()?);
    let pages = u32::from_le_bytes(new(PAGES)?.get(1..5)?.try_into().ok()?);
    Some(format!(
        "uw: {SWITCH}=fit: Series S's render targets have {} MB and its page pool {} MB (2199 and 710 without)",
        heap >> 20,
        pages / 16
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patches::{sized, ui_size};

    const MB: u64 = 1 << 20;

    /// The title's stock bytes at the capacity sites, zeros elsewhere.
    fn stock(at: usize, n: usize) -> Option<Vec<u8>> {
        Some(match at {
            HEAP => (1277 * MB).to_le_bytes().to_vec(),
            _ if at == HEAP + 0x50 => (2199 * MB).to_le_bytes().to_vec(),
            PAGES => vec![0xb8, 0x90, 0x12, 0, 0],
            0x247ad45 => vec![0xb8, 0, 0, 0x20, 5, 0xb9, 0, 0, 0, 4],
            _ => vec![0; n],
        })
    }

    /// Series S's render-target heap in MB and page pool in pages at `res`.
    fn pools(o: &Options, fit: bool) -> (u64, u32) {
        let list = sized(o, &stock, fit).unwrap();
        let new = |at: usize| list.iter().find(|p| p.0 == at).map(|p| p.2.clone());
        (
            new(HEAP).map_or(1277, |b| u64::from_le_bytes(b.try_into().unwrap()) / MB),
            new(PAGES).map_or(0x1290, |b| u32::from_le_bytes(b[1..].try_into().unwrap())),
        )
    }

    fn at(res: (u32, u32)) -> Options {
        Options { res: Some(res), ..Default::default() }
    }

    #[test]
    fn a_macbook_size_does_not_take_series_x_pools() {
        for res in [(1280, 800), (1440, 900), (1728, 1080)] {
            assert_eq!(pools(&at(res), false), (2199, 0x2c60), "{res:?}: as it was");
            let (heap, pages) = pools(&at(res), true);
            let saved = (2199 - heap) + u64::from(0x2c60 - pages) / 16;
            assert!((900..1100).contains(&saved), "{res:?}: {heap} MB, {pages} pages, {saved} MB less");
        }
    }

    #[test]
    fn the_pools_are_never_under_what_is_known_to_be_needed() {
        // 2560x1080 with its 5120x2160 UI ran out of 1277 MB, and needed 316 MB of pages.
        let (heap, pages) = pools(&at((2560, 1080)), true);
        assert!(heap > 1277 + 2 && u64::from(pages) * 65536 > 316 * MB, "{heap} {pages}");
        for w in (640..=7680).step_by(160) {
            for h in (360..=4320).step_by(120) {
                let o = at((w, h));
                let ((h0, p0), (h1, p1)) = (pools(&o, false), pools(&o, true));
                assert!(h1 >= 1277 && p1 >= 0x1290, "{w}x{h}: under stock");
                assert!(h1 <= h0 && p1 <= p0, "{w}x{h}: over what it had");
                // Growth of the output or of the UI plane, whichever is larger, is covered up to Series X's pools.
                let ui = ui_size(&o).unwrap();
                let by = (f64::from(w) * f64::from(h) / STOCK_OUTPUT as f64).max(f64::from(ui.0) * f64::from(ui.1) / STOCK_UI as f64);
                assert!(h1 == h0 || h1 as f64 >= 1277.0 * by, "{w}x{h}: {h1} MB");
                assert!(p1 == p0 || f64::from(p1) >= f64::from(0x1290) * by, "{w}x{h}: {p1} pages");
            }
        }
    }

    #[test]
    fn the_start_says_what_the_pools_are() {
        let line_at = |res| line(&sized(&at(res), &stock, true).unwrap());
        assert_eq!(
            line_at((1728, 1080)).unwrap(),
            "uw: WINMAC_SERIES_S_POOLS=fit: Series S's render targets have 1597 MB and its page pool 371 MB (2199 and 710 without)"
        );
        assert_eq!(line(&[]), None);
    }

    #[test]
    fn only_series_s_pools_change_and_only_with_the_switch() {
        let asked = |set: &[(&str, &str)]| wanted(&|name| set.iter().find(|s| s.0 == name).map(|s| s.1.to_owned()));
        for value in ["", "0", "1", "x"] {
            assert!(!asked(&[(SWITCH, value)]), "{value:?}");
        }
        assert!(!asked(&[]) && asked(&[(SWITCH, "fit")]) && asked(&[(SWITCH, " FIT "), ("WINMAC_RENDER_SCALE", "")]));
        assert!(!asked(&[(SWITCH, "fit"), ("WINMAC_RENDER_SCALE", "1.0")]));
        assert!(!asked(&[(SWITCH, "fit"), ("WINMAC_RENDER_SIZE", "1728x1080")]));
        for res in [(1280, 800), (1728, 1080), (2560, 1080), (3440, 1440), (3840, 2400)] {
            let (off, on) = (sized(&at(res), &stock, false).unwrap(), sized(&at(res), &stock, true).unwrap());
            assert_eq!(off.len(), on.len());
            for (a, b) in off.iter().zip(&on) {
                assert!(a == b || matches!(a.0, HEAP | PAGES), "{res:?}: {:#x}", a.0);
            }
        }
        // Rendered at the output's own size, the targets are 9/4 as large: nothing is lowered.
        let native = Options { disable_upscaling: DisableUpscaling::Full, ..at((1728, 1080)) };
        assert_eq!(pools(&native, true), pools(&native, false));
    }
}
