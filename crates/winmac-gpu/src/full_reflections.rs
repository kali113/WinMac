//! `WINMAC_FULL_REFLECTIONS`: ray-traced reflections at the full render size.
//!
//! The title traces them at half the render size on every level of its quality table that a console uses.
//! `1` has `apps/winmac` (`gi_ultra`) give those levels the full size at start, and the shader cache translate the
//! five programs that need it (`winmac_shader::emit::with_full_reflections`) for either size. `0` leaves the title's
//! size. Unset, it is on with `WINMAC_PRO_LOOK=1` where rays are traced ([`crate::pro_look`]), else off.
//! Plain std, so its test runs everywhere.

use std::sync::OnceLock;

/// Whether reflections are asked for at the full render size (read once).
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let look = crate::pro_look::on() && crate::pro_look::rays();
        let on = wanted(std::env::var("WINMAC_FULL_REFLECTIONS").ok().as_deref(), look);
        if on {
            tracing::info!("WINMAC_FULL_REFLECTIONS: reflections are traced at the full render size");
        }
        on
    })
}

fn wanted(value: Option<&str>, look: bool) -> bool {
    match value.map(str::trim) {
        None | Some("") => look,
        Some(v) => v == "1",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_unless_asked_and_the_players_value_wins_over_the_look() {
        assert!(!wanted(None, false) && !wanted(Some(""), false) && !wanted(Some("0"), false) && wanted(Some(" 1 "), false));
        assert!(wanted(None, true) && wanted(Some(""), true) && !wanted(Some("0"), true) && wanted(Some("1"), true));
    }
}
