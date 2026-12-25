//! The programs that keep the console's rule for its legacy multiply while the others drop it
//! (`WINMAC_KEEP_LEGACY_ZERO=1`; off by default).
//!
//! `v_mul_legacy_f32` gives 0 for 0 times anything, an infinity or a NaN too. `WINMAC_FAST_LEGACY_MUL=1`, which the
//! launchers set, makes it a plain multiply, and 0 times an infinity is then a NaN: a black or flashing spot, which a
//! filter over neighbours and frames spreads. Whether a program can meet one depends on what it reads, which its code
//! does not say: bright pixels stored as infinity, and weights of 0.
//!
//! [`PROGRAMS`] are the ones earlier GPL-3.0-or-later projects (see NOTICE) found to need the rule: the denoisers of
//! traced light and reflections, bloom, shadow masks, screen probes and decals. With the switch they are translated as
//! with `WINMAC_FAST_LEGACY_MUL=0`, and every other program stays as fast as before.

use std::sync::OnceLock;

use winmac_shader::emit::Options;

/// By the first 16 hex digits of their container's BLAKE3 (as the shader cache names them).
const PROGRAMS: [&str; 57] = [
    // Ray-traced reflections and light: their filters, and bloom and lens passes
    "488b12f581b37bfc",
    "df5831eb7400953d",
    "53f242cb822600f4",
    "efb3e6d88a347c60",
    "ca51795af843817e",
    "3e55d5ea47dbcfb1",
    "c256ba4a5ae07ebe",
    "58eaf4a171102e0a",
    "773e5dd5d74eba77",
    "e57ca0144ecd8f70",
    "b8b848e6fed7f700",
    "d101b70715dbf2ce",
    "dce085c07b9414b6",
    "2d16a9b30ad8b6bb",
    "b92705a8d54e0bdc",
    "349b369241a4a2c0",
    "6fad2980c2774c90",
    "ff6fdf23ce0b9048",
    "63381c3250b287fa",
    "6547aeeef562cc81",
    "34992f2b65a789a5",
    "71883e40620a567a",
    "9a33a94e28209a2f",
    "81c535cf85fd9fd5",
    "4031c6c05fa7ec48",
    "1069ceb574bc92ca",
    "441c0b3940ddfa2d",
    "5964b734c70b91eb",
    "ac0a990d1e4100f9",
    "16a299aaa23d8bfb",
    "2f0101814913d7df",
    "03546d9c50d82518",
    "559fb027c6d5b1db",
    "2c3592e9bbad543f",
    "5053352ac4370ca1",
    "2fc5d11ece80c884",
    "8cb27ccf2d50c606",
    "51b2cf55e244b3f5",
    "24da8a76ee9d2bda",
    "a1f08b8b7d514a39",
    "aa234683ca380edb", // Additional
    // More bloom, filters and screen probes
    "93cbd0fbe56c13e3",
    "78f54f95839e3adf",
    "84cab312955c0693",
    "0b922bb75dab88ed",
    "17e736204a05a105",
    "2da4beb386509b77", // Shadow-mask
    // Shadow masks and the filters of traced light
    "0a5ecfee6b79e13b", // CS_GenerateShadowMasks_HairOnly
    "0ea6fac38d096770", // CS_DenoiseShadowMaskLDSPacked
    "27eda70a9b51b1b7", // CS_Primary_SpatialFilter
    "34fb51b8a0312e82", // CS_ScreenProbes_TemporalResolve_ReflectiveCaustics
    "5cf00dc39042edaf", // CS_GenerateShadowMasks_Checkerboard_NoHair
    "c89f7bd38af4f529", // CS_SceneColorTemporalResolveDualOutputDOFAware
    // The last gathering of indirect light
    "2dc364df5d3278b8", // FinalGather_0_1_1_0
    "940c2635dc1312f4", // FinalGather_1_1_1_0
    // Decals
    "b96880482a17f632",
    "c4183d3cbee28e8e",
];

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_KEEP_LEGACY_ZERO");
        if on {
            tracing::info!(
                programs = PROGRAMS.len(),
                "WINMAC_KEEP_LEGACY_ZERO=1: programs that keep 0 times anything at 0 (WINMAC_FAST_LEGACY_MUL)"
            );
        }
        on
    })
}

/// `options` for a program whose container has the BLAKE3 `container()`, or for a mesh and a pixel program translated
/// together: without the plain multiply where a listed program is among them. The shader cache's key follows, since it
/// is made from the options.
pub(crate) fn options_for<const N: usize>(options: Options, containers: impl FnOnce() -> [Option<[u8; 32]>; N]) -> Options {
    // The hash is worked out only where it can matter.
    if !options.fast_legacy_mul || !on() {
        return options;
    }
    keep_rule(options, &containers())
}

fn keep_rule(options: Options, containers: &[Option<[u8; 32]>]) -> Options {
    let listed = |h: &[u8; 32]| PROGRAMS.contains(&&blake3::Hash::from(*h).to_hex()[..16]);
    Options { fast_legacy_mul: options.fast_legacy_mul && !containers.iter().flatten().any(listed), ..options }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A container's hash that starts with these 16 digits.
    fn hash(name: &str) -> Option<[u8; 32]> {
        let mut h = [7; 32];
        for (b, at) in h.iter_mut().zip((0..16).step_by(2)) {
            *b = u8::from_str_radix(&name[at..at + 2], 16).expect("two hex digits");
        }
        Some(h)
    }

    #[test]
    fn the_list_is_57_programs() {
        for (n, name) in PROGRAMS.iter().enumerate() {
            assert!(name.len() == 16 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{name}");
            assert!(!PROGRAMS[..n].contains(name), "{name} twice");
        }
    }

    /// A listed program is translated, and cached, as with `WINMAC_FAST_LEGACY_MUL=0`; no other program changes, and
    /// nothing changes where that switch is off.
    #[test]
    fn only_the_listed_programs_keep_the_rule() {
        let key = crate::shader_cache::translation_build;
        let slow = Options { fast_math: true, dxil_fast_math: true, ..Options::default() };
        let fast = Options { fast_legacy_mul: true, ..slow };
        assert_ne!(key(fast), key(slow));
        for name in PROGRAMS {
            assert_eq!(key(keep_rule(fast, &[hash(name)])), key(slow), "{name}");
            assert_eq!(key(keep_rule(slow, &[hash(name)])), key(slow), "{name}");
        }
        let other = hash("0123456789abcdef");
        assert_eq!(key(keep_rule(fast, &[other])), key(fast));
        // A pair translated together, and a mesh program alone.
        assert_eq!(key(keep_rule(fast, &[other, hash(PROGRAMS[0])])), key(slow));
        assert_eq!(key(keep_rule(fast, &[other, other])), key(fast));
        assert_eq!(key(keep_rule(fast, &[other, None])), key(fast));
    }
}
