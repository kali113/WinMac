//! mac: `WINMAC_LOD_FADE_ONCE=1` (off by default), native Metal only.
//!
//! While an object changes its level of detail, the title draws both levels, each under a sample mask that keeps some
//! pixels of every 2x2 quad: list method 0x470, 16 bits for each pixel (pixel i = bits 16i..16i+15), 25/50/75 % masks
//! in complementary pairs. The host ignores the mask, so both levels are drawn whole, one over the other.
//!
//! With the switch, one level of each pair is drawn whole and the other is left out: the one that keeps more of the
//! quad, and of two halves the one that keeps pixel 0. A mask and its complement never both draw and never both stay
//! out. The change of level is then a step and not a dither. No pipeline changes and early depth stays. An object under
//! such a mask without a counterpart (one that fades to nothing) appears or goes at the middle of its fade.
//!
//! A mask that splits the 16 bits of one pixel is not one of these pairs, and a program that writes memory does more
//! than the picture: both are drawn as before.

// The Metal lists are compiled into the Windows runtime.
#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::OnceLock;

const NAME: &str = "WINMAC_LOD_FADE_ONCE";

/// Whether the switch is on, read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on(NAME);
        if on {
            tracing::info!(
                "{NAME}=1: of the two levels of detail the title fades between, one is drawn whole and the other is \
                 left out"
            );
        }
        on
    })
}

/// Whether draws under method 0x470's `mask` are the level that is left out.
pub(crate) fn leaves_out(mask: u64) -> bool {
    let mut kept = 0;
    for pixel in 0..4 {
        match (mask >> (16 * pixel)) as u16 {
            0 => {}
            u16::MAX => kept += 1,
            _ => return false,
        }
    }
    kept < 2 || kept == 2 && mask & 1 == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mask that keeps the pixels of `quad` (bit i = pixel i).
    fn mask(quad: u64) -> u64 {
        (0..4).filter(|i| quad >> i & 1 == 1).fold(0, |m, i| m | 0xFFFF << (16 * i))
    }

    #[test]
    fn a_full_mask_draws() {
        assert_eq!(mask(0xF), u64::MAX);
        assert!(!leaves_out(u64::MAX));
    }

    #[test]
    fn one_level_of_every_pair_draws() {
        for quad in 0..16 {
            let m = mask(quad);
            assert_ne!(leaves_out(m), leaves_out(!m), "{m:#018x}");
        }
    }

    #[test]
    fn the_level_that_keeps_more_pixels_draws() {
        for quad in 0..16u64 {
            match quad.count_ones() {
                0 | 1 => assert!(leaves_out(mask(quad)), "{quad:#06b}"),
                3 | 4 => assert!(!leaves_out(mask(quad)), "{quad:#06b}"),
                _ => assert_eq!(leaves_out(mask(quad)), quad & 1 == 0, "{quad:#06b}"),
            }
        }
    }

    #[test]
    fn a_mask_inside_a_pixel_draws() {
        for m in [0x00FF_00FF_00FF_00FF, !0x00FF_00FF_00FF_00FF, 1, 0xFFFF_FFFE, 0xFFFF_0000_0000_0001] {
            assert!(!leaves_out(m), "{m:#018x}");
        }
    }
}
