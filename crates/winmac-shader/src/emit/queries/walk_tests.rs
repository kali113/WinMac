//! Walks assembled for these tests (`llvm-mc -arch=amdgcn -mcpu=gfx1030
//! -mattr=+wavefrontsize32`), translated as host ray queries. Adapted from
//! earlier GPL-3.0-or-later projects (see NOTICE).

use super::*;
use crate::dxbc::Container;
use crate::native::{ComputeIo, NativeProgram, RootParam, StageIo};
use crate::{emit, ir};

/// A walk of the structure whose view is dword 8 of the table at root
/// parameter 1 (s0), for the closest triangle along z, whose own code of a
/// triangle stays: one that is not opaque counts only from its front. Lane n
/// stores its t and the hit's kind (0xFE or 0xFF) to `s[2:3] + 8n`.
const RULED: &[u32] = &[
    0xBE81_0380, // s_mov_b32 s1, 0
    0xF408_0600, 0xFA00_0020, // s_load_dwordx4 s[24:27], s[0:1], 0x20
    0x8719_FF19, 0x0000_FFFF, // s_and_b32 s25, s25, 0xffff
    0x9088_8818, // s_lshr_b64 s[8:9], s[24:25], 8
    0x8809_FF09, 0x8000_0000, // s_or_b32 s9, s9, 0x80000000
    0xBE8A_03C1, // s_mov_b32 s10, -1
    0xBE8B_03FF, 0x8900_03FF, // s_mov_b32 s11, 0x890003ff
    0x3438_0083, // v_lshlrev_b32_e32 v28, 3, v0
    0x7E02_02FF, 0x7149_F2CA, // v_mov_b32_e32 v1, 0x7149f2ca
    0x7E04_0D00, // v_cvt_f32_u32_e32 v2, v0
    0x7E06_0280, // v_mov_b32_e32 v3, 0
    0x7E08_0280, // v_mov_b32_e32 v4, 0
    0x7E0A_0280, // v_mov_b32_e32 v5, 0
    0x7E0C_0280, // v_mov_b32_e32 v6, 0
    0x7E0E_02F2, // v_mov_b32_e32 v7, 1.0
    0x7E10_5505, // v_rcp_f32_e32 v8, v5
    0x7E12_5506, // v_rcp_f32_e32 v9, v6
    0x7E14_5507, // v_rcp_f32_e32 v10, v7
    0x7E16_0285, // v_mov_b32_e32 v11, 5
    0x7E28_0280, // v_mov_b32_e32 v20, 0
    0x7E3A_0280, // v_mov_b32_e32 v29, 0
    0xBE93_037E, // s_mov_b32 s19, exec_lo
    0xBE92_037E, // s_mov_b32 s18, exec_lo
    0xBF82_0001, // s_branch loop
    0xBEFE_0312, // s_mov_b32 exec_lo, s18
    0xBE8E_037E, // s_mov_b32 s14, exec_lo
    // image_bvh_intersect_ray v[16:19], [v11, v1, v2, v3, v4, v5, v6, v7, v8, v9, v10], s[8:11]
    0xF198_9F07, 0x0002_100B, 0x0403_0201, 0x0807_0605, 0x0000_0A09,
    0xDC38_8000, 0x1804_001C, // global_load_dwordx4 v[24:27], v28, s[4:5]
    0xDC38_8030, 0x1E04_001C, // global_load_dwordx4 v[30:33], v28, s[4:5] offset:48
    0xBF8C_3F70, // s_waitcnt vmcnt(0)
    0x361A_1687, // v_and_b32_e32 v13, 7, v11
    0x2C30_3098, // v_lshrrev_b32_e32 v24, 24, v24
    0x7D8A_3080, // v_cmp_ne_u32_e32 vcc_lo, 0, v24
    0x021C_20C1, // v_cndmask_b32_e32 v14, -1, v16, vcc_lo
    0x7D82_1A83, // v_cmp_lt_u32_e32 vcc_lo, 3, v13
    0x0244_1CC1, // v_cndmask_b32_e32 v34, -1, v14, vcc_lo
    0xBE8F_037E, // s_mov_b32 s15, exec_lo
    0x7DA8_1A84, // v_cmpx_gt_u32_e32 4, v13
    0xBF88_0019, // s_cbranch_execz join
    0x7E2A_5511, // v_rcp_f32_e32 v21, v17
    0x102C_2B10, // v_mul_f32_e32 v22, v16, v21
    0x7C02_2C80, // v_cmp_lt_f32_e32 vcc_lo, 0, v22
    0xD404_0011, 0x0002_2D01, // v_cmp_gt_f32_e64 s17, v1, v22
    0x876A_116A, // s_and_b32 vcc_lo, vcc_lo, s17
    0xD401_0011, 0x0002_2280, // v_cmp_lt_f32_e64 s17, 0, v17
    0x7E46_02FF, 0x0000_00FF, // v_mov_b32_e32 v35, 0xff
    // v_cndmask_b32_e64 v23, v35, 0xfe, s17
    0xD501_0017, 0x0045_FF23, 0x0000_00FE,
    // v_cmp_eq_u32_e64 s17, 0xfe, v23
    0xD4C2_0011, 0x0002_2EFF, 0x0000_00FE,
    0x3648_3C81, // v_and_b32_e32 v36, 1, v30
    0xD4C2_0014, 0x0002_4881, // v_cmp_eq_u32_e64 s20, 1, v36
    0x8811_1411, // s_or_b32 s17, s17, s20
    0x876A_116A, // s_and_b32 vcc_lo, vcc_lo, s17
    0x877E_6A7E, // s_and_b32 exec_lo, exec_lo, vcc_lo
    0x7E02_0316, // v_mov_b32_e32 v1, v22
    0x7E28_030B, // v_mov_b32_e32 v20, v11
    0x7E3A_0317, // v_mov_b32_e32 v29, v23
    0xBEFE_030F, // s_mov_b32 exec_lo, s15
    0x7E16_0322, // v_mov_b32_e32 v11, v34
    0x7D8A_44C1, // v_cmp_ne_u32_e32 vcc_lo, -1, v34
    0xD501_0025, 0x01A9_0280, // v_cndmask_b32_e64 v37, 0, 1, vcc_lo
    0xBF88_0000, // s_cbranch_execz latch
    0xBEFE_030E, // s_mov_b32 exec_lo, s14
    0x7DAA_4A81, // v_cmpx_ne_u32_e32 1, v37
    0x8A12_7E12, // s_andn2_b32 s18, s18, exec_lo
    0xBF85_FFC8, // s_cbranch_scc1 back
    0xBEFE_0313, // s_mov_b32 exec_lo, s19
    0x7D8A_2880, // v_cmp_ne_u32_e32 vcc_lo, 0, v20
    0x0204_3A80, // v_cndmask_b32_e32 v2, 0, v29, vcc_lo
    0xDC74_8000, 0x0002_011C, // global_store_dwordx2 v28, v[1:2], s[2:3]
    0xBF81_0000, // s_endpgm
];

/// [`RULED`] whose rule reads a texture chosen by the first lane's triangle,
/// as the title does where a whole wave is in one instance: its texel must be
/// the lane's own triangle word.
fn first_lanes() -> Vec<u32> {
    const RULE: [u32; 11] = [
        0x7E2A_051E, // v_readfirstlane_b32 s21, v30
        0x8F15_8515, // s_lshl_b32 s21, s21, 5
        0xF40C_0A00, 0x2A00_0000, // s_load_dwordx8 s[40:47], s[0:1], s21
        0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
        0xF000_1108, 0x000A_241E, // image_load v36, v[30:31], s[40:47] dmask:0x1 dim:SQ_RSRC_IMG_2D unorm
        0xBF8C_3F70, // s_waitcnt vmcnt(0)
        0xD4C2_0014, 0x0002_3D24, // v_cmp_eq_u32_e64 s20, v36, v30
        0x8711_1411, // s_and_b32 s17, s17, s20
    ];
    let mut words = RULED.to_vec();
    // The jumps over the triangle's code and back to the loop's start.
    *words.iter_mut().find(|w| **w == 0xBF88_0019).unwrap() += RULE.len() as u32;
    *words.iter_mut().find(|w| **w == 0xBF85_FFC8).unwrap() -= RULE.len() as u32;
    let after = words.iter().position(|&w| w == 0x8811_1411).unwrap() + 1;
    words.splice(after..after, RULE);
    words
}

fn native(words: &[u32]) -> NativeProgram {
    let param = |root, sgprs, user_data, slot| RootParam {
        root,
        table_offset_dwords: 0,
        sgprs,
        base_register: 0,
        user_data,
        slot,
    };
    NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 40,
        // (s1 is the table's high half, which the program sets.)
        layout: vec![param(RootType::Table, 1, 0, 1), param(RootType::Constants, 4, 2, 0)],
        used: vec![],
        io: StageIo::Cs(ComputeIo { rsrc2: 6 << 1, threads: [32, 1, 1] }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

fn translated(words: &[u32], options: Options) -> HostShader {
    let native = native(words);
    let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
    let st = structure::structure(&p).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let io = io::raise(&p, &native).unwrap();
    // A container of no parts.
    let mut empty = b"DXBC".to_vec();
    empty.extend([0; 16]);
    empty.extend([1, 0, 0, 0, 32, 0, 0, 0, 0, 0, 0, 0]);
    let c = Container::parse(&empty).unwrap();
    emit::emit_with(&c, &native, &p, &st, &io, &res, options).unwrap()
}

/// Whether the module has operations across the lanes of a wave.
fn across(s: &HostShader) -> bool {
    const WAVE_OPS: u8 = 0x40;
    Container::parse(&s.dxil).unwrap().part(crate::FourCC::SFI0).unwrap().data[1] & WAVE_OPS != 0
}

fn traced(words: &[u32], ray_own_lanes: bool) -> HostShader {
    let made = translated(words, Options { ray_queries: true, ray_own_lanes, ..Options::default() });
    assert!(last_taken(), "{:?}", last_why());
    made
}

/// What the title reads once for a wave in one instance, a query's lanes read
/// each for itself.
#[test]
fn a_candidates_code_reads_each_lanes_own_descriptor() {
    let native = native(&first_lanes());
    let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
    let (p, queries) = take_all(&p).unwrap();
    let st = structure::structure(&p).unwrap();
    let mut res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    assert_eq!(res.waterfall, resource::Waterfall::default());
    own_lanes::candidates(&p, &queries, &mut res);
    assert_eq!((res.waterfall.reads.len(), res.waterfall.loads.len()), (1, 1));

    // Of the program itself: no operation across the lanes is left.
    assert_eq!([false, true].map(|own| across(&traced(&first_lanes(), own))), [true, false]);
    // One that has none of these reads is as it was.
    for words in [RULED, WALK] {
        assert_eq!(traced(words, false).dxil, traced(words, true).dxil);
    }
}

/// A walk like [`RULED`] without a rule of its own: lane n stores its t and
/// whether it hit to `s[2:3] + 8n`.
const WALK: &[u32] = &[
    0xBE81_0380, // s_mov_b32 s1, 0
    0xF408_0500, 0xFA00_0020, // s_load_dwordx4 s[20:23], s[0:1], 0x20
    0x8715_FF15, 0x0000_FFFF, // s_and_b32 s21, s21, 0xffff
    0x9088_8814, // s_lshr_b64 s[8:9], s[20:21], 8
    0x8809_FF09, 0x8000_0000, // s_or_b32 s9, s9, 0x80000000
    0xBE8A_03C1, // s_mov_b32 s10, -1
    0xBE8B_03FF, 0x8900_03FF, // s_mov_b32 s11, 0x890003ff
    0x3438_0083, // v_lshlrev_b32_e32 v28, 3, v0
    0x7E02_02FF, 0x7149_F2CA, // v_mov_b32_e32 v1, 0x7149f2ca
    0x7E04_0D00, // v_cvt_f32_u32_e32 v2, v0
    0x7E06_0280, // v_mov_b32_e32 v3, 0
    0x7E08_0280, // v_mov_b32_e32 v4, 0
    0x7E0A_0280, // v_mov_b32_e32 v5, 0
    0x7E0C_0280, // v_mov_b32_e32 v6, 0
    0x7E0E_02F2, // v_mov_b32_e32 v7, 1.0
    0x7E10_5505, // v_rcp_f32_e32 v8, v5
    0x7E12_5506, // v_rcp_f32_e32 v9, v6
    0x7E14_5507, // v_rcp_f32_e32 v10, v7
    0x7E16_0285, // v_mov_b32_e32 v11, 5
    0x7E28_0280, // v_mov_b32_e32 v20, 0
    0xBE8E_037E, // s_mov_b32 s14, exec_lo
    // image_bvh_intersect_ray v[16:19], [v11, v1, v2, v3, v4, v5, v6, v7, v8, v9, v10], s[8:11]
    0xF198_9F07, 0x0002_100B, 0x0403_0201, 0x0807_0605, 0x0000_0A09,
    0xDC38_8000, 0x1804_001C, // global_load_dwordx4 v[24:27], v28, s[4:5]
    0xBF8C_3F70, // s_waitcnt vmcnt(0)
    0x361A_1684, // v_and_b32_e32 v13, 4, v11
    0xBE8F_037E, // s_mov_b32 s15, exec_lo
    0x7D84_1A80, // v_cmp_eq_u32_e32 vcc_lo, 0, v13
    0xBE90_3C6A, // s_and_saveexec_b32 s16, vcc_lo
    0x7E2A_5511, // v_rcp_f32_e32 v21, v17
    0x102C_2B10, // v_mul_f32_e32 v22, v16, v21
    0x7C02_2C80, // v_cmp_lt_f32_e32 vcc_lo, 0, v22
    0xD404_0011, 0x0002_2D01, // v_cmp_gt_f32_e64 s17, v1, v22
    0x876A_116A, // s_and_b32 vcc_lo, vcc_lo, s17
    0x877E_6A7E, // s_and_b32 exec_lo, exec_lo, vcc_lo
    0x7E02_0316, // v_mov_b32_e32 v1, v22
    0x7E28_030B, // v_mov_b32_e32 v20, v11
    0xBEFE_030F, // s_mov_b32 exec_lo, s15
    0x2C30_3098, // v_lshrrev_b32_e32 v24, 24, v24
    0x7D8A_3080, // v_cmp_ne_u32_e32 vcc_lo, 0, v24
    0x021C_20C1, // v_cndmask_b32_e32 v14, -1, v16, vcc_lo
    0x7D8A_1A80, // v_cmp_ne_u32_e32 vcc_lo, 0, v13
    0x0216_1CC1, // v_cndmask_b32_e32 v11, -1, v14, vcc_lo
    0x7D8A_16C1, // v_cmp_ne_u32_e32 vcc_lo, -1, v11
    0x877E_6A7E, // s_and_b32 exec_lo, exec_lo, vcc_lo
    0xBF89_FFE2, // s_cbranch_execnz loop
    0xBEFE_030E, // s_mov_b32 exec_lo, s14
    0x7D8A_2880, // v_cmp_ne_u32_e32 vcc_lo, 0, v20
    0xD501_0002, 0x01A9_0280, // v_cndmask_b32_e64 v2, 0, 1, vcc_lo
    0xDC74_8000, 0x0002_011C, // global_store_dwordx2 v28, v[1:2], s[2:3]
    0xBF81_0000, // s_endpgm
];

/// In place of [`WALK`]'s last six words: a lane that hit stores dword 48 of
/// the triangle's node, after the lanes that missed put values of their own
/// into the registers of its address.
const MISSED: &[u32] = &[
    0x2C2C_2883, // v_lshrrev_b32_e32 v22, 3, v20
    0x7E2E_0280, // v_mov_b32_e32 v23, 0
    0xD6FF_0016, 0x0002_2C86, // v_lshlrev_b64 v[22:23], 6, v[22:23]
    0xBE8F_037E, // s_mov_b32 s15, exec_lo
    0x7DA4_2880, // v_cmpx_eq_u32_e32 0, v20
    0x7E2C_02C1, // v_mov_b32_e32 v22, -1
    0x7E2E_0280, // v_mov_b32_e32 v23, 0
    0x8A7E_7E0F, // s_andn2_b32 exec_lo, s15, exec_lo
    0x382C_2CB0, // v_or_b32_e32 v22, 48, v22
    0xDC30_8000, 0x027D_0016, // global_load_dword v2, v[22:23], off
    0xBF8C_3F70, // s_waitcnt vmcnt(0)
    0xBEFE_030E, // s_mov_b32 exec_lo, s14
    0xDC74_8000, 0x0002_011C, // global_store_dwordx2 v28, v[1:2], s[2:3]
    0xBF81_0000, // s_endpgm
];

/// [`WALK`] that keeps the pointer of a triangle's node only, as the title's
/// do, and ends with `end`.
fn ending(end: &[u32]) -> Vec<u32> {
    let mut words = WALK[..WALK.len() - 6].to_vec();
    let keep = words.iter().position(|&w| w == 0x7E28_030B).unwrap();
    // v_and_b32_e32 v30, 7, v11; v_cmp_eq_u32_e32 vcc_lo, 6, v30; v_cndmask_b32_e32 v20, v11, v20, vcc_lo
    words.splice(keep..=keep, [0x363C_1687, 0x7D84_3C86, 0x0228_290B]);
    // The loop is two words longer.
    *words.iter_mut().find(|w| **w == 0xBF89_FFE2).unwrap() -= 2;
    words.extend(end);
    words
}

/// A field of the hit is the query's also where the lanes that missed wrote
/// the registers of its address before the load.
#[test]
fn a_field_is_found_behind_a_write_of_other_lanes() {
    let native = native(&ending(MISSED));
    let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
    let (_, mut queries) = take_all(&p).unwrap();
    // The load is at an address no use of the pointer leads to.
    assert!(queries[0].fields.is_empty(), "{:?}", queries[0].fields);
    own_lanes::fields(&mut queries);
    use crate::ir::sites::Field;
    assert!(matches!(queries[0].fields[..], [(_, Field::TriangleGeometry)]), "{:?}", queries[0].fields);

    // Off, the lane reads memory for it; on, nothing but its own result's
    // place is reached.
    let [off, on] = [false, true].map(|own| traced(&ending(MISSED), own));
    assert_ne!(off.dxil, on.dxil);
    assert!(on.dxil.len() < off.dxil.len(), "{} {}", on.dxil.len(), off.dxil.len());
}

/// The root pointer of a traced structure is 1 also where each lane loads it:
/// nothing of the title's structure is read.
#[test]
fn a_root_pointer_that_each_lane_loads_is_not_read_from_memory() {
    // [`WALK`] that stores, in place of whether it hit, what `load` puts into v2.
    let walk = |header: u32, load: [u32; 2], own: bool| {
        let mut words = WALK[..WALK.len() - 3].to_vec();
        words.extend([
            0x8716_FF14, 0xFFFF_FF00, // s_and_b32 s22, s20, 0xffffff00
            header, // s_or_b32 s22, s22, 48 (or 52)
            0x7E3C_0216, // v_mov_b32_e32 v30, s22
            0x7E3E_0215, // v_mov_b32_e32 v31, s21
        ]);
        words.extend(load);
        words.push(0xBF8C_3F70); // s_waitcnt vmcnt(0)
        words.extend(&WALK[WALK.len() - 3..]);
        traced(&words, own).dxil
    };
    const LOAD: [u32; 2] = [0xDC30_8000, 0x027D_001E]; // global_load_dword v2, v[30:31], off
    const ONE: [u32; 2] = [0x7E04_0281, 0xBF80_0000]; // v_mov_b32_e32 v2, 1; s_nop 0
    assert_ne!(walk(0x8816_B016, LOAD, false), walk(0x8816_B016, ONE, false));
    assert_eq!(walk(0x8816_B016, LOAD, true), walk(0x8816_B016, ONE, true));
    // Another dword of the header is what it is.
    assert_ne!(walk(0x8816_B416, LOAD, true), walk(0x8816_B416, ONE, true));
    assert_eq!(walk(0x8816_B416, LOAD, true), walk(0x8816_B416, LOAD, false));
}
