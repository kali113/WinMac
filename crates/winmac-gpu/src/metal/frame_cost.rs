//! A stand-in for a busy frame of the title, to time what its threads' priorities do to it without the title
//! (`WINMAC_THREAD_ORDER`): as many threads as the title and WinMac have at work, waiting on each other as theirs do,
//! and about the encoding measured on a busy street: 8 submissions a frame, 184 render passes with 1,700 draws (most
//! of them indirect mesh draws), 92 runs of compute with 1,170 dispatches, 1,110 indirect ones and 540 barriers, and
//! 46 runs of copies. The GPU's part is as small as it gets, so what is measured is the CPU's.
//!
//! `tools/macos/test-wine.sh --release -p winmac-gpu --lib -- a_busy_frame_takes --ignored --nocapture`, with the bridge
//! on the paths as for its other tests (`super::tests`), and from a terminal: a shell that is niced gives the threads
//! other ranks than the launcher does.
//!
//! `BUSY_FRAME_ASKS`: the layouts to compare, by default what the title asks for and what the switch gives;
//! `BUSY_FRAME_ROUNDS` and `FRAME_COST_FRAMES`: rounds of each, frames a round. What each part does, in 0.01 ms of a
//! fast core: `BUSY_FRAME_GAME` (the main thread), `BUSY_FRAME_JOBS` (one of 208 jobs), `BUSY_FRAME_RECORD` (one of 32
//! pieces of recording), `BUSY_FRAME_SUBMIT` (the submit thread beside its encoding). `BUSY_FRAME_SCENES`: how often a
//! frame is encoded; `BUSY_FRAME_SEARCHES`: path search threads; `BUSY_FRAME_POLLS=1`: the render thread waits for the
//! GPU with `Sleep(0)`. `FRAME_COST_PIPELINES`: pipelines of each kind; `FRAME_COST_TARGETS`: sets of four targets.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
use windows_sys::Win32::System::Threading::{CreateEventW, Sleep};
use winmac_shader::emit::root::{Param, ParamKind, RootLayout, Visibility, with_root_signature};

use super::*;

const DRAW_VS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/metal-draw-vs.dxil"));
const DRAW_PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/metal-draw-ps.dxil"));
const DRAW_MS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/metal-draw-ms.dxil"));
const COUNT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/metal-count.dxil"));

const RGBA8_UNORM: u64 = 70;
const DEPTH32_FLOAT: u64 = 252;
const WIDTH: u32 = 640;
const HEIGHT: u32 = 368;
const SUBMITS: usize = 8;
const TRIANGLE: u64 = 3;

fn env(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// The numbers a frame's commands take their variety from (xorshift).
struct Dice(u64);
impl Dice {
    fn roll(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }
}

struct Scene {
    meshes: Vec<RenderPipeline>,
    vertices: Vec<RenderPipeline>,
    computes: Vec<ComputePipeline>,
    depths: Vec<Handle>,
    colors: Vec<Handle>,
    depth: Handle,
    heaps: (Handle, Handle),
    memory: Wrapped,
    /// Offsets in `memory`: records of (1, 1, 1), indexed draws' records, the count (1), the indices, the
    /// counters and the copies' room.
    records: u64,
    indexed: u64,
    count: u64,
    indices: u64,
    counters: u64,
    copies: u64,
}

fn scene(m: &Metal) -> Option<Scene> {
    let pixel_layout = RootLayout {
        params: vec![Param { kind: ParamKind::Constants { dwords: 24 }, register: 0, space: 0, visibility: Visibility::Pixel }],
        samplers: Vec::new(),
        flags: RootLayout::flags_for(false),
    };
    let sign = |code: &[u8], stage| with_root_signature(code, &pixel_layout.for_stage(stage).serialize()).unwrap();
    let (vs, ms, ps) = (sign(DRAW_VS, Visibility::Vertex), sign(DRAW_MS, Visibility::Mesh), sign(DRAW_PS, Visibility::Pixel));
    let mut targets = RenderTargets { samples: 1, topology: 3, depth: DEPTH32_FLOAT, ..Default::default() };
    targets.colors[..4].fill(RGBA8_UNORM);
    let (mut meshes, mut vertices) = (Vec::new(), Vec::new());
    let pipelines = env("FRAME_COST_PIPELINES", 12);
    for n in 0..pipelines as u64 {
        // Every one its own object: a write mask for each target.
        for t in 0..4 {
            targets.blend[t] = blend_word(false, [1, 0, 0], [1, 0, 0], (n >> (3 * t)) & 7 | 8);
        }
        meshes.push(m.render_pipeline(Program::Mesh(&ms), Some(&ps), &targets, &[]).ok()?);
        vertices.push(m.render_pipeline(Program::Vertex(&vs), Some(&ps), &targets, &[]).ok()?);
    }
    let compute_layout = RootLayout {
        params: vec![Param { kind: ParamKind::Uav, register: 0, space: 0, visibility: Visibility::All }],
        samplers: Vec::new(),
        flags: RootLayout::flags_for(false),
    };
    let count = with_root_signature(COUNT, &compute_layout.serialize()).unwrap();
    let computes = (0..pipelines * 2).map(|_| m.compute_pipeline(&count).ok()).collect::<Option<Vec<_>>>()?;
    let depths = [1u64, 3, 4, 6]
        .iter()
        .map(|&compare| m.depth_state(DepthArgs { compare, write: 1, ..Default::default() }))
        .collect::<Option<Vec<_>>>()?;
    let texture = |format, storage| {
        m.texture(TextureArgs { kind: 2, format, width: WIDTH.into(), height: HEIGHT.into(), usage: 1 | 4, storage, ..Default::default() })
    };
    let colors = (0..env("FRAME_COST_TARGETS", 3) * 4).map(|_| Some(texture(RGBA8_UNORM, 2)?.handle)).collect::<Option<Vec<_>>>()?;
    let depth = texture(DEPTH32_FLOAT, 2)?.handle;
    const LEN: usize = 4 << 20;
    // SAFETY: fresh pages of our own, kept for the run.
    let at = unsafe { VirtualAlloc(std::ptr::null(), LEN, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }.cast::<u32>();
    assert!(!at.is_null());
    // SAFETY: as above.
    let words = unsafe { std::slice::from_raw_parts_mut(at, LEN / 4) };
    let s = Scene {
        meshes,
        vertices,
        computes,
        depths,
        colors,
        depth,
        heaps: (m.new_buffer(1 << 20)?.handle, m.new_buffer(1 << 16)?.handle),
        memory: m.wrap(at.cast(), LEN)?,
        records: 0,
        indexed: 0x8000,
        count: 0xF000,
        indices: 0xF100,
        counters: 0x1_0000,
        copies: 0x10_0000,
    };
    words[..0x2000].fill(1);
    for r in 0..256 {
        words[s.indexed as usize / 4 + r * 5..][..5].copy_from_slice(&[3, 1, 0, 0, 0]);
    }
    words[s.count as usize / 4] = 1;
    words[s.indices as usize / 4..][..2].copy_from_slice(&[0x0001_0000, 0x0000_0002]);
    Some(s)
}

/// One render pass of `draws` draws.
fn pass(s: &Scene, list: &mut Stream, dice: &mut Dice, draws: usize, clear: bool) {
    let load = u8::from(clear);
    let first = dice.roll(s.colors.len() / 4) * 4;
    let colors: Vec<_> = (0..4)
        .map(|i| (stream::Attachment { texture: s.colors[first + i], load, ..Default::default() }, [0.0; 4]))
        .collect();
    let depth = stream::Attachment { texture: s.depth, load, ..Default::default() };
    list.pass(&colors, Some((depth, 1.0)), None, (WIDTH, HEIGHT), 1, 1);
    list.viewports(&[[0.0, 0.0, WIDTH as f32, HEIGHT as f32, 0.0, 1.0]]);
    // The draws cover a few pixels only: their cost is the CPU's.
    list.scissors(&[[0, 0, 8, 8]]);
    let mut arguments = [0u32; 24];
    let m = s.memory.handle;
    for d in 0..draws {
        let kind = dice.roll(10);
        let mesh = kind < 7;
        let which = dice.roll(s.meshes.len());
        let p = if mesh { &s.meshes[which] } else { &s.vertices[which] };
        list.render_pipeline(p.handle, s.depths[which % 4]);
        list.raster(dice.roll(3) as u64, 0, 0, [0.0; 3], 0);
        for a in &mut arguments {
            *a = dice.roll(1 << 20) as u32;
        }
        // SAFETY: plain words.
        let bytes = unsafe { std::slice::from_raw_parts(arguments.as_ptr().cast::<u8>(), 96) };
        list.args(if mesh { stream::RenderStage::Mesh } else { stream::RenderStage::Vertex }, s.heaps, bytes);
        list.args(stream::RenderStage::Fragment, s.heaps, &bytes[..64]);
        let record = (d as u64 % 256) * 12;
        match kind {
            0..=3 => list.indirect(stream::Indirect::Mesh { threads: p.threads }, (m, s.records + record), 12, 1, None, 1 << 20),
            4..=5 => list.indirect(stream::Indirect::Mesh { threads: p.threads }, (m, s.records + record), 12, 4, Some((m, s.count)), 1 << 20),
            6 => list.draw_mesh([1, 1, 1], p.threads),
            7 => {
                let what = stream::Indirect::Indexed { primitive: TRIANGLE, wide: false, index: (m, s.indices) };
                list.indirect(what, (m, s.indexed + (d as u64 % 256) * 20), 20, 1, None, 1 << 20);
            }
            _ => list.draw(TRIANGLE, 0, 3, 1, 0),
        }
    }
    list.end_pass();
}

/// A run of compute: dispatches, indirect ones and barriers.
fn compute(s: &Scene, list: &mut Stream, dice: &mut Dice, runs: usize) {
    for r in 0..runs {
        let p = &s.computes[dice.roll(s.computes.len())];
        let output = (s.memory.gpu + s.counters + dice.roll(1 << 10) as u64 * 64).to_le_bytes();
        let mut arguments = [0u8; 96];
        arguments[..8].copy_from_slice(&output);
        arguments[8..16].copy_from_slice(&(dice.roll(1 << 20) as u64).to_le_bytes());
        if dice.roll(2) == 0 {
            list.dispatch(p.handle, p.threads, s.heaps, &arguments, [1, 1, 1]);
        } else {
            let what = stream::Indirect::Dispatch { pipeline: p.handle, threads: p.threads, heaps: s.heaps, arguments: &arguments };
            list.indirect(what, (s.memory.handle, s.records + dice.roll(256) as u64 * 12), 12, 1, None, 1 << 20);
        }
        if r % 4 == 3 {
            list.barrier();
        }
    }
}

/// A frame's submissions.
fn frame(s: &Scene, dice: &mut Dice) -> Vec<Stream> {
    let units = 46;
    let mut out: Vec<Stream> = (0..SUBMITS).map(|_| Stream::default()).collect();
    for u in 0..units {
        let list = &mut out[u * SUBMITS / units];
        for half in 0..2 {
            compute(s, list, dice, 25);
            list.barrier();
            for p in 0..2 {
                pass(s, list, dice, 9, u == 0 && half == 0 && p == 0);
            }
            if half == 0 {
                list.barrier();
                for c in 0..3u64 {
                    let from = s.copies + (u as u64 * 3 + c) * 4096;
                    list.copy((s.memory.handle, from), (s.memory.handle, from + (1 << 20)), 256);
                }
                list.barrier();
            }
        }
    }
    out
}

/// Work that takes about `hundredths` of 0.01 ms on a fast core.
fn work(hundredths: usize) {
    let mut x = 1u64;
    for _ in 0..hundredths * 8_500 {
        x = x.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(7);
    }
    std::hint::black_box(x);
}

/// Threads that share out pieces of work, all asleep between two calls of [`Crew::run`].
#[derive(Default)]
struct Crew {
    /// Pieces to take, pieces not done yet, what a piece costs, whether to end.
    state: Mutex<(usize, usize, usize, bool)>,
    more: Condvar,
    done: Condvar,
}

impl Crew {
    fn member(&self) {
        let mut s = self.state.lock().unwrap();
        loop {
            if s.3 {
                return;
            }
            if s.0 == 0 {
                s = self.more.wait(s).unwrap();
                continue;
            }
            s.0 -= 1;
            let cost = s.2;
            drop(s);
            work(cost);
            s = self.state.lock().unwrap();
            s.1 -= 1;
            if s.1 == 0 {
                self.done.notify_all();
            }
        }
    }

    fn run(&self, pieces: usize, cost: usize) {
        let mut s = self.state.lock().unwrap();
        (s.0, s.1, s.2) = (pieces, pieces, cost);
        self.more.notify_all();
        drop(self.done.wait_while(s, |s| s.1 > 0).unwrap());
    }

    fn end(&self) {
        self.state.lock().unwrap().3 = true;
        self.more.notify_all();
    }
}

/// A counter threads wait on.
#[derive(Default)]
struct Mark(Mutex<u64>, Condvar);
impl Mark {
    fn reach(&self, n: u64) {
        *self.0.lock().unwrap() = n;
        self.1.notify_all();
    }
    fn wait(&self, n: u64) {
        drop(self.1.wait_while(self.0.lock().unwrap(), |at| *at < n).unwrap());
    }
    /// As the title waits for the GPU: `Sleep(0)` until the value is there.
    fn poll(&self, n: u64) {
        while *self.0.lock().unwrap() < n {
            // SAFETY: a plain call.
            unsafe { Sleep(0) };
        }
    }
}

/// The Windows priorities the threads of a busy frame ask for, and whether the process is above normal.
#[derive(Clone, Copy)]
struct Asks {
    raised: bool,
    game: i32,
    jobs: i32,
    render: i32,
    record: i32,
    submit: i32,
    complete: i32,
    search: i32,
}

impl Asks {
    /// `1:15,2,15,0,0,0,-1`: above normal (0: not), then the roles in the order of the fields.
    fn parse(text: &str) -> Option<Asks> {
        let (raised, roles) = text.split_once(':')?;
        let roles: Vec<i32> = roles.split(',').map(|v| v.trim().parse().ok()).collect::<Option<_>>()?;
        let &[game, jobs, render, record, submit, complete, search] = &roles[..] else { return None };
        Some(Asks { raised: raised.trim() == "1", game, jobs, render, record, submit, complete, search })
    }
}

/// Gives the calling thread a Windows priority.
fn rank(priority: i32) {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority};
    // SAFETY: a plain call on our own thread.
    assert_ne!(unsafe { SetThreadPriority(GetCurrentThread(), priority) }, 0, "priority {priority}");
}

/// Puts the process above normal, or back.
fn raise(above: bool) {
    use windows_sys::Win32::System::Threading::{
        ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, NORMAL_PRIORITY_CLASS, SetPriorityClass,
    };
    let class = if above { ABOVE_NORMAL_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS };
    // SAFETY: a plain call on our own process.
    assert_ne!(unsafe { SetPriorityClass(GetCurrentProcess(), class) }, 0);
}

/// The median of `v` and what a tenth of it is over.
fn spread(mut v: Vec<f64>) -> (f64, f64) {
    v.sort_by(f64::total_cmp);
    (v[v.len() / 2], v[v.len() * 9 / 10])
}

/// `frames` frames with the threads at `asks`: the milliseconds between two finished frames, and from the game
/// thread's start on a frame to its end on the GPU.
///
/// Third: the milliseconds an event took to make and close meanwhile, two calls of Wine's server, whose thread has the
/// rank of Metal's own.
fn busy_frames(m: &Metal, sealed: &[Vec<&[u64]>], asks: Asks, frames: u64) -> [Vec<f64>; 4] {
    let (game, jobs, record) = (env("BUSY_FRAME_GAME", 400), env("BUSY_FRAME_JOBS", 34), env("BUSY_FRAME_RECORD", 470));
    let each = env("BUSY_FRAME_SCENES", 2);
    let searches = env("BUSY_FRAME_SEARCHES", 3);
    let polls = env("BUSY_FRAME_POLLS", 0) == 1;
    let more = env("BUSY_FRAME_SUBMIT", 1500);
    raise(asks.raised);
    let (job, recorder) = (Crew::default(), Crew::default());
    let (built, rendered, submitted, finished) = (Mark::default(), Mark::default(), Mark::default(), Mark::default());
    let handed = Mark::default();
    let (stop, serials) = (AtomicBool::new(false), Mutex::new(std::collections::VecDeque::new()));
    let (began, ended, calls) = (Mutex::new(Vec::new()), Mutex::new(Vec::new()), Mutex::new(Vec::new()));
    let submits = Mutex::new(Vec::new());
    let from = Instant::now();
    std::thread::scope(|scope| {
        macro_rules! named {
            ($name:expr, $body:expr) => {
                std::thread::Builder::new().name($name.into()).spawn_scoped(scope, $body).unwrap()
            };
        }
        for _ in 0..13 {
            named!("model job", || {
                rank(asks.jobs);
                job.member()
            });
        }
        for _ in 0..8 {
            named!("model record", || {
                rank(asks.record);
                recorder.member()
            });
        }
        for _ in 0..searches {
            named!("model search", || {
                rank(asks.search);
                while !stop.load(Ordering::Relaxed) {
                    work(200);
                    std::thread::sleep(Duration::from_millis(4));
                }
            });
        }
        for (name, asked, busy, rest) in [("model mixer", 2, 420, 1), ("model decoder", 0, 200, 3)] {
            let stop = &stop;
            named!(name, move || {
                rank(asked);
                while !stop.load(Ordering::Relaxed) {
                    work(busy);
                    std::thread::sleep(Duration::from_millis(rest));
                }
            });
        }
        named!("model probe", || {
            rank(asks.render);
            while !stop.load(Ordering::Relaxed) {
                let from = Instant::now();
                // SAFETY: an event of our own, made and closed.
                unsafe {
                    let event = CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
                    assert!(!event.is_null());
                    CloseHandle(event);
                }
                calls.lock().unwrap().push(from.elapsed().as_secs_f64() * 1e3);
                // SAFETY: a plain call.
                unsafe { Sleep(3) };
            }
        });
        named!("model render", || {
            rank(asks.render);
            for f in 1..=frames {
                built.wait(f);
                for part in 0..SUBMITS {
                    recorder.run(32 / SUBMITS, record);
                    handed.reach((f - 1) * SUBMITS as u64 + part as u64 + 1);
                }
                // The present: one on its way at most (`present_depth`). Then the title's wait for the frame before.
                submitted.wait(f - 1);
                rendered.reach(f);
                if polls { finished.poll(f - 1) } else { finished.wait(f - 1) }
            }
        });
        named!("model submit", || {
            rank(asks.submit);
            for f in 1..=frames {
                let (mut last, mut took) = (0, Duration::ZERO);
                let scenes: Vec<_> = (0..each).map(|n| &sealed[(f as usize + n) % 4]).collect();
                for part in 0..SUBMITS {
                    handed.wait((f - 1) * SUBMITS as u64 + part as u64 + 1);
                    let from = Instant::now();
                    work(more / SUBMITS);
                    for scene in &scenes {
                        last = m.submit_words(scene[part]).unwrap_or_else(|bad| panic!("the stream stopped at word {bad}"));
                    }
                    took += from.elapsed();
                }
                rendered.wait(f);
                submits.lock().unwrap().push(took.as_secs_f64() * 1e3);
                serials.lock().unwrap().push_back(last);
                submitted.reach(f);
            }
        });
        named!("model complete", || {
            rank(asks.complete);
            for f in 1..=frames {
                submitted.wait(f);
                let serial = serials.lock().unwrap().pop_front().unwrap();
                assert!(m.wait(serial, Duration::from_secs(10)) >= serial, "the GPU did not finish");
                ended.lock().unwrap().push(from.elapsed());
                finished.reach(f);
            }
            stop.store(true, Ordering::Relaxed);
            job.end();
            recorder.end();
        });
        named!("model game", || {
            rank(asks.game);
            for f in 1..=frames {
                began.lock().unwrap().push(from.elapsed());
                for _ in 0..8 {
                    work(game / 8);
                    job.run(26, jobs);
                }
                rendered.wait(f - 1);
                built.reach(f);
            }
        });
    });
    let (began, ended) = (began.into_inner().unwrap(), ended.into_inner().unwrap());
    let skip = frames as usize / 6;
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    [
        ended[skip..].windows(2).map(|w| ms(w[1] - w[0])).collect(),
        began.iter().zip(&ended).skip(skip).map(|(b, e)| ms(*e - *b)).collect(),
        calls.into_inner().unwrap(),
        submits.into_inner().unwrap(),
    ]
}

/// What a whole busy frame takes, with threads laid out as the title's and WinMac's are in a recording of a slow
/// stretch on a MacBook Air M5: the game thread and 13 job threads, a render thread and 8 that record, the submit
/// and the completion thread, and beside them a mixer, a decoder and 3 path searches. About as many threads want a
/// core as there are cores. `BUSY_FRAME_ASKS` holds the layouts to compare ([`Asks::parse`]), one after a space; they
/// take turns for `BUSY_FRAME_ROUNDS` rounds of `FRAME_COST_FRAMES` frames.
#[test]
#[ignore = "a timing"]
fn a_busy_frame_takes() {
    let Some(m) = metal() else {
        println!("SKIPPED a_busy_frame_takes: no Metal bridge (WINMAC_METAL_DLL, WINEDLLPATH)");
        return;
    };
    let Some(s) = scene(m) else {
        println!("SKIPPED a_busy_frame_takes: no shader converter (WINMAC_MSC_LIB)");
        return;
    };
    let layouts = std::env::var("BUSY_FRAME_ASKS").unwrap_or_else(|_| "1:15,2,15,0,0,0,-1 1:2,-2,2,-1,0,0,-2".into());
    let layouts: Vec<(&str, Asks)> =
        layouts.split_whitespace().map(|text| (text, Asks::parse(text).unwrap_or_else(|| panic!("{text}")))).collect();
    let errors = m.errors();
    let mut dice = Dice(0x2545_f491_4f6c_dd1d);
    let mut scenes: Vec<Vec<Stream>> = (0..4).map(|_| frame(&s, &mut dice)).collect();
    let sealed: Vec<Vec<&[u64]>> = scenes.iter_mut().map(|f| f.iter_mut().map(Stream::sealed).collect()).collect();
    let (frames, rounds) = (env("FRAME_COST_FRAMES", 45) as u64, env("BUSY_FRAME_ROUNDS", 3));
    let mut seen = vec![<[Vec<f64>; 5]>::default(); layouts.len()];
    for round in 0..rounds {
        for n in 0..layouts.len() {
            let n = (n + round) % layouts.len();
            let took = busy_frames(m, &sealed, layouts[n].1, frames);
            seen[n][4].push(took[0].iter().sum::<f64>() / took[0].len() as f64);
            for (all, one) in seen[n].iter_mut().zip(took) {
                all.extend(one);
            }
        }
    }
    assert_eq!(m.errors(), errors, "a command buffer ended in an error");
    for ((text, _), [frame, lag, calls, submits, means]) in layouts.iter().zip(seen) {
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
        let rounds: Vec<String> = means.iter().map(|m| format!("{m:.0}")).collect();
        let (all, call, submit) = (mean(&frame), mean(&calls), mean(&submits));
        let ((middle, slow), (lag, late), (_, long), (_, tenth)) = (spread(frame), spread(lag), spread(submits), spread(calls));
        println!(
            "{text:<22} {all:5.1} ms a frame ({}), {:.1} fps, median {middle:.1}, a tenth over {slow:.1}; {submit:.1} of it in submit, a tenth over {long:.1}; {lag:.0} ms from the game thread's start to the picture, a tenth over {late:.0}; two calls of Wine's server {call:.2} ms, a tenth over {tenth:.2}",
            rounds.join(" "),
            1e3 / all,
        );
    }
}
