//! `WINMAC_FULL_REFLECTIONS`: ray-traced reflections at the full render size.
//!
//! The title traces them at half the render size on every level of its quality table that a console uses.
//! `1` has `apps/winmac` (`gi_ultra`) give those levels the full size at start, and the shader cache translate the
//! five programs that need it (`winmac_shader::emit::with_full_reflections`) for either size. `0` leaves the title's
//! size, as without it.
//! Plain std, so its test runs everywhere.

use std::sync::OnceLock;

/// Whether reflections are asked for at the full render size (read once).
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = wanted(std::env::var("WINMAC_FULL_REFLECTIONS").ok().as_deref());
        if on {
            tracing::info!("WINMAC_FULL_REFLECTIONS: reflections are traced at the full render size");
        }
        on
    })
}

fn wanted(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_unless_asked() {
        assert!(!wanted(None) && !wanted(Some("")) && !wanted(Some("0")) && wanted(Some(" 1 ")));
    }
}
