//! mac: the hair's colour rows are read as their copy is recorded (`WINMAC_HAIR_ROWS=1`; off by default; native Metal).
//!
//! Each frame the title copies two small textures from a buffer, a row for each character's hair, and the resolve of
//! the hair looks its colours up there by the character's row. Which row is whose changes as characters come and go. A
//! copy from a buffer reads title memory when the GPU runs it (`crate::list::metal`, `copy_region_inner`), and by then
//! the title may have written its next frame's rows there: this frame's hair then takes the next frame's rows, and
//! flashes in another colour. With the switch those rows are read while the list is recorded, into memory of the list's
//! own, and the copy takes them from there.
//!
//! Only copies into the two textures are changed. The hair's resolve names them in its descriptor table ([`note`]);
//! until it has run once, and for every other texture, a copy is as without the switch.
//!
//! The finding, the programs and the places in their table are from earlier GPL-3.0-or-later projects (see NOTICE).

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, Once, OnceLock};

/// The eight versions of the resolve that writes the hair into the G-buffer, by the first 16 hex digits of their container's BLAKE3.
const RESOLVE: [&str; 8] = [
    "1c8165626a581de4",
    "0ccc14877cbec21e",
    "a83a0864ccef9b67",
    "738350c1a01b713a",
    "d240837d597ce9d1",
    "f7fecc64e2b98ed5",
    "0c0380d9ec648626",
    "54bcc8478432ba15",
];

/// Where the views of the two textures are in the resolve's first table (root slot 0), in bytes.
pub(crate) const VIEWS_AT: [u64; 2] = [31 * 32, 32 * 32];

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_HAIR_ROWS");
        if on {
            tracing::info!("WINMAC_HAIR_ROWS=1: the hair's colour rows are read as their copy is recorded, once a resolve of the hair has named their textures");
        }
        on
    })
}

/// The two textures, by the address of their object, as the last resolve named them (0: not yet).
struct Rows {
    /// Read without the lock (every copy from a buffer into a texture asks), written with it.
    textures: [AtomicUsize; 2],
    /// Goes up with each release of a resource, so that a texture looked up just before its release is not named
    /// after it.
    releases: Mutex<u64>,
}

static ROWS: Rows = Rows::new();

impl Rows {
    const fn new() -> Rows {
        Rows { textures: [const { AtomicUsize::new(0) }; 2], releases: Mutex::new(0) }
    }

    fn releases(&self) -> MutexGuard<'_, u64> {
        self.releases.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Names the textures `look_up` finds (one it does not find stays as it was). It runs outside our lock, since
    /// descriptors have their own; if a resource was released meanwhile, once more, and then not at all.
    fn note(&self, mut look_up: impl FnMut() -> [Option<usize>; 2]) -> [Option<usize>; 2] {
        for _ in 0..2 {
            let before = *self.releases();
            let found = look_up();
            let releases = self.releases();
            if *releases == before {
                for (kept, new) in self.textures.iter().zip(found) {
                    if let Some(new) = new {
                        kept.store(new, Relaxed);
                    }
                }
                return found;
            }
        }
        [None; 2]
    }

    fn holds(&self, texture: usize) -> bool {
        texture != 0 && self.textures.iter().any(|t| t.load(Relaxed) == texture)
    }

    /// Another object may be made at the address of a released one.
    fn forget(&self, resource: usize) {
        let mut releases = self.releases();
        *releases += 1;
        for t in self.textures.iter().filter(|t| t.load(Relaxed) == resource) {
            t.store(0, Relaxed);
        }
    }
}

/// The compute program `hash` is about to run: if it is a resolve of the hair, the textures `look_up` finds at
/// [`VIEWS_AT`] hold the rows. The log says once whether both were found, and once if not.
pub(crate) fn note(hash: &str, look_up: impl FnMut() -> [Option<usize>; 2]) {
    if !RESOLVE.contains(&hash) {
        return;
    }
    static SAID: [Once; 2] = [const { Once::new() }; 2];
    let found = ROWS.note(look_up);
    let both = found.iter().all(Option::is_some);
    SAID[usize::from(both)].call_once(|| {
        if both {
            tracing::info!(program = hash, "WINMAC_HAIR_ROWS: a resolve of the hair names its two textures of colour rows");
        } else {
            tracing::warn!(program = hash, ?found, "WINMAC_HAIR_ROWS: a resolve of the hair does not name both textures of colour rows; copies into the missing one are not changed");
        }
    });
}

/// Whether a copy from a buffer into `texture` is of the hair's rows, to be read as it is recorded. Never without the
/// switch: no resolve is looked at then.
pub(crate) fn read_at_recording(texture: usize) -> bool {
    ROWS.holds(texture)
}

/// Such a copy was recorded, with its rows read, or, where that could not be, as without the switch. Each said once.
pub(crate) fn recorded(read: bool, bytes: u64) {
    static SAID: [Once; 2] = [const { Once::new() }; 2];
    SAID[usize::from(read)].call_once(|| {
        if read {
            tracing::info!(bytes, "WINMAC_HAIR_ROWS: colour rows read as their copy is recorded");
        } else {
            tracing::warn!(bytes, "WINMAC_HAIR_ROWS: colour rows could not be read as their copy is recorded; the GPU reads them as without the switch");
        }
    });
}

/// The title released `resource`.
pub(crate) fn forget(resource: usize) {
    if on() {
        ROWS.forget(resource);
    }
}

/// Has `texture` hold rows in a test, until [`forget_in_test`].
#[cfg(test)]
pub(crate) fn name_in_test(texture: usize) {
    ROWS.note(|| [Some(texture), None]);
}

#[cfg(test)]
pub(crate) fn forget_in_test(texture: usize) {
    ROWS.forget(texture);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_textures_the_last_resolve_named_hold_rows() {
        let rows = Rows::new();
        assert!(!rows.holds(0) && !rows.holds(0x10), "none before the first resolve");
        rows.note(|| [Some(0x10), Some(0x20)]);
        assert!(rows.holds(0x10) && rows.holds(0x20) && !rows.holds(0x30) && !rows.holds(0));
        // One not found stays as it was; one made again is the new one.
        rows.note(|| [None, None]);
        assert!(rows.holds(0x10) && rows.holds(0x20));
        rows.note(|| [Some(0x40), None]);
        assert!(rows.holds(0x40) && rows.holds(0x20) && !rows.holds(0x10));
    }

    #[test]
    fn a_released_texture_holds_no_rows_until_it_is_named_again() {
        let rows = Rows::new();
        rows.note(|| [Some(0x10), Some(0x20)]);
        rows.forget(0x30);
        rows.forget(0x10);
        assert!(!rows.holds(0x10) && rows.holds(0x20));
        rows.note(|| [Some(0x10), None]);
        assert!(rows.holds(0x10));
    }

    #[test]
    fn a_texture_released_while_it_is_looked_up_is_not_named() {
        let rows = Rows::new();
        let mut looks = 0;
        rows.note(|| {
            looks += 1;
            if looks == 1 {
                rows.forget(0x90);
                return [Some(0x90), Some(0xa0)];
            }
            [None, Some(0xa0)]
        });
        assert_eq!(looks, 2);
        assert!(!rows.holds(0x90) && rows.holds(0xa0));
        rows.note(|| {
            rows.forget(0xb0);
            [Some(0xb0), None]
        });
        assert!(!rows.holds(0xb0));
    }

    #[test]
    fn only_a_resolve_of_the_hair_is_looked_at() {
        for (n, h) in RESOLVE.iter().enumerate() {
            assert!(h.len() == 16 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{h}");
            assert!(!RESOLVE[..n].contains(h), "{h} twice");
        }
        note("9a33a94e28209a2f", || unreachable!("another program's table"));
        note("1c81", || unreachable!("a part of a hash"));
    }
}
