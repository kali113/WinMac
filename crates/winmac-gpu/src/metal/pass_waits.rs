//! `WINMAC_MTL4_PASS_WAITS=1|2` (off unless set; needs the Metal 4 queue and `WINMAC_METAL_SCOPED_BARRIERS`):
//! which of the title's barriers the vertex work of a pass waits for.
//!
//! An Apple GPU runs a pass in two halves, the vertex, object and mesh programs of its draws and then the pixels.
//! Without the switch both wait for all compute work before the pass. A D3D12 barrier says which stages wait, and most
//! of the title's are for pixel programs or for compute only. Here each barrier group is read for that, and the ones no
//! vertex work waits for are marked ([`FRAGMENT_ONLY`]). The bridge (`tools/metal/bridge/pass-waits.h`) then holds the
//! pixels as before and the vertex work only for the others and for WinMac's own work.
//!
//! D3D12 states nothing between two ExecuteCommandLists calls (the first is over, for the second), so the first pass
//! after one waits as a whole: the bridge does so at the start of a submission, [`BOUNDARY`] says it between two joined.
//!
//! `1` goes by the stages a barrier names. `2` also by the access: one whose access after is only a render or depth
//! target's, a copy's or a resolve's is not for vertex work, whatever stages it names.

// Its callers are Windows only; the tests run everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

/// `K_BARRIER` flag: no vertex work waits for it.
pub(crate) const FRAGMENT_ONLY: u64 = 1 << 9;
/// `K_BARRIER` flag: vertex work waits for everything before, not only for the stages named.
pub(crate) const VERTEX_ALL: u64 = 1 << 10;
/// Two joined submissions meet: no stage waits for another here, the next pass waits as a whole.
pub(crate) const BOUNDARY: [u64; 2] = [K_BARRIER | 2 << 16, VERTEX_ALL];

/// `Kind::Barrier` (`super::stream`).
const K_BARRIER: u64 = 2;
const SYNC_SPLIT: u32 = 0x8000_0000;
/// PIXEL_SHADING, DEPTH_STENCIL, RENDER_TARGET, COMPUTE_SHADING, RAYTRACING, COPY, RESOLVE, CLEAR_UNORDERED_ACCESS_VIEW
/// and the three of acceleration structures. All others may be vertex work: ALL, DRAW, INDEX_INPUT, VERTEX_SHADING,
/// EXECUTE_INDIRECT, ALL_SHADING, NON_PIXEL_SHADING, and any not known here.
const SYNC_NOT_VERTEX: u32 =
    0x10 | 0x20 | 0x40 | 0x80 | 0x100 | 0x200 | 0x400 | 0x4000 | 0x8000 | 0x80_0000 | 0x100_0000;
/// RENDER_TARGET, DEPTH_STENCIL_WRITE and READ, COPY_DEST and SOURCE, RESOLVE_DEST and SOURCE,
/// RAYTRACING_ACCELERATION_STRUCTURE_WRITE.
const ACCESS_NOT_VERTEX: u32 = 0x8 | 0x20 | 0x40 | 0x400 | 0x800 | 0x1000 | 0x2000 | 0x8000;

/// The switch: 0 (off), 1 or 2.
pub(crate) fn mode() -> u8 {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| rule(std::env::var("WINMAC_MTL4_PASS_WAITS").ok().as_deref()))
}

/// The bridge reads the same two values.
fn rule(value: Option<&str>) -> u8 {
    match value {
        Some("1") => 1,
        Some("2") => 2,
        _ => 0,
    }
}

/// Whether vertex, mesh, index or indirect argument reads may be what waits for a record.
fn reaches_vertices(sync_after: u32, access_after: u32, by_access: bool) -> bool {
    // NONE: nothing uses the resource before the submission ends. SPLIT: the record of the other half says what waits.
    if sync_after == 0 || sync_after == SYNC_SPLIT {
        return false;
    }
    if sync_after & !SYNC_NOT_VERTEX == 0 {
        return false;
    }
    !(by_access && access_after != 0 && access_after & !ACCESS_NOT_VERTEX == 0)
}

/// The flag for a group's barrier. `records`: of each, whether it is one that orders nothing by itself (between two
/// reads, or without a stage before), the stages and the access after.
pub(crate) fn flag(mode: u8, records: impl Iterator<Item = (bool, u32, u32)>) -> u64 {
    let mut flag = FRAGMENT_ONLY;
    for (noop, sync_after, access_after) in records {
        if reaches_vertices(sync_after, access_after, mode == 2) {
            if noop {
                // Which work wrote what it reads, an earlier barrier said, perhaps to the pixels only.
                return VERTEX_ALL;
            }
            flag = 0;
        }
    }
    flag
}

/// The flags of two barriers that become one.
pub(crate) fn merged(a: u64, b: u64) -> u64 {
    ((a | b) & !FRAGMENT_ONLY) | (a & b & FRAGMENT_ONLY)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIXEL: u32 = 0x10;
    const VERTEX: u32 = 0x8;
    const COMPUTE: u32 = 0x80;
    const READ: u32 = 0x80;

    #[test]
    fn off_unless_one_or_two() {
        for v in [None, Some(""), Some("0"), Some("3"), Some("on")] {
            assert_eq!(rule(v), 0, "{v:?}");
        }
        assert_eq!((rule(Some("1")), rule(Some("2"))), (1, 2));
    }

    #[test]
    fn stages_that_may_be_vertex_work() {
        for sync in [0x1, 0x2, 0x4, VERTEX, 0x800, 0x1000, 0x2000, 0x4000_0000, PIXEL | VERTEX, 0x8000_0001] {
            assert!(reaches_vertices(sync, READ, false), "{sync:#x}");
            assert!(reaches_vertices(sync, READ, true), "{sync:#x}");
        }
        for sync in [0, PIXEL, 0x20, 0x40, COMPUTE, 0x100, 0x200, 0x400, 0x8000, 0x4000, SYNC_SPLIT, PIXEL | COMPUTE] {
            assert!(!reaches_vertices(sync, READ, false), "{sync:#x}");
        }
    }

    /// The access narrows it with `2` only, and never one that is unknown or COMMON.
    #[test]
    fn a_target_is_not_vertex_work() {
        const ALL: u32 = 0x1;
        for access in [0x8, 0x20, 0x40, 0x400, 0x1000, 0x8 | 0x40] {
            assert!(reaches_vertices(ALL, access, false));
            assert!(!reaches_vertices(ALL, access, true), "{access:#x}");
        }
        for access in [0, 0x1, 0x2, 0x4, 0x10, READ, 0x200, 0x8 | READ, 0x8000_0000] {
            assert!(reaches_vertices(ALL, access, true), "{access:#x}");
        }
    }

    #[test]
    fn a_group_is_as_strict_as_its_strictest_record() {
        let one = |records: &[(bool, u32, u32)]| flag(1, records.iter().copied());
        assert_eq!(one(&[(false, PIXEL, READ), (false, COMPUTE, READ)]), FRAGMENT_ONLY);
        assert_eq!(one(&[(false, PIXEL, READ), (false, VERTEX, READ)]), 0);
        // Compute wrote it, a barrier gave it to the pixels, this one gives it to the vertices: read to read.
        assert_eq!(one(&[(true, VERTEX, READ)]), VERTEX_ALL);
        assert_eq!(one(&[(false, VERTEX, READ), (true, VERTEX, READ), (false, PIXEL, READ)]), VERTEX_ALL);
        assert_eq!(one(&[(true, PIXEL, READ)]), FRAGMENT_ONLY);
    }

    #[test]
    fn two_barriers_in_one_keep_the_stricter() {
        assert_eq!(merged(0x181 | FRAGMENT_ONLY, 0x22 | FRAGMENT_ONLY), 0x1a3 | FRAGMENT_ONLY);
        assert_eq!(merged(0x181 | FRAGMENT_ONLY, 0x22), 0x1a3);
        assert_eq!(merged(0x181, 0x22 | VERTEX_ALL), 0x1a3 | VERTEX_ALL);
        // Without the switch neither flag is there: as before.
        assert_eq!(merged(0x181, 0x22), 0x1a3);
    }
}
