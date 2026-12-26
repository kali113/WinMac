//! Ultra GI reflection range repair for the supported build.
//!
//! Covered by `NOTICE` for earlier GPL-3.0-or-later sources.
//! Each frame reset computes reciprocals of the three range lengths; the
//! unused Ultra preset ships with three zero denominators.
//!
//! The same table says at which levels reflections are traced at half the render size: every one but Ultra, by three
//! switches, one for each kind of surface. `WINMAC_FULL_REFLECTIONS=1` clears them, so that a level below Ultra traces
//! at the full size without Ultra's other costs. From an earlier GPL-3.0-or-later project (see NOTICE). The five
//! programs that have to know are the shader cache's (`winmac_gpu::full_reflections`).

pub(super) const TABLE: usize = 0x06b4_d760;
const ROW: usize = 0x100;
pub(super) const SIZE: usize = ROW * 4;
const RANGES: [usize; 3] = [0x80, 0x90, 0xa0];
const SHIPPED: [[f32; 4]; 4] = [
    [0.5, 1.0, 0.5, 0.5],
    [0.75, 1.0, 0.75, 0.75],
    [0.0, 0.25, 0.0, 0.0],
    [1.0; 4],
];

/// Validate all twelve entries before changing the table. Uses the console's
/// Medium ranges without touching Ultra's resolution or ray count.
pub(super) fn repair(table: &mut [u8]) -> bool {
    if table.len() != SIZE {
        return false;
    }
    for (row, expected) in SHIPPED.iter().enumerate() {
        for range in RANGES {
            for (word, value) in expected.iter().enumerate() {
                let at = row * ROW + range + word * 4;
                if table[at..at + 4] != value.to_le_bytes() {
                    return false;
                }
            }
        }
    }
    for range in RANGES {
        let start = ROW + range;
        table.copy_within(start..start + 16, 3 * ROW + range);
    }
    true
}

/// Where a level's three switches for half size lie in its row.
const HALF_SIZE: usize = 0x20;
const HALF: [u8; 12] = [1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0];
const FULL: [u8; 12] = [0; 12];

/// Has every level trace its reflections at the full render size. Nothing unless all four rows are the shipped ones.
fn full_size(table: &mut [u8]) -> bool {
    let at = |row: usize| row * ROW + HALF_SIZE..row * ROW + HALF_SIZE + HALF.len();
    let ranges = |row: usize| {
        RANGES.iter().all(|r| SHIPPED[row].iter().enumerate().all(|(w, v)| table[row * ROW + r + 4 * w..][..4] == v.to_le_bytes()))
    };
    // (Ultra's ranges may be repaired already.)
    if table.len() != SIZE || !(0..3).all(|row| table[at(row)] == HALF && ranges(row)) || table[at(3)] != FULL {
        return false;
    }
    (0..3).for_each(|row| table[at(row)].copy_from_slice(&FULL));
    true
}

/// Repairs the three zero-length Ultra GI ranges in the mapped image at `base`
/// before any title thread runs, and gives every level reflections at the full
/// size where `WINMAC_FULL_REFLECTIONS=1` asks.
#[cfg(windows)]
pub(super) fn install(base: usize, size_of_image: usize) {
    if TABLE + SIZE > size_of_image {
        return;
    }
    if winmac_gpu::full_reflections::on() {
        // SAFETY: verified within the mapped image; read into a copy.
        let orig = unsafe { std::slice::from_raw_parts((base + TABLE) as *const u8, SIZE).to_vec() };
        let mut copy = orig.clone();
        if !full_size(&mut copy) {
            println!("reflections    left at the title's own size: its quality table is not the one known (WINMAC_FULL_REFLECTIONS)");
        } else if winmac_loader::patch_code(base as u64, TABLE as u32, &orig, &copy) {
            println!("reflections    traced at the full render size (WINMAC_FULL_REFLECTIONS=1)");
        } else {
            println!("reflections    left at the title's own size: the table could not be written (WINMAC_FULL_REFLECTIONS)");
        }
    }
    let ptr = (base + TABLE) as *const u8;
    // SAFETY: verified within the mapped image; read into a scratch copy first.
    let orig = unsafe { std::slice::from_raw_parts(ptr, SIZE).to_vec() };
    let mut copy = orig.clone();
    if !repair(&mut copy) {
        return;
    }
    if winmac_loader::patch_code(base as u64, TABLE as u32, &orig, &copy) {
        tracing::info!("gi_ultra: repaired three zero-length Ultra GI ranges at title+{TABLE:#x}");
    } else {
        tracing::warn!("gi_ultra: could not patch Ultra GI table");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> [u8; SIZE] {
        let mut table = [0xa5; SIZE];
        for (row, values) in SHIPPED.iter().enumerate() {
            for range in RANGES {
                for (word, value) in values.iter().enumerate() {
                    let at = row * ROW + range + word * 4;
                    table[at..at + 4].copy_from_slice(&value.to_le_bytes());
                }
            }
        }
        table
    }

    #[test]
    fn only_the_three_empty_ultra_ranges_change() {
        let mut table = fixture();
        let old = table;
        assert!(repair(&mut table));
        for offset in 0..SIZE {
            let expected = if (0x380..0x3b0).contains(&offset) {
                old[offset - 2 * ROW]
            } else {
                old[offset]
            };
            assert_eq!(table[offset], expected);
        }
        for range in RANGES {
            let at = 3 * ROW + range;
            let read = |i: usize| f32::from_le_bytes(table[i..i + 4].try_into().unwrap());
            assert_eq!((read(at + 4) - read(at)).recip(), 4.0);
        }
        let repaired = table;
        assert!(!repair(&mut table));
        assert_eq!(table, repaired);
    }

    #[test]
    fn full_size_clears_the_switches_of_the_three_lower_levels_alone() {
        let mut table = fixture();
        assert!(!full_size(&mut table), "not the shipped switches");
        for row in 0..4 {
            table[row * ROW + HALF_SIZE..][..12].copy_from_slice(if row < 3 { &HALF } else { &FULL });
        }
        let shipped = table;
        assert!(full_size(&mut table));
        for (at, (a, b)) in shipped.iter().zip(&table).enumerate() {
            let switch = at / ROW < 3 && (HALF_SIZE..HALF_SIZE + 12).contains(&(at % ROW));
            assert_eq!(*b, if switch { 0 } else { *a }, "{at:#x}");
        }
        // Once, and in either order with the repair.
        assert!(!full_size(&mut table));
        assert!(repair(&mut table));
        let mut other = shipped;
        assert!(repair(&mut other) && full_size(&mut other));
        assert_eq!(other, table);
        // Any other switch or range: nothing.
        for at in [HALF_SIZE, ROW + HALF_SIZE + 4, 3 * ROW + HALF_SIZE, 2 * ROW + 0x90] {
            let mut odd = shipped;
            odd[at] ^= 1;
            let before = odd;
            assert!(!full_size(&mut odd) && odd == before, "{at:#x}");
        }
        assert!(!full_size(&mut table[..SIZE - 1]));
    }

    #[test]
    fn unexpected_or_truncated_tables_remain_intact() {
        let mut table = fixture();
        assert!(!repair(&mut table[..SIZE - 1]));
        assert_eq!(table, fixture());
        for row in 0..4 {
            for range in RANGES {
                let mut table = fixture();
                table[row * ROW + range + 15] ^= 0x80;
                let before = table;
                assert!(!repair(&mut table));
                assert_eq!(table, before);
            }
        }
    }
}
