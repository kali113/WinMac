use super::*;
use crate::{ir, structure};

/// Each lane of a wave32 group has the 1D texture of table entry (lane & 1). A first loop takes its width, a second one
/// loads texel `lane`; the two together go to the raw buffer at dword 16 of the table, at lane * 4. Synthetic.
pub(crate) const SIZED_AND_LOADED: &[u32] = &[
    0xBE84_0300, // s_mov_b32 s4, s0
    0xBE85_0380, // s_mov_b32 s5, 0
    0xF408_0A02,
    0xFA00_0040, // s_load_dwordx4 s[40:43], s[4:5], 0x40
    0x3420_0082, // v_lshlrev_b32 v16, 2, v0
    0x360E_0081, // v_and_b32 v7, 1, v0
    0x340E_0E85, // v_lshlrev_b32 v7, 5, v7
    0xBE97_037E, // s_mov_b32 s23, exec_lo
    0xBE95_037E, // s_mov_b32 s21, exec_lo
    0x7E28_0507, // [SIZE] v_readfirstlane_b32 s20, v7
    0x7DA4_0E14, // v_cmpx_eq_u32 exec_lo, s20, v7
    0xF40C_0302,
    0x2800_0000, // s_load_dwordx8 s[12:19], s[4:5], s20
    0xD54E_0008,
    0x0278_1A0E, // v_alignbit_b32 v8, s14, s13, 30
    0xBE95_4715, // s_andn2_wrexec_b32 s21, s21
    0xBF89_FFF8, // s_cbranch_execnz SIZE
    0xBEFE_0317, // s_mov_b32 exec_lo, s23
    0xBE95_037E, // s_mov_b32 s21, exec_lo
    0x7E28_0507, // [LOAD] v_readfirstlane_b32 s20, v7
    0x7DA4_0E14, // v_cmpx_eq_u32 exec_lo, s20, v7
    0xF40C_0302,
    0x2800_0000, // s_load_dwordx8 s[12:19], s[4:5], s20
    0xF000_0100,
    0x0003_0C00, // image_load v12, v0, s[12:19] dmask:0x1 dim:SQ_RSRC_IMG_1D
    0xBE95_4715, // s_andn2_wrexec_b32 s21, s21
    0xBF89_FFF8, // s_cbranch_execnz LOAD
    0xBEFE_0317, // s_mov_b32 exec_lo, s23
    0x3A18_1908, // v_xor_b32 v12, v8, v12
    0xE070_1000,
    0x800A_0C10, // buffer_store_dword v12, v16, s[40:43], 0 offen
    0xBF81_0000, // s_endpgm
];
const SIZE: usize = 9;
const LOAD: usize = 19;

/// The loops taken of `words` with and without [`MoreLoops::width`].
fn taken(words: &[u32], wave64: bool, stage: HwStage) -> [Waterfall; 2] {
    let table = |slot| RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: slot, slot };
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let p = ir::build(&code, wave64, 32).unwrap();
    let st = structure::structure(&p).unwrap();
    [false, true].map(|width| {
        track_with(&p, &[table(0), table(1)], stage, Some(&st), MoreLoops { width, ..MoreLoops::default() }).unwrap().waterfall
    })
}

#[test]
fn a_loop_that_only_reads_a_width_is_taken_only_when_asked() {
    let [off, on] = taken(SIZED_AND_LOADED, false, HwStage::Cs);
    assert_eq!((off.loads.len(), off.more.len()), (1, 0), "the loop that loads the texel");
    assert_eq!((on.loads.len(), on.more.len()), (2, 1));
    assert_eq!((off.compares.len(), on.compares.len(), on.reads.len()), (1, 2, 2));
    let [_, pixel] = taken(SIZED_AND_LOADED, false, HwStage::Ps);
    assert!(pixel.more.is_empty(), "compute only");
}

#[test]
fn a_loop_that_does_or_gives_anything_else_stays() {
    for (what, at, word) in [
        ("lanes are picked by another register than the load's", SIZE + 1, 0x7DA4_0014),
        ("not every lane waits at first", SIZE - 1, 0xBE95_0380),
        ("the next pass takes other lanes", SIZE + 6, 0xBE95_4717),
        ("the width goes to the register the offset is in", SIZE + 4, 0xD54E_0007),
        ("another shift", SIZE + 5, 0x0274_1A0E),
        ("other dwords", SIZE + 5, 0x0278_1C0D),
        ("the texture is loaded from as a 2D one", LOAD + 4, 0xF000_0108),
        ("another table entry is loaded from", LOAD + 3, 0x2800_0020),
    ] {
        let mut x = SIZED_AND_LOADED.to_vec();
        x[at] = word;
        assert!(taken(&x, false, HwStage::Cs)[1].more.is_empty(), "{what}");
    }
    for (what, word) in [("the offset", 0x7E12_0214), ("a descriptor dword", 0x7E12_020C)] {
        // v_mov_b32 v9, s20 or s12 behind the loop.
        let mut x = SIZED_AND_LOADED.to_vec();
        x.insert(SIZE + 8, word);
        assert!(taken(&x, false, HwStage::Cs)[1].more.is_empty(), "{what} is read behind the loop");
    }
    // v_mov_b32 v9, 0 in the loop.
    let mut x = SIZED_AND_LOADED.to_vec();
    x.insert(SIZE + 6, 0x7E12_0280);
    x[SIZE + 8] -= 1;
    assert!(taken(&x, false, HwStage::Cs)[1].more.is_empty(), "another instruction in the loop");
}
