//! The light probes' spacing after the finest quality of global illumination
//! (`WINMAC_PROBE_SPACING_FIX=1`), for the supported build only; from earlier
//! GPL-3.0-or-later projects (see NOTICE).
//!
//! The probes that gather light have two grids: rays go out from one, and the
//! filters behind them work on a second that may be finer. The second one's
//! spacing is the quality's own number, held to a limit of 32, and the title
//! writes the outcome over the limit. Every quality has 32 but the finest,
//! which has 8. So once the finest was chosen, the second grid stays at 8
//! for every quality until the title is started again: sixteen times the
//! probes that rays go out for, which costs graphics time and leaves shade
//! dark and dotted. (No console lets the player choose while it runs.) With
//! the switch the limit is a number in the code, which nothing writes over;
//! a session that never had the finest quality runs exactly as before.

/// `mov r15d, [rip+04C65C42h]`: the read of the limit.
const LIMIT_READ: u32 = 0x1EE_803F;
const HAS: [u8; 7] = [0x44, 0x8B, 0x3D, 0x42, 0x5C, 0xC6, 0x04];
/// `mov r15d, 32` and a `nop`.
const GETS: [u8; 7] = [0x41, 0xBF, 32, 0, 0, 0, 0x90];

fn wanted(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

/// Makes the limit a constant if the switch asks for it and the bytes are the
/// supported build's; before any title thread runs.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn install(base: usize, size_of_image: usize) {
    if !wanted(std::env::var("WINMAC_PROBE_SPACING_FIX").ok().as_deref()) {
        return;
    }
    #[cfg(windows)]
    // (`patch_code` compares the bytes before it writes.)
    if LIMIT_READ as usize + HAS.len() <= size_of_image
        && winmac_loader::patch_code(base as u64, LIMIT_READ, &HAS, &GETS)
    {
        println!("probe spacing  no longer kept from the finest quality (WINMAC_PROBE_SPACING_FIX=1)");
    } else {
        println!("probe spacing  left as it is: title+{LIMIT_READ:#x} is not as expected");
    }
    #[cfg(not(windows))]
    let _ = (base, size_of_image);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_read_and_the_constant_fill_the_same_register() {
        // REX.R and REX.B name r15 in the two forms; both are seven bytes.
        assert_eq!((HAS[0], HAS[1], HAS[2] >> 3 & 7), (0x44, 0x8B, 7), "mov r15d, [rip+disp32]");
        assert_eq!((GETS[0], GETS[1], GETS[6]), (0x41, 0xB8 + 7, 0x90), "mov r15d, imm32; nop");
        assert_eq!(u32::from_le_bytes(GETS[2..6].try_into().unwrap()), 32);
        assert_eq!(HAS.len(), GETS.len());
    }

    #[test]
    fn the_read_is_of_the_words_the_outcome_is_written_over() {
        let at = LIMIT_READ + HAS.len() as u32 + u32::from_le_bytes(HAS[3..].try_into().unwrap());
        assert_eq!(at, 0x6B4_DC88);
    }

    #[test]
    fn only_a_clear_yes_turns_it_on() {
        assert!([Some("1"), Some(" on "), Some("TRUE")].into_iter().all(wanted));
        assert!([None, Some(""), Some("0"), Some("off"), Some("2")].into_iter().all(|v| !wanted(v)));
    }
}
