//! The depth bias of draws into the console's 16-bit depth with stencil (`WINMAC_DEPTH16_BIAS`; off by default).
//!
//! The constant part of a depth bias counts in the smallest steps of the depth format. The console's 16-bit depth with
//! stencil has no counterpart on the host: [`crate::resource::pc_format`] stands 32-bit float depth in for it, whose
//! steps are far smaller, and the title's number was passed on as it is. The offset that keeps a surface out of its own
//! shadow was then a 256th of the console's or less, which shows as stripes and ripples in the light.
//!
//! A step of the title's format is 1/65536 whatever the depth. One of a float format goes with the largest depth `z` of
//! the primitive: 2^(exponent(z) - 23) (Direct3D's rule; Metal gives the same results in public conformance tests). So
//! one factor cannot be right everywhere. 256 ([`FACTOR`]) is, for depths from 0.5 to 1; below, each halving of the
//! depth halves the offset: half of the console's from 0.25, a quarter from 0.125. It is never more than the console's
//! below a depth of 1. If the title's shadow maps keep their casters near 0, a larger factor is closer, so the switch
//! takes one too.
//!
//! The slope part and the clamp are in depths, not in steps, and stay as they are. 16-bit depth without stencil is
//! 16-bit on the host too.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use super::host::GraphicsState;

const NAME: &str = "WINMAC_DEPTH16_BIAS";

/// Steps of 32-bit float depth, between 0.5 and 1, in one of 16-bit depth.
const FACTOR: i32 = 256;

/// The largest factor taken: right for depths from 2^-9 to 2^-8.
const MOST: i32 = 65536;

/// The factor a value of the switch stands for: `1` is [`FACTOR`], a larger number itself. `None`: off.
fn parse(value: Option<&str>) -> Option<i32> {
    match value?.trim().parse::<i32>() {
        Ok(1) => Some(FACTOR),
        Ok(n @ 2..=MOST) => Some(n),
        _ => None,
    }
}

fn factor() -> Option<i32> {
    static ON: OnceLock<Option<i32>> = OnceLock::new();
    *ON.get_or_init(|| {
        let value = std::env::var(NAME).ok();
        let factor = parse(value.as_deref());
        match (factor, value.as_deref().map(str::trim)) {
            (Some(factor), _) => tracing::info!(factor, "{NAME}: the depth bias of draws into 16-bit depth with stencil is scaled"),
            (None, None | Some("" | "0")) => {}
            (None, Some(value)) => tracing::warn!(value, "{NAME} takes 0, 1 or a factor from 2 to {MOST}: off"),
        }
        factor
    })
}

/// The host's bias for the title's.
fn scaled(bias: i32, factor: i32) -> i32 {
    bias.saturating_mul(factor)
}

/// Applies the switch to a pipeline the title creates from a stream (`read_stream`), once all of the stream is read:
/// the rasterizer's state and the depth format come in either order. Each different state is logged once.
pub(super) fn apply(graphics: &mut GraphicsState) {
    if !graphics.d16_stencil || graphics.rasterizer.DepthBias == 0 {
        return;
    }
    let Some(factor) = factor() else { return };
    let depth = *graphics.depth_mut();
    let title = change(graphics, factor);
    let r = &graphics.rasterizer;
    let state = (title, r.SlopeScaledDepthBias.to_bits(), r.DepthBiasClamp.to_bits(), depth.DepthFunc.0);
    static LOGGED: Mutex<Option<HashSet<(i32, u32, u32, i32)>>> = Mutex::new(None);
    let mut logged = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
    if logged.get_or_insert_with(HashSet::new).insert(state) {
        // The comparison (2 less, 4 less or equal, 5 greater, 7 greater or equal) says which end of the depths is near.
        tracing::info!(
            title,
            host = r.DepthBias,
            slope = r.SlopeScaledDepthBias,
            clamp = r.DepthBiasClamp,
            compare = depth.DepthFunc.0,
            "{NAME}: a depth bias into 16-bit depth with stencil"
        );
    }
}

/// Scales the bias; the title's own.
fn change(graphics: &mut GraphicsState, factor: i32) -> i32 {
    let title = graphics.rasterizer.DepthBias;
    graphics.rasterizer.DepthBias = scaled(title, factor);
    title
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 32-bit float depth buffer's step for a primitive whose largest depth is `z`.
    fn float_step(z: f32) -> f64 {
        let exponent = (z.to_bits() >> 23 & 0xFF) as i32 - 127;
        2f64.powi(exponent - 23)
    }

    #[test]
    fn the_switch_takes_one_or_a_factor() {
        for off in [None, Some(""), Some("0"), Some("-1"), Some("65537"), Some("on"), Some("1.5")] {
            assert_eq!(parse(off), None, "{off:?}");
        }
        assert_eq!(parse(Some("1")), Some(256));
        assert_eq!(parse(Some(" 2048 ")), Some(2048));
        assert_eq!(parse(Some("65536")), Some(MOST));
    }

    /// What the bias moves a depth by: before, 256 times less than the console's 1/65536 a step at best; with the
    /// factor, the same from 0.5 to 1 and half as much with each halving of the depth, never more.
    #[test]
    fn the_offset_is_the_consoles_from_half_the_depth_range_up() {
        for bias in [1, 5, -3, 100, -2000] {
            let console = f64::from(bias) / 65536.0;
            let host = |factor: i32, z: f32| f64::from(scaled(bias, factor)) * float_step(z);
            for z in [0.5, 0.6, 0.75, 0.999_999_94] {
                assert_eq!(host(1, z), console / 256.0, "{bias} at {z}, as passed on before");
                assert_eq!(host(FACTOR, z), console, "{bias} at {z}");
            }
            for (z, part) in [(0.25, 2.0), (0.49, 2.0), (0.125, 4.0), (0.01, 64.0)] {
                assert_eq!(host(FACTOR, z), console / part, "{bias} at {z}");
            }
            assert_eq!(host(MOST, 0.002), console, "the largest factor");
        }
    }

    #[test]
    fn a_huge_bias_stays_huge() {
        assert_eq!(scaled(i32::MAX / 2, 256), i32::MAX);
        assert_eq!(scaled(i32::MIN / 2, 256), i32::MIN);
    }

    /// A stream's two subobjects in either order: a 48-byte rasterizer state with a bias of -7, and a depth format.
    #[cfg(windows)]
    #[test]
    fn only_16_bit_depth_with_stencil_is_known_from_the_stream() {
        use windows::Win32::Graphics::Direct3D12::D3D12_RASTERIZER_DESC;
        #[repr(C, align(8))]
        struct Raster(u32, D3D12_RASTERIZER_DESC);
        #[repr(C, align(8))]
        struct Format(u32, u32);
        let raster = Raster(10, D3D12_RASTERIZER_DESC { DepthBias: -7, SlopeScaledDepthBias: -2.0, ..Default::default() });
        for (format, d16) in [(118, true), (55, false), (20, false), (40, false), (0, false)] {
            let depth = Format(16, format);
            let read = |raster_first: bool| {
                let mut g = GraphicsState::default();
                // SAFETY: whole subobjects of these kinds.
                unsafe {
                    if raster_first {
                        g.read(10, std::ptr::from_ref(&raster).cast());
                    }
                    g.read(16, std::ptr::from_ref(&depth).cast());
                    if !raster_first {
                        g.read(10, std::ptr::from_ref(&raster).cast());
                    }
                }
                g
            };
            for first in [true, false] {
                let mut g = read(first);
                assert_eq!(g.d16_stencil, d16, "format {format}");
                let before = g.describe();
                // The switch is off in tests: nothing changes, the pipeline's key included.
                apply(&mut g);
                assert_eq!(g.describe(), before);
                assert_eq!(change(&mut g, FACTOR), -7);
                assert_eq!((g.rasterizer.DepthBias, g.rasterizer.SlopeScaledDepthBias), (-1792, -2.0));
                assert_ne!(g.describe(), before, "a pipeline of its own");
            }
        }
    }
}
