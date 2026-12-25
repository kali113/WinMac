use super::*;
use crate::{ir, structure};

/// Each lane of a wave32 group samples the 2D texture of table entry (lane & 7) with the sampler of table entry
/// (lane >> 3 & 3): the outer loop picks the lanes of one sampler, the inner one those of one texture. The sample's
/// first channel goes to the raw buffer at dword 16 of the table, at lane * 4. Synthetic.
pub(crate) const NESTED: &[u32] = &[
    0xBE84_0300, // s_mov_b32 s4, s0
    0xBE85_0380, // s_mov_b32 s5, 0
    0xBE86_0301, // s_mov_b32 s6, s1
    0xBE87_0380, // s_mov_b32 s7, 0
    0xF408_0A02,
    0xFA00_0040, // s_load_dwordx4 s[40:43], s[4:5], 0x40
    0x7E04_0D00, // v_cvt_f32_u32 v2, v0
    0x7E06_0302, // v_mov_b32 v3, v2
    0x7E08_0280, // v_mov_b32 v4, 0
    0x3420_0082, // v_lshlrev_b32 v16, 2, v0
    0x360E_0087, // v_and_b32 v7, 7, v0
    0x340E_0E85, // v_lshlrev_b32 v7, 5, v7
    0x2C22_0083, // v_lshrrev_b32 v17, 3, v0
    0x3622_2283, // v_and_b32 v17, 3, v17
    0x3422_2284, // v_lshlrev_b32 v17, 4, v17
    0xBE97_037E, // s_mov_b32 s23, exec_lo
    0xBE99_037E, // s_mov_b32 s25, exec_lo
    0x7E38_0511, // [OUTER] v_readfirstlane_b32 s28, v17
    0x7DA4_221C, // v_cmpx_eq_u32 exec_lo, s28, v17
    0xBE9A_037E, // s_mov_b32 s26, exec_lo
    0xBE95_037E, // s_mov_b32 s21, exec_lo
    0x7E28_0507, // [INNER] v_readfirstlane_b32 s20, v7
    0x7DA4_0E14, // v_cmpx_eq_u32 exec_lo, s20, v7
    0xF408_0203,
    0x3800_0000, // s_load_dwordx4 s[8:11], s[6:7], s28
    0xF40C_0302,
    0x2800_0000, // s_load_dwordx8 s[12:19], s[4:5], s20
    0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
    0xF09C_0F08,
    0x0043_0C02, // image_sample_lz v[12:15], v[2:3], s[12:19], s[8:11] dmask:0xf dim:SQ_RSRC_IMG_2D
    0xBE95_4715, // s_andn2_wrexec_b32 s21, s21
    0xBF89_FFF5, // s_cbranch_execnz INNER
    0xBEFE_031A, // s_mov_b32 exec_lo, s26
    0xBE99_4719, // s_andn2_wrexec_b32 s25, s25
    0xBF89_FFEE, // s_cbranch_execnz OUTER
    0xBEFE_0317, // s_mov_b32 exec_lo, s23
    0xE070_1000,
    0x800A_0C10, // buffer_store_dword v12, v16, s[40:43], 0 offen
    0xBF81_0000, // s_endpgm
];
const INNER: usize = 21;
const SAMPLE: usize = 28;

/// [`NESTED`] with the sampler loaded in the outer loop, as it need not be in the inner one.
pub(crate) fn sampler_outside() -> Vec<u32> {
    let mut x = NESTED.to_vec();
    let load: Vec<u32> = x.drain(INNER + 2..INNER + 4).collect();
    x.splice(INNER..INNER, load);
    x[SAMPLE + 3] = 0xBF89_FFF7; // s_cbranch_execnz INNER
    x
}

/// The loops taken of `words` with and without [`MoreLoops::nested`].
fn taken(words: &[u32], wave64: bool, stage: HwStage) -> [Waterfall; 2] {
    let table = |slot| RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: slot, slot };
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let p = ir::build(&code, wave64, 32).unwrap();
    let st = structure::structure(&p).unwrap();
    [false, true].map(|nested| {
        let more = MoreLoops { nested, ..MoreLoops::default() };
        track_with(&p, &[table(0), table(1)], stage, Some(&st), more).unwrap().waterfall
    })
}

fn is_taken(words: &[u32]) -> bool {
    let [_, on] = taken(words, false, HwStage::Cs);
    assert_eq!(on.more.len(), on.guarded.len());
    !on.guarded.is_empty()
}

#[test]
fn a_texture_loop_inside_a_sampler_loop_is_taken_only_when_asked() {
    for words in [NESTED.to_vec(), sampler_outside()] {
        let [off, on] = taken(&words, false, HwStage::Cs);
        assert!(off.loads.is_empty() && off.guarded.is_empty());
        assert_eq!((on.loads.len(), on.more.len(), on.guarded.len()), (1, 1, 1));
        assert_eq!((on.compares.len(), on.reads.len()), (1, 1), "the outer loop stays");
        let [_, pixel] = taken(&words, false, HwStage::Ps);
        assert!(pixel.more.is_empty() && pixel.guarded.is_empty(), "compute only");
    }
    let mut x = NESTED.to_vec();
    x[INNER + 2..INNER + 6].rotate_left(2);
    assert!(is_taken(&x), "the descriptors loaded in the other order");
}

#[test]
fn a_loop_that_does_or_gives_anything_else_stays() {
    assert!(is_taken(NESTED));
    for (what, at, word) in [
        ("lanes are picked by another register than the load's", INNER + 1, 0x7DA4_0014),
        ("the waiting lanes are not those the outer loop picked", INNER - 1, 0xBE95_0317),
        ("the next pass takes other lanes", SAMPLE + 2, 0xBE95_4719),
        ("the sample goes to the register the offset is in", SAMPLE + 1, 0x0043_0702),
        ("the sample goes to its own coordinates", SAMPLE + 1, 0x0043_0202),
        ("the sampler is picked by the inner loop", INNER + 3, 0x2800_0000),
        ("the texture is picked by the outer loop", INNER + 5, 0x3800_0000),
        ("a sample with derivatives", SAMPLE, 0xF080_0F08),
        ("a cube texture", SAMPLE, 0xF09C_0F18),
    ] {
        let mut x = NESTED.to_vec();
        x[at] = word;
        assert!(!is_taken(&x), "{what}");
    }
    for (what, word) in [
        ("the offset", 0x7E12_0214),              // v_mov_b32 v9, s20
        ("a texture's dword", 0x7E12_020C),       // v_mov_b32 v9, s12
        ("a sampler's dword", 0x7E12_0208),       // v_mov_b32 v9, s8
    ] {
        let mut x = NESTED.to_vec();
        x.insert(SAMPLE + 4, word);
        x[SAMPLE + 7] -= 1;
        assert!(!is_taken(&x), "{what} is read behind the loop");
    }
    // v_mov_b32 v9, 0 in the loop.
    let mut x = NESTED.to_vec();
    x.insert(SAMPLE + 2, 0x7E12_0280);
    x[SAMPLE + 4] -= 1;
    x[SAMPLE + 7] -= 1;
    assert!(!is_taken(&x), "another instruction in the loop");
}
