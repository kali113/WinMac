//! What a compute program says of the memory it touches
//! (`Options::reach`), on made-up console programs. That no access is
//! outside is held for every compute program any test makes
//! (`bitcode::reach::check`); here is that the ranges are as narrow as the
//! program lets them be, and that what it does not tell stays untold.

use super::lower;
use crate::native::{ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
use crate::reach::{Dispatch, Kind, Reach, Touched, Where, why};
use crate::{io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;
const WAIT: u32 = 0xBF8C_0000;
/// v0 is the lane's place in its group; `v_lshlrev_b32 v1, 2, v0`.
const V1_IS_FOUR_X: u32 = 0x1A << 25 | 1 << 17 | 130;
const V1_IS_0: u32 = 0x7E00_0000 | 1 << 17 | 1 << 9 | 128;

/// GLOBAL `op` at `s[saddr:saddr+1] + vaddr + offset` (12: load a dword, 28: store one).
fn global(op: u32, vdst: u8, vaddr: u8, data: u8, saddr: u8, offset: u32) -> [u32; 2] {
    [
        0x37 << 26 | op << 18 | 2 << 14 | (offset & 0xFFF),
        u32::from(vaddr) | u32::from(data) << 8 | u32::from(saddr) << 16 | u32::from(vdst) << 24,
    ]
}

fn s_load(op: u32, sdata: u8, sbase: u8, offset: u32) -> [u32; 2] {
    [0x3D << 26 | op << 18 | u32::from(sdata) << 6 | u32::from(sbase >> 1), 125 << 25 | offset]
}

fn param(root: RootType, sgprs: u32, user_data: u8, slot: u8) -> RootParam {
    RootParam { root, table_offset_dwords: 0, sgprs, base_register: 0, user_data, slot }
}

fn root_view(kind: ResourceType, user_data: u8, slot: u8) -> UsedResource {
    UsedResource { kind, root: RootType::Descriptor, table_offset_dwords: 0, lower_bound: 0, stride: 0, dwords: 2, user_data, slot }
}

fn reach(words: &[u32], layout: Vec<RootParam>, used: Vec<UsedResource>, threads: [u32; 3], on: bool) -> Option<Reach> {
    let sgprs = layout.iter().map(|p| u32::from(p.user_data) + p.sgprs).max().unwrap_or(0);
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 8,
        layout,
        used,
        io: StageIo::Cs(ComputeIo { rsrc2: sgprs << 1, threads }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("track");
    let io = io::raise(&p, &native).expect("io::raise");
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
        atomic_locks: false,
        atomic_lock_rounds: false,
        atomic_umax: false,
        bias_as_gradients: false,
        host_wave32: false,
        narrow_waves: false,
        halves_local: Default::default(),
        mac: lower::Mac { reach: on, ..Default::default() },
        view_marks: true,
    })
    .expect("lower")
    .reach
}

fn touch(r: &Reach, user: &[u32]) -> Vec<Touched> {
    let mut out = Vec::new();
    assert!(r.touch(&Dispatch { user, groups: Some([3, 1, 1]) }, &mut Vec::new(), &mut out));
    out
}

/// A root buffer read and one written: each at the bytes the lanes reach,
/// from its root address, though the host reads both through heap views.
#[test]
fn root_buffers_are_ranges_from_their_root_addresses() {
    let mut w = vec![V1_IS_FOUR_X];
    w.extend(global(12, 2, 1, 0, 2, 0x20));
    w.push(WAIT);
    w.extend(global(28, 0, 1, 2, 0, 0x100));
    w.push(S_ENDPGM);
    let layout = vec![param(RootType::Descriptor, 2, 0, 4), param(RootType::Descriptor, 2, 2, 7)];
    let used = vec![root_view(ResourceType::Uav, 0, 4), root_view(ResourceType::Srv, 2, 7)];
    let r = reach(&w, layout.clone(), used.clone(), [64, 1, 1], true).expect("a reach");
    // (Heap indices and offsets in the copies: they do not show.)
    let t = touch(&r, &[90, 0x4000, 91, 0xFFFF_F000]);
    assert_eq!(
        t,
        [
            Touched { write: false, kind: Kind::Buffer, at: Where::Root { slot: 7, from: 0x20, to: Some(0x20 + 64 * 4) } },
            Touched { write: true, kind: Kind::Buffer, at: Where::Root { slot: 4, from: 0x100, to: Some(0x100 + 64 * 4) } },
        ]
    );
    assert_eq!(reach(&w, layout, used, [64, 1, 1], false), None, "only where it is asked for");
}

/// Through a pointer in root constants: its title addresses. Through a
/// pointer read there: anything, because of data.
#[test]
fn pointers_are_told_from_constants_and_not_from_data() {
    let mut w = vec![V1_IS_0];
    w.extend(s_load(1, 4, 0, 8)); // s[4:5] = the pointer at +8
    w.push(WAIT);
    w.extend(global(12, 2, 1, 0, 4, 0));
    w.push(WAIT);
    w.extend(global(28, 0, 1, 2, 0, 0x40));
    w.push(S_ENDPGM);
    let r = reach(&w, vec![param(RootType::Constants, 2, 0, 0)], Vec::new(), [8, 1, 1], true).expect("a reach");
    let t = touch(&r, &[0x9_1000, 0x12]);
    let at = 0x12_0009_1000u64;
    let has = |write, at: &dyn Fn(Where) -> bool| t.iter().any(|t| t.write == write && at(t.at));
    assert!(has(true, &|w| w == Where::Title { from: at + 0x40, to: at + 0x44 }), "{t:x?}");
    assert!(has(false, &|w| w == Where::Title { from: at + 8, to: at + 12 }), "{t:x?}");
    assert!(has(false, &|w| matches!(w, Where::Any(y) if y & why::DATA != 0)), "{t:x?}");
    assert_eq!(t.iter().filter(|t| t.write).count(), 1);
}
