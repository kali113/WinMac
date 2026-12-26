//! `Mac::fast_constants`: the numbers a program reads, and the memory it
//! reads them from, with and without it (`bitcode::opt::views`).

use super::super::{Lowered, Mac, Parts, lower, take_constant_loads};
use crate::emit::bitcode::opt::views::{Did, Entry, Input, PAGE, watch};
use crate::emit::{READABLE_VIEW, clean, shader::CleanScope};
use crate::native::{ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
use crate::{io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;
const NULL: u32 = 0x7D;
/// Where the test's heap entries are in memory: the view of memory that is
/// always there, and the program's own output.
const THERE: u64 = 0x77_0000_0000;
const OUT: u64 = 0x66_0000_0000;

/// `s_buffer_load_dword*` of `1 << log` dwords from byte `at` (`soffset` a
/// scalar register, or [`NULL`]).
#[derive(Clone, Copy, Debug)]
struct Load {
    log: u32,
    at: u32,
    soffset: u32,
    glc: bool,
}

const fn load(log: u32, at: u32) -> Load {
    Load { log, at, soffset: NULL, glc: false }
}

/// A one-thread program that does `loads`, each from the constant buffer at
/// table dword 0 (user data 0), and stores every dword read; `extra` comes
/// first.
fn program(loads: &[Load], extra: &[u32]) -> Vec<u32> {
    let mut w = vec![
        0xBE84_0300, // s_mov_b32 s4, s0
        0xBE85_0380, // s_mov_b32 s5, 0
        0xF408_0202, 0xFA00_0000, // s_load_dwordx4 s[8:11], s[4:5], 0
        0xF408_0302, 0xFA00_0020, // s_load_dwordx4 s[12:15], s[4:5], 0x20
        0xBE86_0390, // s_mov_b32 s6, 16 (inline)
        0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
    ];
    w.extend(extra);
    let mut to = 0;
    for l in loads {
        w.extend([
            0xF420_0404 | l.log << 18 | u32::from(l.glc) << 16, // s_buffer_load_dword* s[16:..], s[8:11]
            l.soffset << 25 | l.at,
            0xBF8C_C07F,
        ]);
        for k in 0..1 << l.log {
            w.extend([
                0x7E02_0210 + k, // v_mov_b32 v1, s<16 + k>
                0xE070_0000 | to, // buffer_store_dword v1, off, s[12:15], 0 offset:<to>
                0x8003_0100,
            ]);
            to += 4;
        }
    }
    assert!(to <= 4096);
    w.push(S_ENDPGM);
    w
}

fn lowered(words: &[u32], kind: ResourceType, mac: Mac) -> Lowered {
    let view = |kind, table_offset_dwords| UsedResource {
        kind,
        root: RootType::Table,
        table_offset_dwords,
        lower_bound: 0,
        stride: 0,
        dwords: 4,
        user_data: 0,
        slot: 0,
    };
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 256,
        layout: vec![RootParam {
            root: RootType::Table,
            table_offset_dwords: 0,
            sgprs: 1,
            base_register: 0,
            user_data: 0,
            slot: 0,
        }],
        used: vec![view(kind, 0), view(ResourceType::Uav, 8)],
        io: StageIo::Cs(ComputeIo { rsrc2: 1 << 15 | 2 << 1, threads: [1, 1, 1] }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, false, 256).unwrap();
    let st = structure::structure(&p).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let io = io::raise(&p, &native).unwrap();
    lower(&Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![],
        outputs: vec![],
        prims: vec![],
        mesh_stride: 0,
        atomic_locks: false,
        atomic_lock_rounds: false,
        atomic_umax: false,
        bias_as_gradients: false,
        host_wave32: false,
        narrow_waves: false,
        halves_local: Default::default(),
        mac,
        view_marks: false,
    })
    .unwrap()
}

/// The table is at heap index 5: the constant buffer there (its address and
/// length in the user data past the program's own), the output at 6.
fn heap(user: &[u32], index: u64) -> Entry {
    match index {
        5 => Entry { at: u64::from(user[1]) << 32 | u64::from(user[2]), bytes: user[3] },
        6 => Entry { at: OUT, bytes: 4096 },
        i if i == u64::from(READABLE_VIEW) => Entry { at: THERE, bytes: 0 },
        i => panic!("heap index {i}"),
    }
}

fn input(e: Entry) -> Input {
    Input { user: vec![5 * 32, (e.at >> 32) as u32, e.at as u32, e.bytes], heap }
}

/// What the program does on each view, without and with the setting, with
/// the clean-up passes off and on.
fn both(words: &[u32], views: &[Entry], wide: bool) -> [Vec<Did>; 2] {
    [false, true].map(|fast| {
        let _passes = CleanScope::new(clean::ALL);
        let mac = Mac { fast_constants: fast, wide_loads: wide, ..Default::default() };
        let inputs = views.iter().map(|&e| input(e)).collect();
        let (_, mut did) = watch(inputs, || lowered(words, ResourceType::Cbv, mac));
        assert_eq!(did.len(), 2, "before and after the passes");
        let after = did.pop().unwrap();
        let before = did.pop().unwrap();
        for (a, b) in before.iter().zip(&after) {
            assert_eq!(a.stored, b.stored, "the passes keep what it stores");
        }
        after
    })
}

/// Every range `did` read is memory that is there: pages the view reaches
/// into, or the view that always is.
fn check_reads(e: Entry, did: &Did) {
    for &(at, bytes) in &did.rows {
        let there = (THERE..THERE + 16).contains(&at);
        let pages = e.at / PAGE * PAGE..(e.at + u64::from(e.bytes)).next_multiple_of(PAGE);
        let inside = e.bytes != 0 && pages.contains(&at) && pages.contains(&(at + bytes - 1));
        assert!(there || inside, "{bytes} bytes at {at:#x} of {e:x?}");
        assert!(there || at < e.at + u64::from(e.bytes), "a row past the end of {e:x?}: {at:#x}");
    }
}

/// Views that end anywhere, the last byte of memory there among them: the
/// same numbers, no raw read left, and no memory touched that is not there.
#[test]
fn every_length_reads_the_same_numbers() {
    let loads = [load(0, 0), load(0, 12), load(1, 8), load(2, 16), load(2, 24), load(3, 48), load(4, 64), load(4, 200)];
    let words = program(&loads, &[]);
    let mut views = vec![Entry::default()];
    for bytes in 0..=288 {
        // Ending just before a page that is not there (16-byte aligned, as
        // the title's are), and well inside one.
        let end = 0x12_3456_0000u64;
        views.push(Entry { at: (end - u64::from(bytes)) & !15, bytes });
        views.push(Entry { at: end + 256, bytes });
    }
    // An address without a length, and none with one's rest.
    views.push(Entry { at: 0x12_3456_0000, bytes: 0 });
    for wide in [false, true] {
        let [off, on] = both(&words, &views, wide);
        for ((e, a), b) in views.iter().zip(&off).zip(&on) {
            assert_eq!(a.stored, b.stored, "{e:x?}");
            assert_eq!(a.stored.len(), 1 + 1 + 2 + 4 + 4 + 8 + 16 + 16);
            assert!(a.rows.is_empty() && a.raw > 0);
            assert!(b.raw == 0 && !b.rows.is_empty(), "every load is taken");
            check_reads(*e, b);
            if e.bytes == 0 {
                assert!(b.stored.iter().all(|x| x.1 == 0), "an empty view reads 0");
                assert!(b.rows.iter().all(|r| r.0 == THERE), "and not from its own address");
            }
            if e.bytes == 288 {
                assert!(b.stored.iter().all(|x| x.1 != 0), "a whole view's own numbers");
            }
        }
    }
}

/// Made-up programs of up to 12 loads from anywhere in the 64 KiB, on views
/// of made-up lengths.
#[test]
fn made_up_loads_read_the_same_numbers() {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) % below
    };
    for _ in 0..200 {
        let near = next(3) != 0;
        let loads: Vec<Load> = (0..1 + next(12))
            .map(|_| {
                let log = next(5) as u32;
                let span = if near { 512 } else { 65536 };
                load(log, 4 * next((span - (4 << log)) / 4 + 1) as u32)
            })
            .collect();
        let views: Vec<Entry> = (0..40)
            .map(|n| {
                let bytes = match n {
                    0 => 65536,
                    1..20 => next(600) as u32,
                    _ => 16 * next(4097) as u32,
                };
                Entry { at: 0x7_0000_0000 + 16 * next(1 << 20), bytes }
            })
            .collect();
        let [off, on] = both(&program(&loads, &[]), &views, next(2) != 0);
        for ((e, a), b) in views.iter().zip(&off).zip(&on) {
            assert_eq!(a.stored, b.stored, "{loads:?} of {e:x?}");
            assert_eq!(b.raw, 0);
            check_reads(*e, b);
        }
    }
}

/// What is not known to read the same stays a raw read, and the
/// translation is then the one without the setting, byte for byte.
#[test]
fn other_loads_stay_as_they_were() {
    let on = Mac { fast_constants: true, ..Default::default() };
    let same = |words: &[u32], kind| lowered(words, kind, on).dxil == lowered(words, kind, Mac::default()).dxil;
    // Not a constant buffer.
    assert!(same(&program(&[load(2, 16)], &[]), ResourceType::Srv));
    // An offset in a register the code computes from what it loaded.
    let index = [0xF420_0184, 0xFA00_0000, 0xBF8C_C07F]; // s_buffer_load_dword s6, s[8:11], 0
    let words = program(&[Load { soffset: 6, ..load(2, 16) }], &index);
    let _ = take_constant_loads();
    let _ = lowered(&words, ResourceType::Cbv, on);
    assert_eq!(take_constant_loads(), [1, 1, 0], "the index is taken, the read at it is not");
    // A coherent read.
    assert!(same(&program(&[Load { glc: true, ..load(2, 16) }], &[]), ResourceType::Cbv));
    // Past what a constant buffer has, and wrapping round to its start.
    for at in [65536 - 12, 65536, 0x1F_FFFC] {
        assert!(same(&program(&[load(2, at)], &[]), ResourceType::Cbv), "{at:#x}");
    }
    // The last four dwords there are.
    assert!(!same(&program(&[load(2, 65536 - 16)], &[]), ResourceType::Cbv));
}

/// The count of loads it would take is there without it too.
#[test]
fn the_loads_it_takes_are_counted_without_it() {
    let words = program(&[load(0, 0), load(3, 32), load(2, 65536)], &[]);
    for fast in [false, true] {
        let _ = take_constant_loads();
        let _ = lowered(&words, ResourceType::Cbv, Mac { fast_constants: fast, ..Default::default() });
        assert_eq!(take_constant_loads(), [2, 1, 0]);
        assert_eq!(take_constant_loads(), [0; 3]);
    }
}
