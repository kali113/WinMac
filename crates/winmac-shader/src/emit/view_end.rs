//! Scalar buffer reads that stop at the view's end, for the programs that count on it.
//!
//! The console's range check gives 0 for a dword past the end of a view, and so does D3D12. On Metal nothing does
//! where the converter's bounds checks are off (`WINMAC_METAL_BOUNDS=0`, the default on Apple families 9 and 10):
//! the read takes what lies behind the view in memory.
//!
//! The two pixel programs of a makeup's blur into the decoration atlas (`PS_GaussianSeparableHorizontalRGBA`, once
//! across and once down) do count on it. They take their number of steps from a constant, at most 97, and read an
//! (offset, weight) pair for each at `8 * i` of a buffer, whatever its size. With fewer pairs in the view than
//! steps the rest must weigh nothing. Read from behind the view they weigh something, and the decoration's alpha
//! covers the whole face: one makeup leaves it near black.
//!
//! In these programs a scalar load of a resource's view at an offset the code works out asks the view for its size
//! and gives 0 for each dword past it. Nothing changes unless [`with_view_ends`] asks (`WINMAC_MAKEUP_FIX`,
//! `winmac-gpu`). Ported from earlier GPL-3.0-or-later projects (see NOTICE), which bound the view another way.

use std::cell::Cell;

/// The programs, by the first 16 hex digits of their container's BLAKE3 (as the shader cache names them).
const PROGRAMS: [&str; 2] = ["fd67a8f1ed9dbd52", "99c77b686a2d332c"];

thread_local! {
    /// Whether this thread's translations bound such reads.
    static ON: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f` with the reads bounded or not in what it translates; the setting before is put back when `f` returns
/// or unwinds.
pub fn with_view_ends<R>(on: bool, f: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            ON.set(self.0);
        }
    }
    let _restore = Restore(ON.replace(on));
    f()
}

/// Whether the program whose container has the BLAKE3 `hash` (its first 16 hex digits) is one of them: the shader
/// cache keys its translation apart.
pub fn view_ends_for(hash: &str) -> bool {
    PROGRAMS.contains(&hash)
}

/// Whether the program being lowered has its reads bounded.
pub(super) fn on() -> bool {
    ON.get()
}
