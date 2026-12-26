//! mac (`WINMAC_METAL_SMALL_ATOMICS=1`, off unless set): textures of one 8 or
//! 16-bit unsigned number a texel that the title's programs write are kept as
//! R32Uint.
//!
//! The console runs a 32-bit atomic operation on a texture of 8 or 16 bits a
//! texel. Metal has them for 32-bit formats only and says nothing: on an M5
//! Pro none of 64 marks reaches an R8Uint texture and half of them an R16Uint
//! one, and an M1 Max was reported to write past the texture's end, into
//! whatever lies there. The title's alpha prepasses and tile classifiers mark
//! such masks (#679).
//!
//! Which textures: R8_UINT and R16_UINT, two dimensions (any levels and
//! layers), one sample, unordered access allowed ([`wanted`]). They are never
//! loaded from title memory (the GPU writes them). What is translated:
//! - views, a shader's and a target's: asked for in the title's format they
//!   are R32Uint, which holds the same numbers ([`view_format`]). In another
//!   format of the title's (R8_UNORM of an R8_UINT texture) there is none:
//!   Metal stops the process on a view of another texel size. It is refused,
//!   counted and said;
//! - pipelines that draw into one: made again for the attachment's format
//!   (`MetalPipeline::handle_for`, `WINMAC_METAL_RT_VARIANTS`);
//! - clears: to what the title's bits hold;
//! - copies with textures or buffers of the title's texel size, and the way
//!   back into title memory (`crate::texback`): through a texture of the
//!   title's own format, made at the first one.
//!
//! Not translated: bits a program sets above the title's 8 or 16 stay in the
//! texture, where the console loses them. The signed formats stay as they are.
//!
//! See `NOTICE` for earlier GPL-3.0-or-later sources.

use super::format::mtl;
use crate::resource::ResourceDesc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[cfg(test)]
thread_local! {
    /// The switch for the textures this thread makes, over the environment's.
    pub(crate) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether the switch is on.
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.get() {
        return forced;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_METAL_SMALL_ATOMICS");
        if on {
            tracing::info!("WINMAC_METAL_SMALL_ATOMICS=1: R8_UINT and R16_UINT textures the title's programs write are kept as R32Uint, which Metal's atomic operations need");
        }
        on
    })
}

/// The Metal format of the title's DXGI `format`, if it is one this is for.
fn small(format: u32) -> Option<u64> {
    match crate::resource::pc_format(format) {
        57 => Some(mtl::R16_UINT),
        62 => Some(mtl::R8_UINT),
        _ => None,
    }
}

fn described(desc: &ResourceDesc) -> bool {
    const TEXTURE_2D: u32 = 3;
    const DEPTH: u32 = 2;
    const UNORDERED: u32 = 4;
    small(desc.format).is_some()
        && desc.dimension == TEXTURE_2D
        && desc.sample_count <= 1
        && desc.flags & UNORDERED != 0
        && desc.flags & DEPTH == 0
}

/// Whether a texture of `desc` is made as R32Uint.
pub(super) fn wanted(desc: &ResourceDesc) -> bool {
    described(desc) && on()
}

/// Of a texture in Metal format `format` made for the title's `console`
/// format: the title's own as Metal has it, if the texture is one kept wide.
/// (Nothing else makes a texture of these two formats R32Uint.)
pub(crate) fn of(format: u64, console: u32) -> Option<u64> {
    small(console).filter(|_| format == mtl::R32_UINT)
}

/// The format of a view asked for in `asked` of a texture kept wide for
/// `small`; `None`: there is no such view.
pub(crate) fn view_format(small: u64, asked: u64) -> Option<u64> {
    if asked == small || asked == mtl::R32_UINT {
        return Some(mtl::R32_UINT);
    }
    static REFUSED: AtomicU64 = AtomicU64::new(0);
    let n = REFUSED.fetch_add(1, Relaxed) + 1;
    if n <= 8 || n.is_multiple_of(1024) {
        tracing::warn!(n, small, asked, "metal: a view of another format of a texture kept as R32Uint is refused (WINMAC_METAL_SMALL_ATOMICS)");
    }
    None
}

/// The largest number `small` holds.
fn most(small: u64) -> u32 {
    if small == mtl::R8_UINT { 0xff } else { 0xffff }
}

/// A target's clear colour as `small` holds it (saturated, as D3D does; NaN 0).
pub(crate) fn clear_colour(small: u64, colour: [f32; 4]) -> [f32; 4] {
    colour.map(|v| if v.is_nan() { 0.0 } else { v.clamp(0.0, most(small) as f32) })
}

/// The words of a clear through an unordered view as `small` holds them (the
/// low bits, as D3D does).
pub(crate) fn clear_words(small: u64, words: [u32; 4]) -> [u32; 4] {
    words.map(|v| v & most(small))
}

/// One was made (`crate::metal::texture`): the first ones are said.
pub(crate) fn made(desc: &ResourceDesc) {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let n = MADE.fetch_add(1, Relaxed) + 1;
    if n <= 32 || n.is_power_of_two() {
        tracing::info!(n, width = desc.width, height = desc.height, layers = desc.depth_or_array_size, format = desc.format, "metal: a texture kept as R32Uint (WINMAC_METAL_SMALL_ATOMICS)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R8_UINT: u32 = 62;
    const R16_UINT: u32 = 57;

    /// A target programs write, but for what `change` does to it.
    fn mask(format: u32, change: impl Fn(&mut ResourceDesc)) -> ResourceDesc {
        let mut desc = crate::resource::test_texture_desc(320, 180, format, 0, 1 | 4);
        change(&mut desc);
        desc
    }

    /// Atomic usage asked for a texture of 8 or 16 bits a texel that is not
    /// kept wide is left out only with the switch on.
    // `texture` is built for the title's side only.
    #[cfg(windows)]
    #[test]
    fn usage_asked_for_a_small_texture_changes_only_with_the_switch() {
        const R8_SINT: u32 = 64;
        const R16_SINT: u32 = 59;
        for format in [R8_SINT, R16_SINT] {
            for on in [false, true] {
                FORCED.set(Some(on));
                let made = crate::metal::texture::described(&mask(format, |_| ()), 0x20).expect("a texture");
                assert_eq!(made.usage & 0x20 != 0, !on, "{format}, switch {on}");
            }
        }
        FORCED.set(None);
    }

    #[test]
    fn only_small_unsigned_textures_programs_write_are_kept_wide() {
        for format in [R8_UINT, R16_UINT] {
            assert!(described(&mask(format, |_| ())), "{format}");
            assert!(described(&mask(format, |d| d.flags = 4)), "{format}: not a target");
            assert!(described(&mask(format, |d| (d.depth_or_array_size, d.mip_levels) = (6, 3))), "{format}: layers and levels");
            assert!(!described(&mask(format, |d| d.flags = 1)), "{format}: no unordered access");
            assert!(!described(&mask(format, |d| d.dimension = 4)), "{format}: a volume");
            assert!(!described(&mask(format, |d| d.sample_count = 4)), "{format}: four samples");
        }
        // R8 typeless, normalized and signed, R16 float, typeless and signed, RG8 and R32 numbers.
        for format in [60, 61, 64, 54, 53, 59, 50, 42] {
            assert!(!described(&mask(format, |_| ())), "{format}");
        }
    }

    #[test]
    fn the_switch_decides() {
        for state in [false, true] {
            FORCED.set(Some(state));
            assert_eq!(wanted(&mask(R8_UINT, |_| ())), state);
            assert!(!wanted(&mask(61, |_| ())));
        }
        FORCED.set(None);
    }

    #[test]
    fn views_are_wide_or_none() {
        assert_eq!(of(mtl::R32_UINT, R8_UINT), Some(mtl::R8_UINT));
        assert_eq!(of(mtl::R32_UINT, R16_UINT), Some(mtl::R16_UINT));
        assert_eq!(of(mtl::R8_UINT, R8_UINT), None, "made without the switch");
        assert_eq!(of(mtl::R32_UINT, 42), None, "the title's own R32_UINT");
        assert_eq!(of(mtl::R32_UINT, 67), None, "RGB9E5, which is R32Uint too");
        for small in [mtl::R8_UINT, mtl::R16_UINT] {
            assert_eq!(view_format(small, small), Some(mtl::R32_UINT));
            assert_eq!(view_format(small, mtl::R32_UINT), Some(mtl::R32_UINT));
            for other in [mtl::R8_UNORM, mtl::R8_SINT, mtl::R16_FLOAT, mtl::R32_FLOAT] {
                assert_eq!(view_format(small, other), None, "{small} as {other}");
            }
        }
        assert_eq!(view_format(mtl::R8_UINT, mtl::R16_UINT), None);
    }

    #[test]
    fn clears_hold_what_the_titles_bits_do() {
        let colour = [-1.0, 300.0, f32::NAN, f32::INFINITY];
        assert_eq!(clear_colour(mtl::R8_UINT, colour), [0.0, 255.0, 0.0, 255.0]);
        assert_eq!(clear_colour(mtl::R16_UINT, colour), [0.0, 300.0, 0.0, 65535.0]);
        let words = [0x1_0107, 7, u32::MAX, 0];
        assert_eq!(clear_words(mtl::R8_UINT, words), [7, 7, 0xff, 0]);
        assert_eq!(clear_words(mtl::R16_UINT, words), [0x107, 7, 0xffff, 0]);
    }
}
