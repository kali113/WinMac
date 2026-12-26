//! `WINMAC_PRO_LOOK=1`: more of the title's own picture settings on top of Series X (the list is `winmac-hle`'s
//! `pro_look`), and with it [`crate::full_reflections`] where rays are traced. Off unless asked.
//! Plain std, so its tests run everywhere.

use std::sync::OnceLock;

/// Whether the look is asked for (read once).
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("WINMAC_PRO_LOOK").is_ok_and(|v| v.trim() == "1"))
}

/// Whether this run traces the title's rays: on the GPU's ray-tracing hardware, or over the title's own structures.
pub fn rays() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let of = |name| std::env::var(name).ok();
        traced(of("WINMAC_METAL_RT").as_deref(), of("WINMAC_BVH_BUILDER").as_deref())
    })
}

/// The launcher's lighting modes: `RAYS=1` sets `WINMAC_METAL_RT=only`; `compute` and `hybrid` let the title's own
/// structure builder run (`WINMAC_BVH_BUILDER`), without which nothing else traces.
fn traced(metal: Option<&str>, builder: Option<&str>) -> bool {
    metal.is_some_and(|v| v.trim() == "only") || builder.is_some_and(|v| matches!(v.trim(), "1" | "keep"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rays_are_traced_as_the_launchers_modes_say() {
        assert!(!traced(None, None), "RAYS=0");
        assert!(traced(Some("only"), None), "RAYS=1");
        assert!(traced(None, Some("1")), "RAYS=compute");
        assert!(traced(Some("1"), Some("1")), "RAYS=hybrid");
        assert!(!traced(Some("1"), None), "WINMAC_METAL_RT=1 is ignored without the builder");
    }
}
