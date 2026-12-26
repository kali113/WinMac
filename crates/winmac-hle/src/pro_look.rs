//! `WINMAC_PRO_LOOK=1`: more of the title's own picture settings on top of Series X, as one choice.
//!
//! Finer shadows, reflections, water, hair, volumetrics and textures, from the title's own quality levels. The
//! launcher calls it "PS5 Pro look"; it is no console's real profile. The list is adapted from earlier
//! GPL-3.0-or-later projects (see NOTICE), which made it for PCs with 12 GB of graphics memory or more; nothing in it
//! has been measured or seen on a Mac.
//!
//! - **It only turns settings up.** A level the console profile already has as high or higher is left alone, so
//!   nothing gets worse than Series X.
//! - **What the player sets wins:** a name in `WINMAC_TITLE_SET` is left out of the list.
//! - **Nothing is kept.** The values go into the title's settings block at every apply of this run, the same each
//!   time; a start without the switch has the title's own again.
//! - **Rays:** the settings of the ray-traced passes only where rays are traced. Without them the title would take
//!   the shadows of moving things from rays that never hit.
//!
//! Left out of that list, and why:
//! - `async_compute_enabled`: WinMac's launcher gives the title eight recording threads, which need async compute off
//!   (`apps/winmac`, `subrender`).
//! - `texture_quality`: no part of the title is known to read it.
//! - `rt_directional_shadows` at low and `tree_tessellation_enabled` off: they could only take something away.
//!
//! `WINMAC_FULL_REFLECTIONS` (`winmac_gpu::full_reflections`) belongs to the look too and follows it where rays are
//! traced.

/// What a setting becomes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum To {
    /// This level, unless it is there or above already.
    AtLeast(i32),
    /// The same for a setting kept as a float.
    AtLeastF(f32),
    /// A shift down of a resolution: this, unless it is there or below already.
    AtMost(i32),
    On,
    /// Variable-rate shading: WinMac draws every pixel at the full rate anyway, so the title need not work the rates
    /// out.
    Off,
}

use To::{AtLeast, AtLeastF, AtMost, Off, On};

/// The title's levels: 0 low, 1 medium, 2 high, 3 ultra.
const MEDIUM: To = AtLeast(1);
const HIGH: To = AtLeast(2);
const ULTRA: To = AtLeast(3);

/// The settings of every lighting mode, by the names of [`super::title_fields`].
const PICTURE: &[(&str, To)] = &[
    ("directional_shadow_quality", HIGH),
    ("local_shadow_quality", HIGH),
    ("shadow_soft_shadows", HIGH),
    ("directional_screen_space_shadow_quality", AtLeastF(2.0)),
    ("shadow_alpha_shadow_quality", HIGH),
    ("shadow_alpha_tinted_shadows", On),
    ("shadow_grass_shadows", HIGH),
    ("shadow_long_shadows", On),
    ("shadow_particle_shadows", On),
    ("mirror_quality", HIGH),
    ("lighting_quality", HIGH),
    ("particle_quality", HIGH),
    ("subsurface_scatter_quality", HIGH),
    ("tessellation", HIGH),
    ("pom_quality", HIGH),
    ("decal_quality", HIGH),
    ("decoration_resolution_shift", AtMost(0)),
    ("deepsurface_quality", HIGH),
    ("damage_models_enabled", On),
    ("fur_display_quality", HIGH),
    ("hair_gpu_memory_budget", HIGH),
    ("hair_simulation_quality", HIGH),
    ("volumetrics_quality", HIGH),
    ("volumetrics_lighting_quality", MEDIUM),
    ("volumetrics_raymarch_resolution_unclamped", On),
    ("water_quality", HIGH),
    ("water_lighting_quality", HIGH),
    ("water_simulation_quality", HIGH),
    ("water_surface_wave_sim_quality", HIGH),
    ("texture_streaming_quality", HIGH),
    ("ped_max_texture_quality", ULTRA),
    ("ped_prop_max_texture_quality", ULTRA),
    ("vehicle_max_texture_quality", ULTRA),
    ("weapon_max_texture_quality", HIGH),
    ("vehicle_hd_count", AtLeast(2)),
    ("map_msaa", On),
    ("timecycle_quality", MEDIUM),
    ("vrs_enabled", Off),
];

/// The settings of the ray-traced passes, where rays are traced.
const RAYS: &[(&str, To)] = &[
    ("bvh_quality", ULTRA),
    ("global_illumination_quality", HIGH),
    ("reflection_quality", ULTRA),
    ("rt_dynamic_shadows", On),
    ("rt_lod_light_shadows", On),
];

/// The look's settings, with those of the ray-traced passes or without; none with the look off.
pub(crate) fn settings(on: bool, rays: bool) -> impl Iterator<Item = (&'static str, To)> {
    let picture = if on { PICTURE } else { &[] };
    let traced = if on && rays { RAYS } else { &[] };
    picture.iter().chain(traced).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_is_named_once_and_none_with_the_look_off() {
        assert_eq!(settings(false, true).count(), 0);
        let all: Vec<_> = settings(true, true).map(|s| s.0).collect();
        assert_eq!(all.len(), 43);
        assert_eq!(all.iter().collect::<std::collections::HashSet<_>>().len(), all.len());
        assert_eq!(settings(true, false).count(), 38);
        for out in ["async_compute_enabled", "texture_quality", "rt_directional_shadows", "tree_tessellation_enabled"] {
            assert!(!all.contains(&out), "{out}");
        }
        assert!(settings(true, false).all(|(name, _)| !name.starts_with("rt_") && !name.starts_with("bvh")));
    }
}
