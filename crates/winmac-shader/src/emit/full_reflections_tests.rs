//! The five programs' changes, without the programs: that they fit, what they compute at either size, and that a
//! program of the filters' new shape is translated.

use std::collections::HashMap;

use super::super::bitcode::opt::check;
use super::super::shader::CleanScope;
use super::super::{clean, lower};
use super::*;
use crate::native::{ComputeIo, HwStage, ResourceType, RootParam, RootType, UsedResource};
use crate::{gfx10, io, ir, resource, structure};

/// A compute program of 64-lane waves and groups of 64 with one output buffer, its table's address in `s0`.
fn native(words: &[u32], lds_bytes: u32) -> NativeProgram {
    NativeProgram {
        stage: HwStage::Cs,
        wave64: true,
        vgprs: 32,
        layout: vec![RootParam {
            root: RootType::Table,
            table_offset_dwords: 0,
            sgprs: 1,
            base_register: 0,
            user_data: 0,
            slot: 0,
        }],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 16,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 0,
            slot: 0,
        }],
        io: StageIo::Cs(ComputeIo { rsrc2: 1 << 1 | lds_bytes.div_ceil(512) << 15, threads: [64, 1, 1] }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// `native` translated for a host of 32-lane waves (`halves`) or of 64.
fn lowered(native: &NativeProgram, halves: bool) -> lower::Lowered {
    let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
    let st = structure::structure(&p).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let io = io::raise(&p, native).unwrap();
    lower::lower(&lower::Parts {
        native,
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
        host_wave32: halves,
    })
    .unwrap_or_else(|e| panic!("not translated: {e}"))
}

/// Whether a word is a branch or the program's end, which the decoder would follow.
fn flows(word: u32) -> bool {
    matches!(word >> 16, 0xBF81 | 0xBF82 | 0xBF84 | 0xBF85 | 0xBF87)
}

/// `words` in SP3 syntax (all five are programs of 64-lane waves), an instruction of two words on one line and a
/// branch as `s_nop`.
fn text(words: &[u32]) -> Vec<String> {
    let mut bytes: Vec<u8> = words.iter().map(|&w| if flows(w) { S_NOP } else { w }).flat_map(|w| w.to_le_bytes()).collect();
    bytes.extend(0xBF81_0000u32.to_le_bytes()); // s_endpgm, where the decoder stops
    let all = gfx10::decode(&bytes).unwrap();
    all[..all.len() - 1].iter().map(|i| i.text(true)).collect()
}

fn edit(p: &Program, from: usize) -> &'static Edit {
    p.edits.iter().find(|e| e.from == from).unwrap()
}

/// One thread's registers and the scalar code's, for the few instructions the changes use. A register read before it
/// is written fails the test.
#[derive(Default)]
struct Thread {
    r: HashMap<String, u32>,
    scc: bool,
}

impl Thread {
    fn new(of: &[(&str, u32)]) -> Thread {
        Thread { r: of.iter().map(|&(k, v)| (k.to_owned(), v)).collect(), scc: false }
    }

    fn get(&self, op: &str) -> u32 {
        match op.parse::<i64>() {
            Ok(n) => n as u32,
            Err(_) => match op.strip_prefix("lit(0x") {
                Some(hex) => u32::from_str_radix(hex.trim_end_matches(')'), 16).unwrap(),
                None => *self.r.get(op).unwrap_or_else(|| panic!("{op} read before it is written")),
            },
        }
    }

    fn run(&mut self, line: &str) {
        let (name, ops) = line.split_once(' ').unwrap_or((line, ""));
        let ops: Vec<&str> = ops.split(", ").collect();
        let v = |n: usize| self.get(ops[n]);
        let made = match name {
            "s_nop" | "s_mov_b64" | "s_waitcnt" => return, // the masks: nothing of a thread's own
            "s_mov_b32" | "v_mov_b32" => v(1),
            "s_mul_i32" => v(1).wrapping_mul(v(2)),
            "s_add_i32" | "v_add_nc_u32" => v(1).wrapping_add(v(2)),
            "s_sub_i32" => v(1).wrapping_sub(v(2)),
            "s_and_b32" | "v_and_b32" => v(1) & v(2),
            "s_lshl_b32" => v(1) << v(2),
            "s_lshr_b32" => v(1) >> v(2),
            "v_lshlrev_b32" => v(2) << v(1),
            "v_lshrrev_b32" => v(2) >> v(1),
            "v_lshl_or_b32" => v(1) << v(2) | v(3),
            "v_lshl_add_u32" => (v(1) << v(2)).wrapping_add(v(3)),
            "v_add_lshl_u32" => v(1).wrapping_add(v(2)) << v(3),
            "s_cmp_lt_u32" => {
                self.scc = v(0) < v(1);
                return;
            }
            _ => panic!("instruction {line}"),
        };
        self.r.insert(ops[0].to_owned(), made);
    }
}

#[test]
fn every_change_fits_its_place_and_only_known_ones_are_padded() {
    for (n, p) in PROGRAMS.iter().enumerate() {
        assert_eq!((p.len % 4, p.hash.len()), (0, 16));
        assert!(PROGRAMS[..n].iter().all(|q| q.hash != p.hash && (q.len, q.fnv) != (p.len, p.fnv)));
        let mut taken = vec![false; p.len];
        for e in p.edits {
            assert_eq!((e.from % 4, e.to % 4), (0, 0));
            // Unused words of the title's heads become `s_nop`; every other change covers its place exactly, so no
            // half of an instruction is left.
            let padding = match (p.hash, e.from) {
                ("63381c3250b287fa" | "ff6fdf23ce0b9048", 0) => 3,
                ("63381c3250b287fa" | "ff6fdf23ce0b9048", 0x64) => 10,
                ("9a33a94e28209a2f", 0x88) => 16,
                ("9a33a94e28209a2f", 0x11e8c) => 1,
                _ => 0,
            };
            assert_eq!(e.to, e.from + 4 * (e.words.len() + padding), "{} {:#x}", p.hash, e.from);
            assert!(!taken[e.from..e.to].contains(&true), "{} {:#x}", p.hash, e.from);
            taken[e.from..e.to].fill(true);
            // Every word is part of an instruction the decoder knows.
            text(e.words);
        }
    }
}

#[test]
fn only_the_five_change_and_only_when_asked() {
    assert!(!ON.get() && with_full_reflections(true, || ON.get()) && !ON.get());
    assert!(full_reflections_for("ff6fdf23ce0b9048") && !full_reflections_for("34fb51b8a0312e82"));
    for p in PROGRAMS {
        // Another program of the same length: nothing.
        let mut other = native(&vec![S_NOP; p.len / 4], 1536);
        let before = other.clone();
        with_full_reflections(true, || apply(&mut other));
        assert_eq!(other, before);
        // The program itself, by its key: the places named and no other, and the shared memory.
        p.change(&mut other);
        for (at, w) in other.code.chunks_exact(4).enumerate() {
            let inside = p.edits.iter().any(|e| (e.from..e.to).contains(&(4 * at)));
            assert!(inside || w == S_NOP.to_le_bytes(), "{} {:#x}", p.hash, 4 * at);
        }
        let (StageIo::Cs(a), StageIo::Cs(b)) = (before.io, other.io) else { panic!() };
        assert_eq!(b.lds_bytes(), p.lds_bytes.unwrap_or(1536));
        assert_eq!((a.user_sgprs(), a.system_sgprs(), a.threads), (b.user_sgprs(), b.system_sgprs(), b.threads));
    }
}

/// The resolves' cache: every texel either size reads has an entry of its own, written before it is read, and the
/// positions lie behind the colours and inside the shared memory.
#[test]
fn the_cache_holds_what_a_group_reads_at_either_size() {
    // (program, the fill's index register, its x, y and entry registers, the fill's three places, the pixel's own
    // entry with its registers)
    for (p, index, x, y, entry_at, own_at, own) in [
        (&OPAQUE_RESOLVE, "v7", "v11", "v12", 0x3a8, 0x668, ("v12", "v11", "v6")),
        (&ALPHA_RESOLVE, "v6", "v14", "v15", 0x39c, 0x8c8, ("v7", "v8", "v9")),
    ] {
        let mut held = HashMap::new();
        for thread in 0..64u32 {
            let mut i = thread;
            loop {
                let mut t = Thread::new(&[(index, i)]);
                text(p.edits[0].words).iter().for_each(|l| t.run(l));
                let texel = (t.get(x), t.get(y));
                text(edit(p, entry_at).words).iter().for_each(|l| t.run(l));
                assert!(held.insert(t.get(x), texel).is_none(), "an entry written twice");
                // The fill's test: a thread leaves the loop in the pass whose index is 128 or more.
                assert_eq!(text(p.edits[2].words)[1], format!("v_cmpx_le_u32 exec, lit(0x00000080), {index}"));
                if 128 <= i {
                    break;
                }
                i += 64;
            }
        }
        assert_eq!(held.len(), 192);
        // A group's pixels lie on 4x4 texels at half size and 8x8 at full, from 2 on; a read goes two further.
        for texels in [4, 8] {
            for (tx, ty) in (0..texels + 4).flat_map(|x| (0..texels + 4).map(move |y| (x, y))) {
                let mut t = Thread::new(&[(own.0, tx), (own.1, ty)]);
                text(edit(p, own_at).words).iter().for_each(|l| t.run(l));
                assert_eq!(held.get(&t.get(own.2)), Some(&(tx, ty)), "{} {texels}", p.hash);
            }
        }
        let offsets: Vec<u32> = p
            .edits
            .iter()
            .flat_map(|e| text(e.words))
            .filter(|l| l.starts_with("ds_"))
            .map(|l| l.rsplit("offset:").next().unwrap().parse().unwrap())
            .collect();
        assert_eq!(offsets, [3332; 6], "{}: a position's store and its five reads", p.hash);
        assert!(260 + 12 * 256 <= 3332 && 3332 + 4 * 256 <= p.lds_bytes.unwrap());
    }
    // Every other shift that makes an entry of an x is by four as well.
    for (p, count) in [(&OPAQUE_RESOLVE, 3), (&ALPHA_RESOLVE, 9)] {
        let shifts: Vec<String> = p.edits[1..].iter().flat_map(|e| text(e.words)).filter(|l| l.contains("lsh")).collect();
        assert_eq!(shifts.len(), count);
        assert!(shifts.iter().all(|l| l.split(", ").any(|o| o == "4")), "{shifts:?}");
    }
}

/// The filters store a texel's colour at its four pixels at half size, as the title's code does, and at the texel at
/// full size.
#[test]
fn a_texel_is_stored_at_its_own_pixels() {
    for (p, places, ys, xs) in [
        (&FILTER_STD, [0x13dc, 0x1410, 0x145c, 0x14a4], ["v8", "v3", "v3", "v3"], ["v7", "v2", "v2", "v2"]),
        (&FILTER, [0x366c, 0x36a0, 0x36ec, 0x3734], ["v12", "v3", "v3", "v3"], ["v11", "v2", "v2", "v2"]),
    ] {
        for (s6, x, y) in [(1, 0, 0), (1, 663, 275), (2, 0, 0), (2, 1327, 551)] {
            let stored: Vec<(u32, u32)> = (0..4)
                .map(|k| {
                    let mut t = Thread::new(&[("s6", s6), ("v0", x), ("v1", y)]);
                    text(edit(p, 0xcc).words).iter().for_each(|l| t.run(l));
                    text(edit(p, places[k]).words).iter().for_each(|l| t.run(l));
                    (t.get(xs[k]), t.get(ys[k]))
                })
                .collect();
            let want = |(i, j): (u32, u32)| if s6 == 1 { (2 * x + i, 2 * y + j) } else { (x, y) };
            assert_eq!(stored, [(0, 1), (1, 1), (1, 0), (0, 0)].map(want), "{} {s6}", p.hash);
        }
    }
}

/// The water's resolve: a tile has one group at half size and four at full, and a texel's pixel follows the size.
#[test]
fn the_waters_groups_and_history_follow_the_size() {
    let head = text(edit(&WATER_RESOLVE, 0x88).words);
    let place = text(edit(&WATER_RESOLVE, 0x1d0).words);
    for (s75, group, tile, part) in [(1, 7, 7, 0), (2, 28, 7, 0), (2, 31, 7, 3)] {
        let mut t = Thread::new(&[("s75", s75), ("s16", s75 * s75), ("s10", group), ("v10", 21), ("v11", 9)]);
        head.iter().chain(&place).for_each(|l| t.run(l));
        assert_eq!((t.get("s6"), t.get("s17")), (tile, part));
        let scale = if s75 == 1 { 2 } else { 1 };
        assert_eq!((t.get("v0"), t.get("v1")), (21 * scale, 9 * scale));
        assert_eq!(t.get("s96"), scale - 1);
    }
    // The branches land where the comments say: `s_cbranch` words count from the instruction after them.
    let lands = |from: usize, k: usize| {
        let w = edit(&WATER_RESOLVE, from).words[k];
        (from + 4 * k + 4).wrapping_add_signed(4 * isize::from(w as u16 as i16))
    };
    assert_eq!((lands(0x11e8c, 3), lands(0x12f7c, 0), lands(0x12f8c, 5)), (0x11f48, 0x12f8c, 0x131d4));
}

/// A program of the filters' shape: their changed head and passes around a body made up here, which stores a thread's
/// texel. `size`: `s6` (1 half, 2 full). Where each piece starts is the filter's place, after `lead` words.
fn passes(p: &Program, size: u32, group: u32) -> (Vec<u32>, usize) {
    let lead = [
        0xBE84_0300, // s_mov_b32 s4, s0
        0xBE85_0380, // s_mov_b32 s5, 0
        0xF408_0A02,
        0xFA00_0040, // s_load_dwordx4 s[40:43], s[4:5], 0x40: the output
        0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
        0xBE8A_0380 + group, // s_mov_b32 s10, group
        0x2C02_0083, // v_lshrrev_b32 v1, 3, v0: the thread's place in its 8x8
        0x3600_0087, // v_and_b32 v0, 7, v0
    ];
    let mut w = vec![S_NOP; 0x100 / 4];
    for e in p.edits.iter().filter(|e| e.to <= 0x100) {
        w[e.from / 4..e.from / 4 + e.words.len()].copy_from_slice(e.words);
    }
    w[0x28 / 4] = 0xBE86_0380 + size; // s_mov_b32 s6, size (the title's code finds it from its constants)
    w[0xd0 / 4] = 0x8F02_8309; // s_lshl_b32 s2, s9, 3: a tile's corner over two, as its list has it
    w[0xd4 / 4] = 0xBE83_0380; // s_mov_b32 s3, 0
    w.extend([
        0x870B_8100, // s_and_b32 s11, s0, 1: the 8x8 of the tile
        0x8F0B_830B, // s_lshl_b32 s11, s11, 3
        0x810B_020B, // s_add_i32 s11, s11, s2
        0x4A00_000B, // v_add_nc_u32 v0, s11, v0: the texel
        0x900C_8100, // s_lshr_b32 s12, s0, 1
        0x8F0C_830C, // s_lshl_b32 s12, s12, 3
        0x810C_030C, // s_add_i32 s12, s12, s3
        0x4A02_020C, // v_add_nc_u32 v1, s12, v1
        0x3420_0288, // v_lshlrev_b32 v16, 8, v1
        0x4A20_2100, // v_add_nc_u32 v16, v0, v16
        0x3420_2082, // v_lshlrev_b32 v16, 2, v16
        0xE070_1000,
        0x800A_0010, // buffer_store_dword v0, v16, s[40:43], 0 offen
    ]);
    let back = 0x70 / 4 - (w.len() as i32 + 1);
    w.push(0xBF82_0000 | back as u32 & 0xFFFF); // s_branch 0x70, as at the filter's end
    (lead.into_iter().chain(w).collect(), lead.len())
}

/// The texels one thread of [`passes`] stores, by running its code.
fn stored(code: &[u32], thread: u32) -> Vec<(u32, u32)> {
    let mut t = Thread::new(&[("v0", thread), ("s0", 0)]);
    let (mut at, mut out) = (0usize, Vec::new());
    for _ in 0..2000 {
        let w = code[at];
        let jump = |at: usize| (at + 1).wrapping_add_signed(isize::from(w as u16 as i16));
        match w >> 16 {
            0xBF81 => return out,
            0xBF82 => at = jump(at),
            0xBF84 => at = if t.scc { at + 1 } else { jump(at) },
            _ => {
                let line = text(&code[at..at + 1 + usize::from(matches!(w >> 24, 0xF4 | 0xE0))]).remove(0);
                if line.starts_with("buffer_store") {
                    out.push((t.get("v0"), t.get("v1")));
                } else if !line.starts_with("s_load") {
                    t.run(&line);
                }
                at += if matches!(w >> 24, 0xF4 | 0xE0) { 2 } else { 1 };
            }
        }
    }
    panic!("no end");
}

/// A group filters its tile's 8x8 texels at half size, and all 16x16 of them in four passes at full size.
#[test]
fn a_group_filters_its_whole_tile_at_either_size() {
    for p in [&FILTER_STD, &FILTER] {
        for (size, side, tile) in [(1, 8, 5), (2, 16, 5)] {
            let (code, _) = passes(p, size, tile);
            let mut all: Vec<_> = (0..64).flat_map(|thread| stored(&code, thread)).collect();
            all.sort();
            let want: Vec<_> = (0..side).flat_map(|x| (0..side).map(move |y| (tile * side + x, y))).collect();
            assert_eq!(all, want, "{} {size}", p.hash);
        }
        // The filter's two ends go to the same place.
        for from in [p.edits[8].from, p.edits[9].from] {
            let w = edit(p, from).words[0];
            assert_eq!(w >> 16, 0xBF82);
            assert_eq!((from + 4).wrapping_add_signed(4 * isize::from(w as u16 as i16)), 0x70);
        }
    }
}

/// The translator takes the shape, for a host of 64-lane waves and in halves, and the translation makes as many
/// passes: one store at half size, four at full.
#[test]
fn the_passes_are_translated() {
    for (size, stores) in [(1, 1), (2, 4)] {
        for halves in [false, true] {
            let (code, _) = passes(&FILTER_STD, size, 5);
            let n = native(&code, 0);
            let _scope = CleanScope::new(clean::ALL);
            check::arm(true);
            let made = lowered(&n, halves);
            let report = check::take(&made.dxil).expect("checked");
            check::arm(false);
            assert_eq!((report.differs, report.ssa_after, report.cut), (None, None, false));
            assert_eq!(report.stores, stores, "size {size}, halves {halves}");
        }
    }
}
