//! The programs that keep light from frame to frame, with the console's number limits (`WINMAC_LIGHT_LIMITS=1`; off by
//! default).
//!
//! Three switches the launchers set make float code faster by leaving out what the console does at the ends of the
//! range: `WINMAC_DXIL_FAST_MATH` packs a finite value from 65,520 on into a half as an infinity (the console: 65,504),
//! `WINMAC_FAST_MINMAX` with `WINMAC_NATIVE_F16` clamps a half NaN to the high end (the console: the low one), and
//! `WINMAC_FAST_LEGACY_MUL` makes 0 times an infinity a NaN (the console: 0).
//!
//! In most programs that is one wrong pixel for one frame. A program that blends this frame's light into last frame's
//! reads its own result again: an infinity stays there, whatever is blended in, and every filter hands light from it to
//! its neighbours, until the title throws the kept light away. On the console the same value is large but finite, and
//! fades. So with the switch the programs of the kept indirect light ([`keeps_light`]) are translated as with the three
//! switches at 0, and every other program stays as fast as before.

use std::sync::OnceLock;

use winmac_shader::emit::Options;

/// The second tier of the world's radiance cache, by its container's hash (as `WINMAC_RAY_EMPTY_PROGRAMS` names it).
const RADIANCE_TIER: &str = "b58eb3ca6ee46427";

/// Whether a program of this name writes, filters or blends indirect light kept between frames: the irradiance and
/// radiance caches, the screen probes with their last gathering, and the first bounce's trace and filter.
fn keeps_light(name: &str) -> bool {
    ["IrradianceCache", "RadianceCache", "ScreenProbes_", "FinalGather", "CacheScreenSpaceRadiance"]
        .iter()
        .any(|part| name.contains(part))
        || name.starts_with("CS_Primary_")
}

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_LIGHT_LIMITS");
        if on {
            tracing::info!("WINMAC_LIGHT_LIMITS=1: programs of the kept indirect light have the console's number limits");
        }
        on
    })
}

/// `options` for the program in `container`: with the console's limits where it keeps light. The shader cache's key
/// follows, since it is made from the options.
pub(crate) fn options_for(options: Options, container: &[u8]) -> Options {
    // The name is looked for only where it can matter.
    if !(options.dxil_fast_math || options.fast_minmax || options.fast_legacy_mul) || !on() {
        return options;
    }
    let name = crate::ray_skip::program_name(container);
    if name.as_deref().is_some_and(keeps_light) || blake3::hash(container).to_hex().starts_with(RADIANCE_TIER) {
        tracing::debug!(program = name.as_deref().unwrap_or(RADIANCE_TIER), "WINMAC_LIGHT_LIMITS");
        return with_limits(options);
    }
    options
}

fn with_limits(options: Options) -> Options {
    Options { dxil_fast_math: false, fast_minmax: false, fast_legacy_mul: false, ..options }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_programs_of_the_kept_light_are_named() {
        for name in [
            "CS_IrradianceCache_SpatialFilter_Separable",
            "CS_IrradianceCache_ShadeCopy",
            "CS_IrradianceCache_Shade",
            "CS_ScreenProbes_TemporalResolve_ReflectiveCaustics_a911b49c",
            "CS_Primary_SpatialFilter",
            "CS_CacheScreenSpaceRadiance_eed2fc35",
            "FinalGather_0_1_1_0",
        ] {
            assert!(keeps_light(name), "{name}");
        }
        for name in ["CS_GaussianBlur", "PS_Bloom", "CS_DeferredFallbacksWater_SkyProbe", "CS_RayBudgeting_Fill"] {
            assert!(!keeps_light(name), "{name}");
        }
    }

    /// Such a program is translated, and cached, as with the three switches at 0; all other options stay.
    #[test]
    fn the_limits_are_the_three_switches_at_0() {
        let key = crate::shader_cache::translation_build;
        let off = Options { fast_math: true, native_f16: true, ..Options::default() };
        let fast = Options { dxil_fast_math: true, fast_minmax: true, fast_legacy_mul: true, ..off };
        assert_ne!(key(fast), key(off));
        assert_eq!(key(with_limits(fast)), key(off));
        assert_eq!(key(with_limits(off)), key(off));
    }

    /// Off, which is the default, no program changes, one of the kept light included.
    #[test]
    fn nothing_changes_while_it_is_off() {
        let key = crate::shader_cache::translation_build;
        let fast = Options { dxil_fast_math: true, fast_minmax: true, fast_legacy_mul: true, ..Options::default() };
        assert_eq!(key(options_for(fast, b"\0CS_IrradianceCache_ShadeCopy_Wrapped\0")), key(fast));
    }
}
