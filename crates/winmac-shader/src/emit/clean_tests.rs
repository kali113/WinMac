//! Mac: `Options::shader_clean` (the clean-up passes of `bitcode::opt`)
//! reaches the translation; off, the translation is the
//! one without it, byte for byte.

use super::bitcode::opt::check;
use super::container::SigElement;
use super::shader::{CleanScope, Shader, clean_in_tests};
use super::{Options, clean, container, emit_with};
use crate::dxbc::{Container, FourCC};
use crate::native::{ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
use crate::{io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

/// `v_mov_b32 v<dst>, <src>` (128 + k: the constant k).
const fn v_mov(dst: u8, src: u32) -> u32 {
    0x7E00_0200 | (dst as u32) << 17 | src
}

/// A pixel program: four constants to render target 0.
fn colour() -> NativeProgram {
    let mut w: Vec<u32> = (0..4).map(|k| v_mov(k, 128 + u32::from(k))).collect();
    w.extend([0xF800_180F, 0x0302_0100]); // exp mrt0, v0, v1, v2, v3 done vm
    w.push(S_ENDPGM);
    NativeProgram {
        stage: HwStage::Ps,
        wave64: false,
        vgprs: 16,
        layout: vec![],
        used: vec![],
        io: StageIo::Ps {
            inputs: vec![],
            input_addr: 0xF02,
            db_shader_control: 0,
            patches: vec![],
        },
        code: w.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// A program gets the passes of its thread's scope; a scope's end gives
/// the earlier ones back.
#[test]
fn a_program_gets_the_clean_up_of_its_scope() {
    let base = clean_in_tests();
    assert_eq!(Shader::new(false).clean, base);
    {
        let _outer = CleanScope::new(clean::ALL);
        assert_eq!(Shader::new(true).clean, clean::ALL | base);
        {
            let _inner = CleanScope::new(clean::DEAD | 1 << 20);
            assert_eq!(
                Shader::new(true).clean,
                clean::DEAD | base,
                "bits past the passes are dropped"
            );
        }
        assert_eq!(Shader::new(true).clean, clean::ALL | base);
    }
    assert_eq!(Shader::new(false).clean, base);
    // The suite's switch, when it is set.
    if std::env::var("WINMAC_SHADER_CLEAN_TESTS").is_ok_and(|v| v.trim() == "1") {
        assert_eq!(base, clean::ALL);
    }
}

/// Off, the translation is the default one; on, the passes run on it,
/// leave no more instructions than there were and do what it did.
#[test]
fn the_clean_up_option_reaches_the_translation() {
    if clean_in_tests() != 0 {
        // Every program already gets the passes: off cannot be told apart.
        return;
    }
    let native = colour();
    let target = SigElement {
        name: "SV_Target".into(),
        index: 0,
        kind: 16,
        comp: 9,
        interp: 0,
        row: Some(0),
        col: 0,
        cols: 4,
        usage: 0,
        half: false,
    };
    let osg1 = container::signature(&[target], false);
    let bytes = crate::dxbc::build(&[(FourCC::OSG1, &osg1)]);
    let c = Container::parse(&bytes).unwrap();
    let p = ir::build(&native.patched_code(), native.wave64, native.vgprs).unwrap();
    let st = structure::structure(&p).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let io = io::raise(&p, &native).unwrap();
    let emit = |options| emit_with(&c, &native, &p, &st, &io, &res, options).unwrap();
    let plain = emit(Options::default());
    assert_eq!(
        emit(Options {
            shader_clean: 0,
            ..Default::default()
        })
        .dxil,
        plain.dxil
    );
    check::arm(true);
    let on = emit(Options {
        shader_clean: clean::ALL,
        ..Default::default()
    });
    let report = check::take(&on.dxil).expect("the passes ran on the module written");
    check::arm(false);
    assert!(report.after.1 <= report.before.1, "{report:?}");
    assert_eq!(report.differs, None);
    assert_eq!(
        (report.ssa_before.as_deref(), report.ssa_after.as_deref()),
        (None, None)
    );
}

/// A group of 8 by 8 threads that share two dwords each: every thread reads
/// its own from a buffer, stores them by its id, meets the group, reads two
/// neighbours' and writes the sums.
fn tile(wave64: bool) -> NativeProgram {
    const CODE: [u32; 24] = [
        0xBE84_0300, // s_mov_b32 s4, s0
        0xBE85_0380, // s_mov_b32 s5, 0
        0xF408_0A02, 0xFA00_0040, // s_load_dwordx4 s[40:43], s[4:5], 0x40
        0x3406_0283, // v_lshlrev_b32 v3, 3, v1
        0x4A06_0103, // v_add_nc_u32 v3, v3, v0
        0x3408_0683, // v_lshlrev_b32 v4, 3, v3
        0x3420_0684, // v_lshlrev_b32 v16, 4, v3
        0xE034_1000, 0x800A_0610, // buffer_load_dwordx2 v[6:7], v16, s[40:43], 0 offen
        0xD838_0100, 0x0007_0604, // ds_write2_b32 v4, v6, v7 offset1:1
        0xBF8A_0000, // s_barrier
        0x3A0A_0888, // v_xor_b32 v5, 8, v4
        0xD8DC_0100, 0x0800_0005, // ds_read2_b32 v[8:9], v5 offset1:1
        0x3A0A_08C0, // v_xor_b32 v5, 64, v4
        0xD9D8_0000, 0x0A00_0005, // ds_read_b64 v[10:11], v5
        0x0610_1508, // v_add_f32 v8, v8, v10
        0x0612_1709, // v_add_f32 v9, v9, v11
        0xE074_1000, 0x800A_0810, // buffer_store_dwordx2 v[8:9], v16, s[40:43], 0 offen
        S_ENDPGM,
    ];
    let table = |kind, table_offset_dwords, dwords| UsedResource {
        kind,
        root: RootType::Table,
        table_offset_dwords,
        lower_bound: 0,
        stride: 0,
        dwords,
        user_data: 0,
        slot: 0,
    };
    NativeProgram {
        stage: HwStage::Cs,
        wave64,
        vgprs: 32,
        layout: vec![RootParam {
            root: RootType::Table,
            table_offset_dwords: 0,
            sgprs: 1,
            base_register: 0,
            user_data: 0,
            slot: 0,
        }],
        used: vec![table(ResourceType::Uav, 16, 4)],
        io: StageIo::Cs(ComputeIo {
            // One user SGPR, the thread's id along two axes, 512 bytes of group-shared memory.
            rsrc2: 1 << 1 | 1 << 11 | 1 << 15,
            threads: [8, 8, 1],
        }),
        code: CODE.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// `clean::RANGE` on a whole program: its places in group-shared memory are
/// all inside, so the branches round its stores go and the group does what
/// it did. The passes that run unasked leave them all.
#[test]
fn places_by_thread_id_are_not_checked() {
    if clean_in_tests() != 0 {
        return;
    }
    let bytes = crate::dxbc::build(&[]);
    let c = Container::parse(&bytes).unwrap();
    for (wave64, host_wave32) in [(false, true), (true, false)] {
        let native = tile(wave64);
        let p = ir::build(&native.patched_code(), native.wave64, native.vgprs).unwrap();
        let st = structure::structure(&p).unwrap();
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
        let io = io::raise(&p, &native).unwrap();
        let written = |shader_clean| {
            check::arm(true);
            let options = Options { shader_clean, host_wave32, ..Default::default() };
            let made = emit_with(&c, &native, &p, &st, &io, &res, options).unwrap();
            let report = check::take(&made.dxil).expect("the passes ran on the module written");
            check::arm(false);
            assert_eq!(report.differs, None);
            assert_eq!((report.ssa_before.as_deref(), report.ssa_after.as_deref()), (None, None));
            (report.before, report.after)
        };
        let (all, asked) = (written(clean::ALL), written(clean::ALL | clean::RANGE));
        assert_eq!((all.0.2, all.1.2, asked.1.2), (2, 2, 0), "conditional branches, wave64 {wave64}");
        assert!(asked.1.1 + 15 <= all.1.1, "instructions: {all:?}, {asked:?}");
    }
}
