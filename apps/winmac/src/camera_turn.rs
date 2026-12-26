//! The camera's whole turn between two frames (`WINMAC_FULL_CAMERA_TURN=1`),
//! for the supported build only; from earlier GPL-3.0-or-later projects (see
//! NOTICE).
//!
//! The title derives the motion of what stands still from the last frame's
//! camera and this one's. When the turn between them is above about 330
//! degrees a second it first turns the last camera towards this one, so in a
//! fast mouse turn the motion it gives is far too short. Whatever takes the
//! last picture along by that motion (the upscaler, generated frames) then
//! leaves a trail behind. With the switch the jump to that step is left out,
//! the way a slow turn goes; nothing else of the function changes.

/// `ja` to the step that holds the turn back.
const JUMP: u32 = 0x87_52D4;
const HAS: [u8; 6] = [0x0F, 0x87, 0x26, 0x03, 0x00, 0x00];
const GETS: [u8; 6] = [0x90; 6];

fn wanted(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

/// Leaves the limit out if the switch asks for it and the bytes are the
/// supported build's; before any title thread runs.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn install(base: usize, size_of_image: usize) {
    if !wanted(std::env::var("WINMAC_FULL_CAMERA_TURN").ok().as_deref()) {
        return;
    }
    #[cfg(windows)]
    // (`patch_code` compares the bytes before it writes.)
    if JUMP as usize + HAS.len() <= size_of_image && winmac_loader::patch_code(base as u64, JUMP, &HAS, &GETS) {
        println!("camera turn    whole in the motion vectors (WINMAC_FULL_CAMERA_TURN=1)");
    } else {
        println!("camera turn    left as it is: title+{JUMP:#x} is not as expected");
    }
    #[cfg(not(windows))]
    let _ = (base, size_of_image);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_forward_jump_becomes_as_many_nops() {
        assert_eq!(HAS[..2], [0x0F, 0x87], "ja rel32");
        assert_eq!(i32::from_le_bytes(HAS[2..].try_into().unwrap()), 0x326, "past the step, forward");
        assert_eq!((HAS.len(), GETS), (GETS.len(), [0x90; 6]));
    }

    #[test]
    fn only_a_clear_yes_turns_it_on() {
        assert!([Some("1"), Some(" on "), Some("TRUE")].into_iter().all(wanted));
        assert!([None, Some(""), Some("0"), Some("off"), Some("2")].into_iter().all(|v| !wanted(v)));
    }
}
