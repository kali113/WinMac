//! `Options::first_reads` on console code, lowered as the title's programs are: the places of descriptors in a table are
//! seen as the lowering makes them, and the read of the texel a program then writes is changed.

use super::FirstReads;
use super::shader::{FirstReadsScope, clean_in_tests, last_first_reads};
use crate::native::{ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
use crate::{io, ir, resource, structure};

const IMAGE_LOAD: u32 = 0;
const IMAGE_STORE: u32 = 8;
const S_ENDPGM: u32 = 0xBF81_0000;

/// `s_load_dwordx8 s[dst:dst+7], s[12:13], offset`.
fn descriptor(dst: u32, offset: u32) -> [u32; 2] {
    [0x3D << 26 | 3 << 18 | dst << 6 | 12 >> 1, 125 << 25 | offset]
}

/// `v_mov_b32 dst, src`.
fn mov(dst: u32, src: u32) -> u32 {
    0x7E00_0200 | dst << 17 | src
}

/// `v_add_f32 dst, src, v[b]`.
fn add(dst: u32, src: u32, b: u32) -> u32 {
    3 << 25 | dst << 17 | b << 9 | src
}

/// A 2D image instruction on v[data..data+3] at (v4, v5), of the descriptor in s[at..at+7].
fn image(op: u32, data: u32, at: u32) -> [u32; 2] {
    [0x3C << 26 | op << 18 | 1 << 12 | 0xF << 8 | 1 << 3, (at >> 2) << 16 | data << 8 | 4]
}

/// A program with a table (s12) of two textures it reads and writes: what it finds of `body`, whose descriptors are in
/// s[16..] and s[24..]. The texel is (s8, s9).
fn found(body: &[[u32; 2]], mixes: impl Fn(usize) -> Vec<u32>, wave64: bool) -> Option<FirstReads> {
    let mut words = vec![0xBE80_0380 | 13 << 16]; // s13 = 0: the table's high dword
    words.extend(descriptor(16, 0));
    words.extend(descriptor(24, 32));
    words.extend([mov(4, 8), mov(5, 9)]);
    words.extend((0..4).map(|k| mov(k, k)));
    for (n, op) in body.iter().enumerate() {
        words.extend(op);
        words.extend(mixes(n));
    }
    words.push(S_ENDPGM);
    let root = |root, sgprs, user_data, slot| RootParam { root, table_offset_dwords: 0, sgprs, base_register: 0, user_data, slot };
    let used = |table_offset_dwords| UsedResource {
        kind: ResourceType::Uav,
        root: RootType::Table,
        table_offset_dwords,
        lower_bound: 0,
        stride: 0,
        dwords: 8,
        user_data: 12,
        slot: 1,
    };
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64,
        vgprs: 8,
        layout: vec![root(RootType::Constants, 12, 0, 0), root(RootType::Table, 1, 12, 1)],
        used: vec![used(0), used(8)],
        io: StageIo::Cs(ComputeIo { rsrc2: 13 << 1, threads: [8, 8, 1] }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, &native).expect("io::raise");
    let _scope = FirstReadsScope::new(true);
    super::lower::lower(&super::lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
        atomic_locks: false,
        halves_local: Default::default(),
        mac: Default::default(),
        atomic_lock_rounds: false,
        atomic_umax: false,
        bias_as_gradients: false,
        host_wave32: wave64,
        narrow_waves: wave64,
        view_marks: false,
    })
    .expect("lower");
    last_first_reads()
}

/// v0..v3 = what was read into v0..v3 plus 1.
fn mixed() -> Vec<u32> {
    (0..4).map(|k| add(k, 242, k)).collect()
}

#[test]
fn the_texel_a_program_mixes_with_its_last_value_is_read_through_a_read_only_view() {
    if clean_in_tests() != 0 {
        return; // `Shader::finish` leaves the reads alone while the passes are checked.
    }
    let (load, store) = (|at| image(IMAGE_LOAD, 0, at), |at| image(IMAGE_STORE, 0, at));
    for wave64 in [false, true] {
        // One texture written, the other read, mixed and written back.
        let got = found(&[store(16), load(24), store(24)], |n| if n == 1 { mixed() } else { Vec::new() }, wave64);
        assert_eq!(got, Some(FirstReads { changed: 1, ..FirstReads::default() }), "wave64 {wave64}");
        // The same texture written before the read.
        let got = found(&[store(24), load(24), store(24)], |n| if n == 1 { mixed() } else { Vec::new() }, wave64);
        assert_eq!(got, Some(FirstReads { after_a_write: 1, ..FirstReads::default() }), "wave64 {wave64}");
        // Read into v0..v3, which go to the other texture; its own is written with something else first.
        let got = found(&[load(24), image(IMAGE_STORE, 4, 24), store(16)], |_| Vec::new(), wave64);
        assert_eq!(got, Some(FirstReads { before_a_free_write: 1, ..FirstReads::default() }), "wave64 {wave64}");
    }
}

/// The program for tests on a device reads its second texture once through a read-only view.
#[test]
fn the_device_tests_program_has_one_read_to_change() {
    if clean_in_tests() != 0 {
        return;
    }
    let plain = super::first_reads_program::container(false);
    assert_eq!(super::first_reads_program::container(false), plain);
    assert_ne!(super::first_reads_program::container(true), plain);
    assert_eq!(last_first_reads(), Some(FirstReads { changed: 1, after_a_write: 1, ..FirstReads::default() }));
}
