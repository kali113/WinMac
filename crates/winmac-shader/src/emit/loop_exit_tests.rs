//! Loops that a lane leaves in one of two ways, each with a value of its own (`bitcode::opt::settle`): what Metal's
//! compiler was seen to get wrong in the way they are usually written. The translation tests run on any host. The GPU
//! test (Windows) runs both ways of writing them on every hardware adapter and compares with the console's values, so
//! a Mac whose compiler has the fault shows it without the title.

use super::bitcode::opt::check;
use super::halves_local_tests::native;
use super::shader::{CleanScope, clean_in_tests};
use super::{clean, lower};
use crate::{io, ir, resource, structure};

/// `n = v0 & 7, p = v0 >> 3 & 3; v2 = 1; for s14 < n { v2 = s14 + v0; if s14 == p { v2 = 0; break } } v2 = 1`, one console
/// wave32. The last pass picks its value by the condition it ends on.
const CHOSEN: &[u32] = &[
    0xBE84_0300, // s_mov_b32 s4, s0
    0xBE85_0380, // s_mov_b32 s5, 0
    0xF408_0A02,
    0xFA00_0040, // s_load_dwordx4 s[40:43], s[4:5], 0x40
    0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
    0x3420_0085, // v_lshlrev_b32 v16, 5, v0
    0x7E04_0281, // v_mov_b32 v2, 1
    0x360A_0087, // v_and_b32 v5, 7, v0
    0xD548_0004,
    0x0209_0700, // v_bfe_u32 v4, v0, 3, 2
    0xBE92_037E, // s_mov_b32 s18, exec_lo
    0xBE8E_0380, // s_mov_b32 s14, 0
    0x7DAA_0A80, // v_cmpx_ne_u32 0, v5
    0xBF88_000B, // s_cbranch_execz done
    0x4A04_000E, // v_add_nc_u32 v2, s14, v0
    0x7D84_080E, // v_cmp_eq_u32 vcc_lo, s14, v4
    0xBE94_3C6A, // s_and_saveexec_b32 s20, vcc_lo
    0x7E04_0280, // v_mov_b32 v2, 0
    0x8A7E_7E14, // s_andn2_b32 exec_lo, s20, exec_lo
    0xBF88_0005, // s_cbranch_execz done
    0x810E_810E, // s_add_i32 s14, s14, 1
    0x7D82_0A0E, // v_cmp_lt_u32 vcc_lo, s14, v5
    0x0204_0481, // v_cndmask_b32 v2, 1, v2, vcc_lo
    0x877E_6A7E, // s_and_b32 exec_lo, exec_lo, vcc_lo
    0xBF89_FFF5, // s_cbranch_execnz loop
    0xBEFE_0312, // s_mov_b32 exec_lo, s18
    0xE070_1000,
    0x800A_0210, // buffer_store_dword v2, v16, s[40:43], 0 offen
    0xBF81_0000, // s_endpgm
];

/// The same, with EXEC narrowed to the lanes that end for the last write.
const NARROWED: &[u32] = &[
    0xBE84_0300, // s_mov_b32 s4, s0
    0xBE85_0380, // s_mov_b32 s5, 0
    0xF408_0A02,
    0xFA00_0040, // s_load_dwordx4 s[40:43], s[4:5], 0x40
    0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
    0x3420_0085, // v_lshlrev_b32 v16, 5, v0
    0x7E04_0281, // v_mov_b32 v2, 1
    0x360A_0087, // v_and_b32 v5, 7, v0
    0xD548_0004,
    0x0209_0700, // v_bfe_u32 v4, v0, 3, 2
    0xBE92_037E, // s_mov_b32 s18, exec_lo
    0xBE8E_0380, // s_mov_b32 s14, 0
    0x7DAA_0A80, // v_cmpx_ne_u32 0, v5
    0xBF88_000C, // s_cbranch_execz done
    0x4A04_000E, // v_add_nc_u32 v2, s14, v0
    0x7D84_080E, // v_cmp_eq_u32 vcc_lo, s14, v4
    0xBE94_3C6A, // s_and_saveexec_b32 s20, vcc_lo
    0x7E04_0280, // v_mov_b32 v2, 0
    0x8A7E_7E14, // s_andn2_b32 exec_lo, s20, exec_lo
    0xBF88_0006, // s_cbranch_execz done
    0x810E_810E, // s_add_i32 s14, s14, 1
    0xBE95_037E, // s_mov_b32 s21, exec_lo
    0x7DAC_0A0E, // v_cmpx_ge_u32 s14, v5
    0x7E04_0281, // v_mov_b32 v2, 1
    0x8A7E_7E15, // s_andn2_b32 exec_lo, s21, exec_lo
    0xBF89_FFF4, // s_cbranch_execnz loop
    0xBEFE_0312, // s_mov_b32 exec_lo, s18
    0xE070_1000,
    0x800A_0210, // buffer_store_dword v2, v16, s[40:43], 0 offen
    0xBF81_0000, // s_endpgm
];

/// [`CHOSEN`] as a wave64 program.
const CHOSEN_WAVE64: &[u32] = &[
    0xBE84_0300, // s_mov_b32 s4, s0
    0xBE85_0380, // s_mov_b32 s5, 0
    0xF408_0A02,
    0xFA00_0040, // s_load_dwordx4 s[40:43], s[4:5], 0x40
    0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
    0x3420_0085, // v_lshlrev_b32 v16, 5, v0
    0x7E04_0281, // v_mov_b32 v2, 1
    0x360A_0087, // v_and_b32 v5, 7, v0
    0xD548_0004,
    0x0209_0700, // v_bfe_u32 v4, v0, 3, 2
    0xBE92_047E, // s_mov_b64 s[18:19], exec
    0xBE8E_0380, // s_mov_b32 s14, 0
    0x7DAA_0A80, // v_cmpx_ne_u32 0, v5
    0xBF88_000B, // s_cbranch_execz done
    0x4A04_000E, // v_add_nc_u32 v2, s14, v0
    0x7D84_080E, // v_cmp_eq_u32 vcc, s14, v4
    0xBE94_246A, // s_and_saveexec_b64 s[20:21], vcc
    0x7E04_0280, // v_mov_b32 v2, 0
    0x8AFE_7E14, // s_andn2_b64 exec, s[20:21], exec
    0xBF88_0005, // s_cbranch_execz done
    0x810E_810E, // s_add_i32 s14, s14, 1
    0x7D82_0A0E, // v_cmp_lt_u32 vcc, s14, v5
    0x0204_0481, // v_cndmask_b32 v2, 1, v2, vcc
    0x87FE_6A7E, // s_and_b64 exec, exec, vcc
    0xBF89_FFF5, // s_cbranch_execnz loop
    0xBEFE_0412, // s_mov_b64 exec, s[18:19]
    0xE070_1000,
    0x800A_0210, // buffer_store_dword v2, v16, s[40:43], 0 offen
    0xBF81_0000, // s_endpgm
];

const PROGRAMS: [(&str, &[u32], bool); 3] =
    [("chosen", CHOSEN, false), ("narrowed", NARROWED, false), ("chosen, wave64", CHOSEN_WAVE64, true)];

/// `words` for one group of 64 threads on a host of 32-lane waves, with the clean-up passes `passes`.
fn lowered(words: &[u32], wave64: bool, passes: u32) -> lower::Lowered {
    let mut native = native(words, 64, 0);
    native.wave64 = wave64;
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("track");
    let io = io::raise(&p, &native).expect("io::raise");
    let _clean = CleanScope::new(passes);
    lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
        view_marks: false,
        atomic_locks: false,
        atomic_lock_rounds: false,
        atomic_umax: false,
        bias_as_gradients: false,
        narrow_waves: false,
        halves_local: Default::default(),
        mac: Default::default(),
        host_wave32: true,
    })
    .expect("translated")
}

/// The pass changes these programs, on top of either set of passes the launcher asks for, and they do what they did.
#[test]
fn a_loop_left_two_ways_does_the_same_with_its_joins_settled() {
    let older = clean::DEAD | clean::FOLD | clean::REUSE | clean::FACTS | clean::LOADS;
    for (name, words, wave64) in PROGRAMS {
        for passes in [older, clean::ALL] {
            let without = lowered(words, wave64, passes);
            check::arm(true);
            let with = lowered(words, wave64, passes | clean::SETTLED);
            let report = check::take(&with.dxil).expect("the passes ran on the module written");
            check::arm(false);
            // `WINMAC_SHADER_CLEAN_TESTS` can ask for the pass in both.
            if clean_in_tests() & clean::SETTLED == 0 {
                assert_ne!(without.dxil, with.dxil, "{name}, {passes}");
            }
            assert_eq!((report.differs, report.ssa_after), (None, None), "{name}, {passes}");
        }
    }
}

#[cfg(windows)]
#[test]
fn a_loop_left_two_ways_gives_the_consoles_values_on_every_gpu() {
    let want: Vec<u32> = (0..64).map(|v0| u32::from(v0 >> 3 & 3 >= v0 & 7)).collect();
    let mut failed = Vec::new();
    for (name, words, wave64) in PROGRAMS {
        for (how, passes) in [("as usual", clean::ALL), ("settled", clean::ALL | clean::SETTLED)] {
            let what = format!("{name}, {how}");
            failed.extend(super::whole_wave_tests::gpu::run(&what, lowered(words, wave64, passes), 64, &want));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}
