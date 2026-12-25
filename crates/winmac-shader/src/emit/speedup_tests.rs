//! Checks of the switches that leave work out of a translation without changing its results: the same program is
//! translated with and without the switch, whole thread groups of both are run by the tests' interpreter
//! (`bitcode::opt::check::same`), and what every thread stores must be equal. The interpreter gives what a read of
//! title memory returns from its operands alone, so another texture, coordinate or offset shows as another result. It
//! does not know how a GPU or the shader converter runs the code.
//!
//! [`scan`] does so over a folder of the user's own containers, natively, without the title or a GPU.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::bitcode::opt::check::{Compared, Kept, fnv, keeping, same};
use super::{HostShader, Options, clean, translate_with};
use crate::ShaderError;
use crate::dxbc::{Container, FourCC};

/// The translation options the launcher gives a run on Metal with `RAYS=1` on Apple family 10.
fn launcher() -> Options {
    Options {
        atomic_locks: true,
        atomic_lock_rounds: true,
        atomic_native: true,
        bias_as_gradients: true,
        host_wave32: true,
        narrow_waves: true,
        halves_local: true,
        halves_shared_lds: true,
        early_depth: true,
        atomic_lock_helpers: true,
        atomic_lock_keys: true,
        halves_exchange: true,
        halves_walk: true,
        halves_whole_wave: true,
        halves_whole_wave_no_lds: true,
        halves_group_skip: true,
        halves_fast_first: true,
        halves_exec_ballot: true,
        wide_loads: true,
        quad_swap: true,
        lds_rounds: true,
        descriptor_as_data: true,
        f16_host: true,
        native_f16: true,
        f16_lean: true,
        fast_math: true,
        fast_flush: true,
        fast_minmax: true,
        fast_legacy_mul: true,
        dxil_fast_math: true,
        ray_queries: true,
        bvh_branch: 3,
        shader_clean: clean::ALL,
        ..Options::default()
    }
}

/// The switches under test: a name, and the options with it on.
type Switch = (&'static str, fn(Options) -> Options);
const SWITCHES: &[Switch] = &[
    ("texture width waterfall", |o| Options { texture_width_waterfall: true, ..o }),
    ("guarded texture waterfall", |o| Options { guarded_texture_waterfall: true, ..o }),
    ("LDS bounds elision", |o| Options { lds_bounds_elision: true, ..o }),
    ("wave64 ballot reuse", |o| Options { wave64_ballot_reuse: true, ..o }),
];

/// `options` with every switch of [`SWITCHES`] on.
fn all_on(options: Options) -> Options {
    SWITCHES.iter().fold(options, |o, s| s.1(o))
}

/// A synthetic compute program: tables of views at s0 and of samplers at s1.
#[derive(Clone)]
struct Program {
    words: Vec<u32>,
    wave64: bool,
    threads: [u32; 3],
    /// Units of 512 bytes.
    lds: u32,
}

impl Program {
    /// Its container, as another console compiler writes one (`native::fspx_program`): a texture range and a raw
    /// buffer for writes at dword 16 of the first table, a sampler range in the second.
    fn container(&self) -> Vec<u8> {
        let code: Vec<u8> = self.words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let mut packet = vec![0u8; 0x1C];
        for (k, t) in self.threads.iter().enumerate() {
            packet[0x0C + 2 * k..0x0E + 2 * k].copy_from_slice(&(*t as u16).to_le_bytes());
        }
        packet[0x12] = if self.wave64 { 0 } else { 1 << 4 };
        // 64 VGPRs; two user SGPRs, the LDS, and the threads' ids along the axes that have more than one.
        packet[0x14] = if self.wave64 { 15 } else { 7 };
        let ids = if self.threads[2] > 1 { 2 } else { u32::from(self.threads[1] > 1) };
        packet[0x18..0x1C].copy_from_slice(&(self.lds << 15 | ids << 11 | 2 << 1).to_le_bytes());
        let mut meta = vec![0u8; 0x18];
        meta[8..12].copy_from_slice(&(self.words.len() as u32).to_le_bytes());
        // The console's number for a root parameter that is a table.
        let table = 3;
        // (resource type, table offset, descriptor dwords, user-data dword and slot)
        for (kind, offset, dwords, slot) in [(0u8, 0u32, 8u8, 0u8), (3, 16, 4, 0), (1, 0, 4, 1)] {
            let mut r = [0u8; 32];
            (r[0], r[4], r[5]) = (0x41, kind, table);
            r[8..12].copy_from_slice(&offset.to_le_bytes());
            (r[20], r[21], r[22]) = (dwords, slot, slot);
            meta.extend(r);
        }
        let entries = [(0u32, &packet), (6, &code), (7, &meta)];
        let mut part = b"FSPX".to_vec();
        let mut at = 0x10 + 16 * entries.len();
        for w in [1, entries.len() as u32, 0] {
            part.extend(w.to_le_bytes());
        }
        for (kind, data) in entries {
            for w in [kind, at as u32, data.len() as u32, 0] {
                part.extend(w.to_le_bytes());
            }
            at += data.len();
        }
        for (_, data) in entries {
            part.extend(data);
        }
        crate::dxbc::build(&[(FourCC::ACCC, &part)])
    }

    /// Its translation as `options` say, and the module that wrote it.
    fn translated(&self, options: Options) -> (HostShader, Kept) {
        let (made, kept) = made(&self.container(), options).unwrap();
        (made.unwrap(), kept.expect("the module written"))
    }
}

/// Translates `program` with `on` and without, on the plain translation and on the launcher's, asserts that every
/// thread of a group does the same, and gives the modules without and with for each.
fn exact(program: &Program, on: fn(Options) -> Options) -> [(Kept, Kept); 2] {
    let plain = Options { host_wave32: true, narrow_waves: true, ..launcher_halves() };
    [plain, launcher()].map(|options| {
        let (off, want) = program.translated(options);
        let (with, got) = program.translated(on(options));
        assert_eq!((off.user_data, off.samplers), (with.user_data, with.samplers));
        match same(&want, &got) {
            Compared::Same(effects) => assert!(effects > 0, "the program stores nothing"),
            other => panic!("{other:?}"),
        }
        (want, got)
    })
}

/// What a wave64 program needs to run exactly in halves, and nothing else.
fn launcher_halves() -> Options {
    Options {
        halves_local: true,
        halves_shared_lds: true,
        halves_exchange: true,
        halves_walk: true,
        halves_whole_wave: true,
        lds_rounds: true,
        ..Options::default()
    }
}

/// Every file under `dir`, one of each name.
fn files(dir: &Path) -> Vec<PathBuf> {
    let (mut found, mut work) = (BTreeMap::new(), vec![dir.to_path_buf()]);
    while let Some(dir) = work.pop() {
        for e in std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())).flatten() {
            let path = e.path();
            if path.is_dir() {
                work.push(path);
            } else if let Some(name) = path.file_name() {
                found.insert(name.to_os_string(), path);
            }
        }
    }
    found.into_values().collect()
}

/// What one switch did over the containers.
#[derive(Default, Debug, Clone, PartialEq)]
struct Tally {
    translated: usize,
    refused: usize,
    changed: usize,
    /// Programs only one of the two translations refuses.
    refused_otherwise: usize,
    /// Of the changed: compared by [`same`], and those it cannot run.
    ran: usize,
    not_run: usize,
    differ: Vec<String>,
    /// Over the changed programs, without and with: DXIL bytes, instructions, group barriers.
    bytes: [usize; 2],
    instructions: [usize; 2],
    barriers: [usize; 2],
}

fn made(bytes: &[u8], options: Options) -> Result<(Result<HostShader, ShaderError>, Option<Kept>), String> {
    catch_unwind(AssertUnwindSafe(|| {
        keeping(|| translate_with(bytes, options), |made| made.as_ref().ok().map(|h| &h.dxil[..]))
    }))
    .map_err(|_| "panicked".to_string())
}

/// Every container under `SPEEDUP_SCAN_DIR` with the launcher's options, and with each switch of [`SWITCHES`] on top,
/// alone and all together: how many translations change, whether a program is refused that was not, code size, and
/// whether whole thread groups still do the same ([`same`]). `SPEEDUP_SCAN_OUT` gets one line a container with a hash
/// of its translation without the switches, to compare with the same run on another commit, and one a changed program.
/// It reads the user's own shaders in place: keep `SPEEDUP_SCAN_OUT` outside the repository.
///
/// `SPEEDUP_SCAN_DIR=<folder> SPEEDUP_SCAN_OUT=<file> cargo test --release -p winmac-shader --lib speedup_tests::scan --
/// --ignored --nocapture`; `SPEEDUP_SCAN_EVERY=20` takes every 20th.
#[test]
#[ignore = "requires SPEEDUP_SCAN_DIR with console shader containers"]
fn scan() {
    let dir = std::env::var("SPEEDUP_SCAN_DIR").expect("SPEEDUP_SCAN_DIR");
    let every = std::env::var("SPEEDUP_SCAN_EVERY").ok().and_then(|n| n.parse().ok()).unwrap_or(1usize);
    let files: Vec<_> = files(Path::new(&dir)).into_iter().step_by(every.max(1)).collect();
    let (lines, tallies) = scan_files(&files);
    if let Ok(out) = std::env::var("SPEEDUP_SCAN_OUT") {
        std::fs::write(out, lines.into_iter().collect::<Vec<_>>().join("\n") + "\n").unwrap();
    }
    println!("{} files", files.len());
    for (name, t) in &tallies {
        println!("{name}: {} translated, {} refused, {} changed", t.translated, t.refused, t.changed);
        println!("  refused with only one of the two: {}", t.refused_otherwise);
        println!("  thread groups run: {} the same, {} differ, {} not run", t.ran, t.differ.len(), t.not_run);
        let [[b0, b1], [i0, i1], [w0, w1]] = [t.bytes, t.instructions, t.barriers];
        println!("  of the changed: bytes {b0} -> {b1}, instructions {i0} -> {i1}, group barriers {w0} -> {w1}");
        for d in t.differ.iter().take(20) {
            println!("  DIFFERS {d}");
        }
    }
    assert!(tallies.iter().all(|(_, t)| t.differ.is_empty() && t.refused_otherwise == 0));
}

fn scan_files(files: &[PathBuf]) -> (BTreeSet<String>, Vec<(&'static str, Tally)>) {
    let mut runs: Vec<(&'static str, Options)> = SWITCHES.iter().map(|s| (s.0, s.1(launcher()))).collect();
    runs.push(("all", all_on(launcher())));
    let next = AtomicUsize::new(0);
    let lines = Mutex::new(BTreeSet::new());
    let tallies = Mutex::new(vec![Tally::default(); runs.len()]);
    let one = |path: &Path| {
        let Ok(bytes) = std::fs::read(path) else { return };
        if Container::parse(&bytes).is_err() {
            return;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let base = made(&bytes, launcher());
        let line = match &base {
            Ok((Ok(h), _)) => format!("{:016x}", fnv(&h.dxil)),
            Ok((Err(e), _)) => format!("refused: {e}"),
            Err(why) => why.clone(),
        };
        lines.lock().unwrap().insert(format!("{name}\tbase\t{}", line.replace(['\t', '\n'], " ")));
        for (k, (switch, options)) in runs.iter().enumerate() {
            let with = made(&bytes, *options);
            let mut t = Tally::default();
            match (&base, &with) {
                (Ok((Ok(a), want)), Ok((Ok(b), got))) => {
                    t.translated = 1;
                    if a.dxil != b.dxil {
                        t.changed = 1;
                        t.bytes = [a.dxil.len(), b.dxil.len()];
                        let mut what = "not run: no module".to_string();
                        if let (Some(want), Some(got)) = (want, got) {
                            t.instructions = [want.shape().1, got.shape().1];
                            t.barriers = [want.calls("dx.op.barrier"), got.calls("dx.op.barrier")];
                            let ran = catch_unwind(AssertUnwindSafe(|| same(want, got)));
                            what = match ran {
                                Ok(Compared::Same(n)) => {
                                    t.ran = 1;
                                    format!("same in {n} effects")
                                }
                                Ok(Compared::Differs(why)) => {
                                    t.differ.push(format!("{name}: {why}"));
                                    format!("DIFFERS: {why}")
                                }
                                Ok(Compared::NotRun(why)) => format!("not run: {why}"),
                                Err(_) => "not run: the interpreter panicked".to_string(),
                            };
                        }
                        t.not_run = usize::from(what.starts_with("not run"));
                        let line = format!(
                            "{name}\t{switch}\tbytes {:?}\tinstructions {:?}\tbarriers {:?}\t{what}",
                            t.bytes, t.instructions, t.barriers
                        );
                        lines.lock().unwrap().insert(line);
                    }
                }
                (Ok((Err(_), _)) | Err(_), Ok((Err(_), _)) | Err(_)) => t.refused = 1,
                _ => {
                    t.refused_otherwise = 1;
                    lines.lock().unwrap().insert(format!("{name}\t{switch}\tREFUSED OTHERWISE"));
                }
            }
            let sum = &mut tallies.lock().unwrap()[k];
            let add = |a: &mut [usize; 2], b: [usize; 2]| *a = [a[0] + b[0], a[1] + b[1]];
            sum.translated += t.translated;
            sum.refused += t.refused;
            sum.changed += t.changed;
            sum.refused_otherwise += t.refused_otherwise;
            sum.ran += t.ran;
            sum.not_run += t.not_run;
            sum.differ.extend(t.differ);
            add(&mut sum.bytes, t.bytes);
            add(&mut sum.instructions, t.instructions);
            add(&mut sum.barriers, t.barriers);
        }
    };
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(4, usize::from) {
            s.spawn(|| {
                while let Some(path) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                    one(path);
                }
            });
        }
    });
    let names = runs.iter().map(|r| r.0);
    (lines.into_inner().unwrap(), names.zip(tallies.into_inner().unwrap()).collect())
}

/// A wave32 program of one 32-thread wave without group-shared memory.
fn wave(words: &[u32]) -> Program {
    Program { words: words.to_vec(), wave64: false, threads: [32, 1, 1], lds: 0 }
}

/// Each lane samples the texture its own offset names.
fn sampling() -> Program {
    wave(crate::resource::tests::WATERFALL_INDEXED_WAVE32)
}

#[test]
fn the_comparison_sees_another_texture_and_another_place_stored_to() {
    let program = sampling();
    let (_, want) = program.translated(launcher());
    let (_, again) = program.translated(Options { shader_clean: 0, ..launcher() });
    assert!(matches!(same(&want, &again), Compared::Same(n) if n >= 4 * 64), "{:?}", same(&want, &again));
    for (from, to) in [
        (0x360E_0081, 0x360E_0080), // v_and_b32 v7, 1, v0: every lane the first texture
        (0x3420_0082, 0x3420_0083), // v_lshlrev_b32 v16, 2, v0: stores 8 bytes apart
    ] {
        let mut other = program.clone();
        let at = other.words.iter().position(|w| *w == from).unwrap();
        other.words[at] = to;
        let (_, got) = other.translated(launcher());
        assert!(matches!(same(&want, &got), Compared::Differs(_)), "{to:#x}");
    }
}

#[test]
fn the_scan_translates_every_container_of_a_folder() {
    let dir = std::env::temp_dir().join(format!("winmac-speedup-scan-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("ab")).unwrap();
    std::fs::write(dir.join("ab/one"), sampling().container()).unwrap();
    std::fs::write(dir.join("not-a-container"), b"text").unwrap();
    let (lines, tallies) = scan_files(&files(&dir));
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(lines.iter().any(|l| l.starts_with("one\tbase\t")), "{lines:?}");
    for (name, t) in tallies {
        assert_eq!((t.translated, t.refused, t.refused_otherwise), (1, 0, 0), "{name}");
        assert!(t.differ.is_empty(), "{name}: {t:?}");
    }
}

#[test]
fn a_width_asked_for_by_each_lane_is_the_loops() {
    let program = wave(crate::resource::width_tests::SIZED_AND_LOADED);
    let both = exact(&program, |o| Options { texture_width_waterfall: true, ..o });
    for (off, on) in &both {
        // The loop's wave operation goes, not the size query.
        assert_eq!([off, on].map(|m| m.calls("dx.op.waveReadLaneFirst.i32")), [1, 0]);
        assert_eq!([off, on].map(|m| m.calls("dx.op.getDimensions")), [1, 1]);
    }
    // With the clean-up passes the loop itself does.
    let [_, (off, on)] = &both;
    assert_eq!([off, on].map(|m| m.shape().2), [1, 0]);
}

#[test]
fn a_texture_sampled_by_each_lane_under_its_guard_is_the_loops() {
    use crate::resource::nested_tests::{NESTED, sampler_outside};
    for words in [NESTED.to_vec(), sampler_outside()] {
        let both = exact(&wave(&words), |o| Options { guarded_texture_waterfall: true, ..o });
        for (off, on) in &both {
            // The outer loop's first lane stays.
            assert_eq!([off, on].map(|m| m.calls("dx.op.waveReadLaneFirst.i32")), [2, 1]);
            assert_eq!([off, on].map(|m| m.calls("dx.op.sampleLevel.f32")), [1, 1]);
        }
        // Behind the clean-up passes a branch over the sample is left of the inner loop.
        let [_, (off, on)] = &both;
        assert_eq!([off, on].map(|m| m.shape().2), [2, 2]);
    }
}

/// An 8 by 8 group: each thread writes its place to group-shared memory, and after a barrier adds up its column of the
/// tile. The sum goes to the raw buffer. Synthetic.
const TILE: &[u32] = &[
    0xBE84_0300, // s_mov_b32 s4, s0
    0xBE85_0380, // s_mov_b32 s5, 0
    0xF408_0A02,
    0xFA00_0040, // s_load_dwordx4 s[40:43], s[4:5], 0x40
    0x3404_0283, // v_lshlrev_b32 v2, 3, v1
    0x4A04_0102, // v_add_nc_u32 v2, v2, v0
    0x3406_0482, // v_lshlrev_b32 v3, 2, v2
    0xD834_0000,
    0x0000_0203, // ds_write_b32 v3, v2
    0xBF8A_0000, // s_barrier
    0xBE86_0380, // s_mov_b32 s6, 0
    0x7E0A_0280, // v_mov_b32 v5, 0
    0x340C_0082, // v_lshlrev_b32 v6, 2, v0
    0x8F07_8506, // [ROW] s_lshl_b32 s7, s6, 5
    0x4A0E_0C07, // v_add_nc_u32 v7, s7, v6
    0xD8D8_0000,
    0x0800_0007, // ds_read_b32 v8, v7
    0x4A0A_1105, // v_add_nc_u32 v5, v5, v8
    0x8106_8106, // s_add_i32 s6, s6, 1
    0xBF04_8806, // s_cmp_lt_i32 s6, 8
    0xBF85_FFF8, // s_cbranch_scc1 ROW
    0xE070_1000,
    0x800A_0503, // buffer_store_dword v5, v3, s[40:43], 0 offen
    0xBF81_0000, // s_endpgm
];

#[test]
fn a_tile_that_stays_inside_goes_without_its_bounds_checks() {
    let elide = |o| Options { lds_bounds_elision: true, ..o };
    let tile = Program { words: TILE.to_vec(), wave64: false, threads: [8, 8, 1], lds: 1 };
    let both = exact(&tile, elide);
    for (off, on) in &both {
        assert!(on.shape().1 < off.shape().1);
        assert_eq!([off, on].map(|m| m.shape().2), [2, 1], "the store's own branch");
    }
    // Reads 1 KiB further on, past the end: 0, as before.
    let mut past = tile.clone();
    past.words[15] = 0xD8D8_0400;
    let [_, (_, on)] = exact(&past, elide);
    assert!(on.shape().1 > both[1].1.shape().1, "the reads' checks stay");
}

/// A 64-thread wave64 group: the lanes below 40, as the comparison's mask and as that and EXEC, counted from each.
const COUNTED_TWICE: &[u32] = &[
    0xBE84_0300, // s_mov_b32 s4, s0
    0xBE85_0380, // s_mov_b32 s5, 0
    0xF408_0A02,
    0xFA00_0040, // s_load_dwordx4 s[40:43], s[4:5], 0x40
    0x3406_0082, // v_lshlrev_b32 v3, 2, v0
    0x7D88_00A8, // v_cmp_gt_u32 vcc, 40, v0
    0x878A_7E6A, // s_and_b64 s[10:11], vcc, exec
    0xBE8C_106A, // s_bcnt1_i32_b64 s12, vcc
    0xBE8D_100A, // s_bcnt1_i32_b64 s13, s[10:11]
    0x8F0D_880D, // s_lshl_b32 s13, s13, 8
    0x810C_0D0C, // s_add_i32 s12, s12, s13
    0x4A0A_000C, // v_add_nc_u32 v5, s12, v0
    0xE070_1000,
    0x800A_0503, // buffer_store_dword v5, v3, s[40:43], 0 offen
    0xBF81_0000, // s_endpgm
];

#[test]
fn a_condition_counted_twice_is_handed_over_once() {
    let program = Program { words: COUNTED_TWICE.to_vec(), wave64: true, threads: [64, 1, 1], lds: 0 };
    // And so three times in a loop, of the lanes below 40, 41 and 42.
    let mut again = program.clone();
    again.words.splice(5..12, [
        0xBE86_0380, // s_mov_b32 s6, 0
        0x7E0A_0280, // v_mov_b32 v5, 0
        0x810E_A806, // [AGAIN] s_add_i32 s14, s6, 40
        0x7D88_000E, // v_cmp_gt_u32 vcc, s14, v0
        0x878A_7E6A, // s_and_b64 s[10:11], vcc, exec
        0xBE8C_106A, // s_bcnt1_i32_b64 s12, vcc
        0xBE8D_100A, // s_bcnt1_i32_b64 s13, s[10:11]
        0x8F0D_880D, // s_lshl_b32 s13, s13, 8
        0x810C_0D0C, // s_add_i32 s12, s12, s13
        0x4A0A_0A0C, // v_add_nc_u32 v5, s12, v5
        0x8106_8106, // s_add_i32 s6, s6, 1
        0xBF04_8306, // s_cmp_lt_i32 s6, 3
        0xBF85_FFF5, // s_cbranch_scc1 AGAIN
    ]);
    let calls = |m: &Kept| ["dx.op.waveActiveBallot", "dx.op.barrier"].map(|name| m.calls(name));
    for (program, least) in [(program, 1), (again, 2)] {
        for (off, on) in exact(&program, |o| Options { wave64_ballot_reuse: true, ..o }) {
            assert_eq!([calls(&off)[0], calls(&on)[0]], [2, 1]);
            // (In the loop the clean-up passes leave the second barrier of each hand-over out by themselves.)
            assert_eq!(calls(&on)[1], least);
            assert!(calls(&off)[1] >= 2);
        }
    }
}
