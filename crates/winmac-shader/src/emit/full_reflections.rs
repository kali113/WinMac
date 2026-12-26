//! Reflections traced at the full render size (`WINMAC_FULL_REFLECTIONS`): what five of the title's programs need
//! for it.
//!
//! The title traces its ray-traced reflections at half the render size, but for a level of its quality table that no
//! console uses. `apps/winmac` (`gi_ultra`) changes the table; these five programs then have to be right at the full
//! size too, which the title's builds are not (stripes every 8 pixels, reflections that stay behind, and a colour
//! taken from another place). Ported from earlier GPL-3.0-or-later projects (see NOTICE), which credit aqu1nex, Nerr,
//! zeldapkmn, MarkPorohnja and PoolBoyVI for them, by the mechanism of [`super::water`]: stretches of the console code
//! are replaced before anything reads the program, each program known by the length and the FNV-1a of its code, so
//! another build of it is left as it is.
//!
//! **At half size every program does what the title's code does:** each takes the size from the constants it is given
//! and only then goes the other way. So a program changed with the table left alone gives the same picture.
//!
//! - The two temporal resolves ([`OPAQUE_RESOLVE`], [`ALPHA_RESOLVE`]) keep the reflection texels around their 8x8
//!   pixels in shared memory: 8x8 of them, which at half size is the group's 4x4 and two more on each side. At full
//!   size it takes 12x12, so the pixels of the group's last two columns and rows read entries nothing wrote or
//!   another texel's. The cache gets 16 entries a column in place of 8, filled in three passes in place of one:
//!   colours at 260 + 12 * entry as before, positions behind them at 3332 + 4 * entry, 4,608 bytes in place of 1,536.
//! - The two spatial filters ([`FILTER_STD`], [`FILTER`]) store a texel's colour at its 2x2 pixels, `(2x + i, 2y +
//!   j)`, also where a texel is a pixel; there it is stored at the texel. And they are run once for each 16x16 tile
//!   with the tile's corner halved, at either size, which at full size filters a quarter of the picture: a group then
//!   makes four passes, one for each 8x8 of its tile.
//! - The water's resolve ([`WATER_RESOLVE`]) gets one group a tile at half size and four at full. Its texel's place,
//!   its history and its last three stores (the other pixels of a half-size texel) follow the size.
//!
//! Nothing changes unless [`with_full_reflections`] asks.

use std::cell::Cell;

use crate::NativeProgram;
use crate::native::StageIo;

const S_NOP: u32 = 0xBF80_0000;

/// The bytes `from..to` become `words`, then `s_nop` up to `to`.
struct Edit {
    from: usize,
    to: usize,
    words: &'static [u32],
}

const fn e(from: usize, to: usize, words: &'static [u32]) -> Edit {
    Edit { from, to, words }
}

struct Program {
    /// The first 16 hex digits of the container's BLAKE3, as the shader cache names it.
    hash: &'static str,
    /// The length and the FNV-1a of its code as stored.
    len: usize,
    fnv: u64,
    /// The shared memory it needs, where that is more than its header asks for.
    lds_bytes: Option<u32>,
    edits: &'static [Edit],
}

/// CS_TemporalResolve2_Water. `s75` is 1 at half size and 2 at full, `s96` the shift from a texel to its pixel. The
/// history candidates (0x11e5c) are pixels: they are halved only where the previous frame's pixel is made again.
/// The first store is the thread's own pixel, the three after it belong to a half-size texel alone.
const WATER_RESOLVE: Program = Program {
    hash: "9a33a94e28209a2f",
    len: 78_528,
    fnv: 0x50dd_1599_dd20_8467,
    lds_bytes: None,
    edits: &[
        e(0x88, 0xe0, &[
            0x9007_814B, // s7 = s75 >> 1 (half: 0, full: 1)
            0x8F08_8107, // s8 = s7 << 1
            0x9006_080A, // s6 = group >> s8
            0x8111_C110, // s17 = s16 - 1 (s16 = s75 * s75: the groups of a tile)
            0x8711_110A, // s17 = group & s17
            0x81E0_0781, // s96 = 1 - s7
        ]),
        e(0x1d0, 0x1d8, &[
            0x3402_1660, // v1 = v11 << s96
            0x3400_1460, // v0 = v10 << s96
        ]),
        e(0x11e8c, 0x11ea8, &[
            0x87EA_067E, // s_and_b64 vcc, exec, s[6:7]
            0x7E1C_0F0E, // v_cvt_u32_f32 v14, v14
            0x7E1E_0F0F, // v_cvt_u32_f32 v15, v15
            0xBF87_002B, // s_cbranch_vccnz 0x11f48
            0x2C1C_1C81, // v_lshrrev_b32 v14, 1, v14
            0x2C1E_1E81, // v_lshrrev_b32 v15, 1, v15
        ]),
        e(0x12f7c, 0x12f80, &[0xBF82_0003]), // s_branch 0x12f8c: the packed format joins
        e(0x12f8c, 0x12fa4, &[
            0x4A0C_0081, // v_add_nc_u32 v6, 1, v0
            0x87EA_087E, // s_and_b64 vcc, exec, s[8:9]
            0xBF06_8060, // s_cmp_eq_u32 s96, 0
            0xF020_1F08, // image_store at (v0, v1), originally 0x12f9c
            0x0000_0D00,
            0xBF85_008C, // s_cbranch_scc1 0x131d4 (s_endpgm)
        ]),
    ],
};

/// CS_TemporalResolve2_Opaque_FrameStatistics: the cache's fill (its x, y and entry, the store of a position, the test
/// of three passes), then the reads. In brackets the title's own shift, mask or offset.
const OPAQUE_RESOLVE: Program = Program {
    hash: "71883e40620a567a",
    len: 8512,
    fnv: 0x425f_4f8e_ab8c_7578,
    lds_bytes: Some(4608),
    edits: &[
        e(0x2a8, 0x2b0, &[
            0x3616_0E8F, // v_and_b32 v11, 15, v7 (7): x
            0x2C18_0E84, // v_lshrrev_b32 v12, 4, v7 (3): y
        ]),
        e(0x3a8, 0x3b0, &[
            0xD746_000B, // v_lshl_add_u32 v11, v11, 4, v12 (3): the entry written
            0x0431_090B,
        ]),
        e(0x478, 0x488, &[
            0xD834_0D04, // ds_write_b32 v19, v12 offset:3332 (offset:4): the position
            0x0000_0C13,
            0x7DA6_0EFF, // v_cmpx_le_u32 exec, 128, v7 (v_cmpx_gt_u32 exec, 0xffffffc0, v7)
            0x0000_0080,
        ]),
        e(0x668, 0x670, &[
            0xD746_0006, // v_lshl_add_u32 v6, v12, 4, v11 (3): the pixel's own entry
            0x042D_090C,
        ]),
        e(0x7e8, 0x7f0, &[
            0xD747_0027, // v_add_lshl_u32 v39, s12, v12, 4 (3): the entries of column x + s12
            0x0212_180C,
        ]),
        e(0x868, 0x870, &[
            0xD8D8_0D04, // ds_read_b32 v43, v43 offset:3332 (offset:4)
            0x2B00_002B,
        ]),
        e(0x938, 0x940, &[
            0xD8D8_0D04, // ds_read_b32 v43, v43 offset:3332 (offset:4)
            0x2B00_002B,
        ]),
        e(0xa08, 0xa10, &[
            0xD8D8_0D04, // ds_read_b32 v43, v43 offset:3332 (offset:4)
            0x2B00_002B,
        ]),
        e(0xad8, 0xae0, &[
            0xD8D8_0D04, // ds_read_b32 v43, v43 offset:3332 (offset:4)
            0x2B00_002B,
        ]),
        e(0xba4, 0xbac, &[
            0xD8D8_0D04, // ds_read_b32 v42, v42 offset:3332 (offset:4)
            0x2A00_002A,
        ]),
    ],
};

/// TemporalResolve1_Alpha: the same cache, with the shifts of its nine reads.
const ALPHA_RESOLVE: Program = Program {
    hash: "34992f2b65a789a5",
    len: 9728,
    fnv: 0x4a91_3b36_d8c4_f41d,
    lds_bytes: Some(4608),
    edits: &[
        e(0x2d0, 0x2d8, &[
            0x361C_0C8F, // v_and_b32 v14, 15, v6 (7): x
            0x2C1E_0C84, // v_lshrrev_b32 v15, 4, v6 (3): y
        ]),
        e(0x39c, 0x3a4, &[
            0xD746_000E, // v_lshl_add_u32 v14, v14, 4, v15 (3): the entry written
            0x043D_090E,
        ]),
        e(0x470, 0x480, &[
            0xD834_0D04, // ds_write_b32 v21, v15 offset:3332 (offset:4): the position
            0x0000_0F15,
            0x7DA6_0CFF, // v_cmpx_le_u32 exec, 128, v6 (v_cmpx_gt_u32 exec, 0xffffffc0, v6)
            0x0000_0080,
        ]),
        e(0x8c8, 0x8d0, &[
            0xD746_0009, // v_lshl_add_u32 v9, v7, 4, v8 (3): the pixel's own entry
            0x0421_0907,
        ]),
        e(0xa48, 0xa50, &[
            0xD747_001B, // v_add_lshl_u32 v27, v27, v7, 4 (3)
            0x0212_0F1B,
        ]),
        e(0xab0, 0xab8, &[
            0xD8D8_0D04, // ds_read_b32 v30, v30 offset:3332 (offset:4)
            0x1E00_001E,
        ]),
        e(0xb6c, 0xb74, &[
            0xD746_001E, // v_lshl_add_u32 v30, v27, 4, v8 (3)
            0x0421_091B,
        ]),
        e(0xbd0, 0xbd8, &[
            0xD8D8_0D04, // ds_read_b32 v30, v30 offset:3332 (offset:4)
            0x1E00_001E,
        ]),
        e(0xc98, 0xca0, &[
            0xD747_001C, // v_add_lshl_u32 v28, v28, v7, 4 (3)
            0x0212_0F1C,
        ]),
        e(0xd00, 0xd08, &[
            0xD8D8_0D04, // ds_read_b32 v30, v30 offset:3332 (offset:4)
            0x1E00_001E,
        ]),
        e(0xdd8, 0xde0, &[
            0x3434_2E84, // v_lshlrev_b32 v26, 4, v23 (3): column x + s14
            0x3432_3084, // v_lshlrev_b32 v25, 4, v24 (3): column x + 2 * s14
        ]),
        e(0x1008, 0x100c, &[0x343E_3E84]), // v_lshlrev_b32 v31, 4, v31 (3): the column of the position read
        e(0x1020, 0x1028, &[
            0xD8D8_0D04, // ds_read_b32 v27, v27 offset:3332 (offset:4)
            0x1B00_001B,
        ]),
        e(0x12b8, 0x12bc, &[0x343E_3E84]), // v_lshlrev_b32 v31, 4, v31 (3): the same in the pass's second half
        e(0x12d0, 0x12d8, &[
            0xD8D8_0D04, // ds_read_b32 v27, v27 offset:3332 (offset:4)
            0x1B00_001B,
        ]),
    ],
};

/// SpatialFilter_Std. `s6` is 1 at half size and 2 at full, so `s90` is the shift of the four stores' places, (0, 1),
/// (1, 1), (1, 0) and (0, 0) of the texel. For the passes: `s91` the pass, `s92` the group's number, `s93` how many,
/// `s[94:95]` EXEC at the start, `s96` the title's `s4`; the title's code names none of them.
const FILTER_STD: Program = Program {
    hash: "63381c3250b287fa",
    len: 5504,
    fnv: 0x5760_82ff_a6c8_171c,
    lds_bytes: None,
    edits: &[
        e(0xcc, 0xd0, &[0x81DA_0682]), // s_sub_i32 s90, 2, s6 (s_waitcnt vmcnt(0))
        e(0x13dc, 0x13e8, &[
            0xD76F_0008, // v_lshl_or_b32 v8, v1, s90, s90 (1, 1)
            0x0168_B501,
            0x340E_005A, // v_lshlrev_b32 v7, s90, v0 (1)
        ]),
        e(0x1410, 0x1420, &[
            0xD76F_0003, // v_lshl_or_b32 v3, v1, s90, s90 (1, 1)
            0x0168_B501,
            0xD76F_0002, // v_lshl_or_b32 v2, v0, s90, s90 (1, 1)
            0x0168_B500,
        ]),
        e(0x145c, 0x1468, &[
            0x3406_025A, // v_lshlrev_b32 v3, s90, v1 (1)
            0xD76F_0002, // v_lshl_or_b32 v2, v0, s90, s90 (1, 1)
            0x0168_B500,
        ]),
        e(0x14a4, 0x14ac, &[
            0x3406_025A, // v_lshlrev_b32 v3, s90, v1 (1)
            0x3404_005A, // v_lshlrev_b32 v2, s90, v0 (1)
        ]),
        e(0x0, 0x28, &[
            0xBEC0_0305, // s_mov_b32 s64, s5 (the title's 0x1c)
            0xBE85_0380, // s_mov_b32 s5, 0 (0x20)
            0xBEC1_0380, // s_mov_b32 s65, 0 (0x24)
            0xBEE0_0304, // s_mov_b32 s96, s4
            0xBEDE_047E, // s_mov_b64 s[94:95], exec
            0xBEDC_030A, // s_mov_b32 s92, s10: the group
            0xBEDB_0380, // s_mov_b32 s91, 0: the pass
        ]),
        e(0x64, 0xc0, &[
            0x935D_0606, // s_mul_i32 s93, s6, s6: the passes, 1 or 4
            0xBE89_035C, // s_mov_b32 s9, s92: the tile is the group
            0xBF82_0014, // s_branch 0xc0
            0x815B_815B, // s_add_i32 s91, s91, 1
            0xBF0A_5D5B, // s_cmp_lt_u32 s91, s93
            0xBF84_0006, // s_cbranch_scc0 0x94
            0xBEFE_045E, // s_mov_b64 exec, s[94:95]
            0x3600_0087, // v_and_b32 v0, 7, v0: the thread in its group again
            0x3602_0287, // v_and_b32 v1, 7, v1
            0xBE84_0360, // s_mov_b32 s4, s96
            0xBE85_0380, // s_mov_b32 s5, 0
            0xBF82_FFE5, // s_branch 0x28
            0xBF81_0000, // s_endpgm
        ]),
        e(0xf0, 0x100, &[
            0xBE80_035B, // s_mov_b32 s0, s91
            0x8106_C106, // s_add_i32 s6, s6, -1 (the title's 0xfc)
            0x8F03_0603, // s_lshl_b32 s3, s3, s6: x
            0x8F02_0602, // s_lshl_b32 s2, s2, s6: y
        ]),
        e(0x29c, 0x2a0, &[0xBF82_FF74]), // s_branch 0x70 (s_endpgm)
        e(0x14dc, 0x14e0, &[0xBF82_FAE4]), // s_branch 0x70 (s_endpgm)
    ],
};

/// SpatialFilter: the same, its table's address in `s[76:77]`.
const FILTER: Program = Program {
    hash: "ff6fdf23ce0b9048",
    len: 14_336,
    fnv: 0x0af3_8db4_05c5_9ec3,
    lds_bytes: None,
    edits: &[
        e(0xcc, 0xd0, &[0x81DA_0682]), // s_sub_i32 s90, 2, s6 (s_waitcnt vmcnt(0))
        e(0x366c, 0x3678, &[
            0xD76F_000C, // v_lshl_or_b32 v12, v1, s90, s90 (1, 1)
            0x0168_B501,
            0x3416_005A, // v_lshlrev_b32 v11, s90, v0 (1)
        ]),
        e(0x36a0, 0x36b0, &[
            0xD76F_0003, // v_lshl_or_b32 v3, v1, s90, s90 (1, 1)
            0x0168_B501,
            0xD76F_0002, // v_lshl_or_b32 v2, v0, s90, s90 (1, 1)
            0x0168_B500,
        ]),
        e(0x36ec, 0x36f8, &[
            0x3406_025A, // v_lshlrev_b32 v3, s90, v1 (1)
            0xD76F_0002, // v_lshl_or_b32 v2, v0, s90, s90 (1, 1)
            0x0168_B500,
        ]),
        e(0x3734, 0x373c, &[
            0x3406_025A, // v_lshlrev_b32 v3, s90, v1 (1)
            0x3404_005A, // v_lshlrev_b32 v2, s90, v0 (1)
        ]),
        e(0x0, 0x28, &[
            0xBECC_0305, // s_mov_b32 s76, s5 (the title's 0x1c)
            0xBE85_0380, // s_mov_b32 s5, 0 (0x20)
            0xBECD_0380, // s_mov_b32 s77, 0 (0x24)
            0xBEE0_0304, // s_mov_b32 s96, s4
            0xBEDE_047E, // s_mov_b64 s[94:95], exec
            0xBEDC_030A, // s_mov_b32 s92, s10: the group
            0xBEDB_0380, // s_mov_b32 s91, 0: the pass
        ]),
        e(0x64, 0xc0, &[
            0x935D_0606, // s_mul_i32 s93, s6, s6: the passes, 1 or 4
            0xBE89_035C, // s_mov_b32 s9, s92: the tile is the group
            0xBF82_0014, // s_branch 0xc0
            0x815B_815B, // s_add_i32 s91, s91, 1
            0xBF0A_5D5B, // s_cmp_lt_u32 s91, s93
            0xBF84_0006, // s_cbranch_scc0 0x94
            0xBEFE_045E, // s_mov_b64 exec, s[94:95]
            0x3600_0087, // v_and_b32 v0, 7, v0: the thread in its group again
            0x3602_0287, // v_and_b32 v1, 7, v1
            0xBE84_0360, // s_mov_b32 s4, s96
            0xBE85_0380, // s_mov_b32 s5, 0
            0xBF82_FFE5, // s_branch 0x28
            0xBF81_0000, // s_endpgm
        ]),
        e(0xf0, 0x100, &[
            0xBE80_035B, // s_mov_b32 s0, s91
            0x8106_C106, // s_add_i32 s6, s6, -1 (the title's 0xfc)
            0x8F03_0603, // s_lshl_b32 s3, s3, s6: x
            0x8F02_0602, // s_lshl_b32 s2, s2, s6: y
        ]),
        e(0x2a8, 0x2ac, &[0xBF82_FF71]), // s_branch 0x70 (s_endpgm)
        e(0x376c, 0x3770, &[0xBF82_F240]), // s_branch 0x70 (s_endpgm)
    ],
};

const PROGRAMS: [&Program; 5] = [&WATER_RESOLVE, &OPAQUE_RESOLVE, &ALPHA_RESOLVE, &FILTER_STD, &FILTER];

thread_local! {
    /// Whether this thread's translations are for reflections at full size.
    static ON: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f` with the five programs made for either size (`on`) or left as they are; the setting before is put back
/// when `f` returns or unwinds.
pub fn with_full_reflections<R>(on: bool, f: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            ON.set(self.0);
        }
    }
    let _restore = Restore(ON.replace(on));
    f()
}

/// Whether the program whose container has the BLAKE3 `hash` (its first 16 hex digits) is one of the five: the shader
/// cache keys its translation apart.
pub fn full_reflections_for(hash: &str) -> bool {
    PROGRAMS.iter().any(|p| p.hash == hash)
}

fn code_key(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// Changes `native`, in its console code before anything reads it, if it is one of the five and
/// [`with_full_reflections`] asks. After [`super::water::apply`], which knows the water's resolve by its stored code.
pub(super) fn apply(native: &mut NativeProgram) {
    if !ON.get() || !PROGRAMS.iter().any(|p| p.len == native.code.len()) {
        return;
    }
    let fnv = code_key(&native.code);
    if let Some(p) = PROGRAMS.iter().find(|p| (p.len, p.fnv) == (native.code.len(), fnv)) {
        p.change(native);
    }
}

impl Program {
    fn change(&self, native: &mut NativeProgram) {
        for edit in self.edits {
            let words = edit.words.iter().copied().chain(std::iter::repeat(S_NOP));
            for (at, word) in (edit.from..edit.to).step_by(4).zip(words) {
                native.code[at..at + 4].copy_from_slice(&word.to_le_bytes());
            }
        }
        if let (Some(bytes), StageIo::Cs(cs)) = (self.lds_bytes, &mut native.io) {
            // Bits 15 to 23 of the header's second register: blocks of 512 bytes.
            cs.rsrc2 = cs.rsrc2 & !(0x1FF << 15) | bytes.div_ceil(512) << 15;
        }
    }
}

#[cfg(test)]
#[path = "full_reflections_tests.rs"]
mod tests;
