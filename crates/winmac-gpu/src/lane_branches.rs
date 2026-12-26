//! The programs whose lanes go round the work they do not need (`WINMAC_LANE_BRANCHES=1`; off by default).
//!
//! [`PROGRAMS`] get one more clean-up pass over their translation (`winmac_shader::emit::clean::LANES`): what only some lanes
//! need is run behind those lanes' own branch, where a lane outside computed it too and threw it away. Exact. Only these
//! four: the sun shadow's tiles, where a pixel outside the light walks through the code of the others because the two
//! halves of a console wave meet in it, and three of the screen probes' light. Earlier GPL-3.0-or-later projects (see
//! NOTICE) name them as the ones where it is worth a branch.
//!
//! It needs the other passes (`WINMAC_SHADER_CLEAN=1`): code nothing reads would keep its operands where they are.

use std::sync::OnceLock;

use winmac_shader::emit::{Options, clean};

/// By the first 16 hex digits of their container's BLAKE3 (as the shader cache names them).
const PROGRAMS: [&str; 4] = [
    "191ecaed66eea3b1", // CS_ShadowRenderTiledCascades
    "2dc364df5d3278b8", // FinalGather_0_1_1_0
    "940c2635dc1312f4", // FinalGather_1_1_1_0
    "34fb51b8a0312e82", // CS_ScreenProbes_TemporalResolve_ReflectiveCaustics
];

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_LANE_BRANCHES");
        if on {
            tracing::info!(programs = PROGRAMS.len(), "WINMAC_LANE_BRANCHES=1: programs whose lanes go round what they do not need (WINMAC_SHADER_CLEAN)");
        }
        on
    })
}

/// `options` for the program whose container has the BLAKE3 `container()`. The shader cache's key follows, since it is made
/// from the options.
pub(crate) fn options_for(options: Options, container: impl FnOnce() -> [u8; 32]) -> Options {
    if options.shader_clean == 0 || !on() {
        return options;
    }
    own_branches(options, &container())
}

fn own_branches(options: Options, container: &[u8; 32]) -> Options {
    if options.shader_clean == 0 || !PROGRAMS.contains(&&blake3::Hash::from(*container).to_hex()[..16]) {
        return options;
    }
    Options { shader_clean: options.shader_clean | clean::LANES, ..options }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A container's hash that starts with these 16 digits.
    fn hash(name: &str) -> [u8; 32] {
        let mut h = [7; 32];
        for (b, at) in h.iter_mut().zip((0..16).step_by(2)) {
            *b = u8::from_str_radix(&name[at..at + 2], 16).expect("two hex digits");
        }
        h
    }

    /// The four programs get the pass, under a cache key of their own; no other does, and none without the other passes.
    #[test]
    fn only_the_four_programs_get_their_own_branches() {
        let key = crate::shader_cache::translation_build;
        let plain = Options { shader_clean: clean::ALL, ..Options::default() };
        for name in PROGRAMS {
            let with = own_branches(plain, &hash(name));
            assert_eq!(with.shader_clean, clean::ALL | clean::LANES, "{name}");
            assert_ne!(key(with), key(plain), "{name}");
            let off = own_branches(Options::default(), &hash(name));
            assert_eq!(key(off), key(Options::default()), "{name}");
        }
        assert_eq!(key(own_branches(plain, &hash("0123456789abcdef"))), key(plain));
    }

    /// The pass is not one a mask of passes can ask for.
    #[test]
    fn no_mask_of_passes_has_it() {
        assert_eq!(clean::ALL & clean::LANES, 0);
    }
}
