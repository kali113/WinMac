//! mac: what recording a draw costs, alone (`title_draws`): `cargo test --release -p winmac-gpu --lib title_draws -- --ignored --nocapture`.

use super::*;

/// mac: what recording a draw costs with tables as the title makes them, on the Metal path: every draw has a table of its
/// own in the shader visible heap, `UNIQUE` constant buffer views at addresses of its own, then views from a pool every
/// thread draws from (buffers the title placed, then textures), written as the title's own code writes them (32 bytes
/// a record, no call); it sets the table, root constants, a root view, its vertex and index buffers, and draws. Eight
/// threads record at once.
///
/// `LIST_BENCH_THREADS` (8), `LIST_BENCH_DRAWS` a thread and frame (600), `LIST_BENCH_FRAMES` (40), `LIST_BENCH_POOL`
/// buffer views in the pool (1500), `LIST_BENCH_FRESH=0`: the same constants every frame, `LIST_BENCH_SAME=1`: every
/// frame's draws name tables of an earlier one, unchanged (what a draw costs beside its table's slots),
/// `LIST_BENCH_OWN=1`: each thread's textures are its own (else all name the same 64).
/// As a title's frame has it, where next to nothing a draw needs is in the processor's caches: `LIST_BENCH_PIPELINES`
/// (1), `LIST_BENCH_PICTURES` (64) and `LIST_BENCH_BUFFERS` (64) there are, `LIST_BENCH_MOVES` (0) times a frame that a
/// wrap comes and goes, and `LIST_BENCH_COLD` (0) KiB of other memory each thread reads before each draw, which is
/// then left out of what a draw takes, as is the writing of its table.
/// `WINMAC_PROFILE=<file>`: where the threads spend it (`crate::profile`).
#[test]
#[ignore = "a benchmark: run alone, in release"]
fn title_draws() {
    if !crate::metal::on() || crate::metal::metal().is_none() {
        println!("SKIPPED title_draws: no Metal bridge");
        return;
    }
    const TABLE: u32 = 16;
    const UNIQUE: u32 = 2;
    const VERTEX_VIEWS: u32 = 4;
    const PIXEL_VIEWS: u32 = 5;
    const TEXTURES: u32 = 2;
    const RING: u32 = 65536;
    const CONSTANTS_RING: u32 = 4096;
    type Record = [u32; 8];
    let threads = env("LIST_BENCH_THREADS", 8);
    let draws = env("LIST_BENCH_DRAWS", 600);
    let frames = env("LIST_BENCH_FRAMES", 40);
    let pool = env("LIST_BENCH_POOL", 1500);
    let fresh = env("LIST_BENCH_FRESH", 1) != 0;
    let same = env("LIST_BENCH_SAME", 0) != 0;
    let own_pictures = env("LIST_BENCH_OWN", 0) != 0;
    let (pipelines, picture_count, buffers) = (env("LIST_BENCH_PIPELINES", 1), env("LIST_BENCH_PICTURES", 64), env("LIST_BENCH_BUFFERS", 64));
    let (cold, moves) = (env("LIST_BENCH_COLD", 0) as usize * 1024 / 8, env("LIST_BENCH_MOVES", 0));
    // Room for the views of the pool in each.
    let buffer_bytes = (u64::from(pool.div_ceil(buffers)) * 0x4000).next_multiple_of(1 << 16);
    let device = crate::device::device();
    let (views_heap, view_cpu, view_gpu) = heap(0, RING * threads + 16, true);
    let (samplers_heap, sampler_cpu, sampler_gpu) = heap(1, 16, true);
    let (_staging, staging_cpu, _) = heap(0, pool + picture_count + CONSTANTS_RING * threads, false);
    let (_targets, rtv_cpu, _) = heap(2, threads, false);
    let (_depths, dsv_cpu, _) = heap(3, threads, false);
    let shared_at = UNIQUE..UNIQUE + VERTEX_VIEWS;
    let pixel_at = shared_at.end..shared_at.end + PIXEL_VIEWS;
    let textures_at = pixel_at.end..pixel_at.end + TEXTURES;
    // The vertex shader reads slots 0 to 5, the pixel shader slot 0, then 6 to 12.
    let (vertex, pixel) = (gfx10::vertex_container(shared_at.end - 1), gfx10::pixel_container(pixel_at.clone(), textures_at.clone()));
    let graphics: Vec<This> = (0..pipelines).map(|_| graphics_pipeline(&vertex, &pixel)).collect();

    let sampler = [0x15u32, 1, 1, 1, 0, 1, 1, 0, 0, 0, 0, 0, f32::MAX.to_bits()];
    call!(device, 0xb0, fn(*const [u32; 13], u64), &sampler, sampler_cpu);
    // A buffer's address, its memory named to Metal as the title's allocations are.
    let wrapped = |bytes: u64| {
        let at = address(resource(2, buffer(bytes, 0), GENERIC_READ, None));
        crate::metal::memory::wrap(at as usize, bytes as usize);
        assert!(crate::metal::memory::translate(at, bytes).is_some(), "the buffer at {at:#x} is wrapped");
        at
    };
    let (vertices, indices, scene) = (wrapped(1 << 20), wrapped(1 << 20), wrapped(1 << 16));
    call!(device, 0x88, fn(*const [u64; 2], u64), &[scene, CONSTANTS], view_cpu);
    let read = |at: u64| {
        // SAFETY: a descriptor slot of our own heap.
        unsafe { (at as *const Record).read_unaligned() }
    };
    let step = VIEW;
    // The pool: placed structured and raw buffer views of the buffers, then the textures' views.
    let backing: Vec<u64> = (0..buffers).map(|_| wrapped(buffer_bytes)).collect();
    let records: Vec<Record> = (0..pool)
        .map(|k| {
            let at = staging_cpu + u64::from(k) * step;
            let place = backing[(k % buffers) as usize] + u64::from(k / buffers) * 0x4000;
            let stride = [16u32, 32, 64, 0][(k % 4) as usize];
            let bytes = 0x1000u32 << (k % 3);
            let mut words = [0u32; 14];
            (words[0], words[4]) = (1, bytes);
            let mut desc = [0u32; 16];
            let raw = u32::from(stride == 0);
            desc[..10].copy_from_slice(&[raw * R32_TYPELESS, 1, 0x1688, 0, 0, 0, bytes / stride.max(4), stride, raw, 0]);
            (desc[10], desc[11]) = (place as u32, (place >> 32) as u32);
            crate::descriptor::create_placed_srv(device, &words, &desc, at);
            read(at)
        })
        .collect();
    let srv = [RGBA8, 4, 0x1688, 0, 0, 1, 0, 0, 0, 0];
    let pictures: Vec<Record> = (0..picture_count)
        .map(|k| {
            let at = staging_cpu + u64::from(pool + k) * step;
            let t = resource(1, texture(RGBA8, 0), PIXEL, None);
            call!(device, 0x90, fn(This, *const [u32; 10], u64), t, &srv, at);
            read(at)
        })
        .collect();
    let constants: Vec<(u64, Vec<Record>)> = (0..threads)
        .map(|n| {
            let base = wrapped(u64::from(CONSTANTS_RING) * CONSTANTS);
            let made = (0..CONSTANTS_RING)
                .map(|k| {
                    let at = staging_cpu + u64::from(pool + picture_count + n * CONSTANTS_RING + k) * step;
                    call!(device, 0x88, fn(*const [u64; 2], u64), &[base + u64::from(k) * CONSTANTS, CONSTANTS], at);
                    read(at)
                })
                .collect();
            (base, made)
        })
        .collect();

    struct Recorder {
        n: u32,
        allocator: This,
        list: This,
        rtv: u64,
        dsv: u64,
    }
    // SAFETY: addresses of objects that live for the whole run; each thread records its own list.
    unsafe impl Sync for Recorder {}
    struct Heaps([This; 2], Vec<This>);
    // SAFETY: as above, only read.
    unsafe impl Sync for Heaps {}
    let recorders: Vec<Recorder> = (0..threads)
        .map(|n| {
            let (mut allocator, mut list) = (std::ptr::null(), std::ptr::null());
            assert_eq!(call!(device, 0x48, fn(u32, *const Iid, *mut This) -> i32, 0, &ALLOCATOR, &mut allocator), S_OK);
            let hr = call!(device, 0x60, fn(u32, u32, This, This, *const Iid, *mut This) -> i32, 0, 0, allocator, std::ptr::null(), &LIST, &mut list);
            assert_eq!(hr, S_OK);
            assert_eq!(call!(list, 0x48, fn() -> i32,), S_OK);
            let clear = |format, value| Some(ClearValue { format, value });
            let target = resource(1, texture(RGBA8, 1), RENDER_TARGET, clear(RGBA8, [0.0; 4]));
            let depth = resource(1, texture(D32, 2), DEPTH_WRITE, clear(D32, [1.0, 0.0, 0.0, 0.0]));
            let (rtv, dsv) = (rtv_cpu + u64::from(n) * 128, dsv_cpu + u64::from(n) * 128);
            call!(device, 0xa0, fn(This, *const u8, u64), target, std::ptr::null(), rtv);
            call!(device, 0xa8, fn(This, *const u8, u64), depth, std::ptr::null(), dsv);
            Recorder { n, allocator, list, rtv, dsv }
        })
        .collect();
    let heaps = Heaps([views_heap, samplers_heap], graphics.clone());
    let others: Vec<Vec<u64>> = (0..threads).map(|n| vec![u64::from(n); if cold == 0 { 0 } else { (32 << 20) / 8 }]).collect();
    // A wrap of a page nothing views.
    let spare = address(resource(2, buffer(1 << 16, 0), GENERIC_READ, None)) as usize;
    let timed = cold != 0;

    // What the draws took, without the memory read and the tables written before each.
    let record = |w: &Recorder, frame: u32| {
        let mut spent = Duration::ZERO;
        let others = &others[w.n as usize];
        let list = w.list;
        let heaps = &heaps;
        call!(w.allocator, 0x40, fn() -> i32,);
        assert_eq!(call!(list, 0x50, fn(This, This) -> i32, w.allocator, std::ptr::null()), S_OK);
        call!(list, 0x100, fn(u32, *const This), 2, heaps.0.as_ptr());
        call!(list, 0x110, fn(This), std::ptr::null());
        call!(list, 0x190, fn(u32, *const u64, i32, *const u64), 1, &w.rtv, 0, &w.dsv);
        call!(list, 0xa8, fn(u32, *const [f32; 6]), 1, &[0.0, 0.0, SIZE as f32, SIZE as f32, 0.0, 1.0f32]);
        call!(list, 0xb0, fn(u32, *const [i32; 4]), 1, &[0, 0, SIZE as i32, SIZE as i32]);
        call!(list, 0xa0, fn(u32), 4);
        call!(list, 0x120, fn(u32, u64), 0, view_gpu);
        call!(list, 0x120, fn(u32, u64), 3, sampler_gpu);
        let (base, made) = &constants[w.n as usize];
        let mut seed = (w.n * 977 + if fresh { frame * 31 } else { 0 } + 1).wrapping_mul(0x9e37_79b9);
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        for d in 0..draws {
            if cold != 0 {
                let from = (frame * draws + d) as usize * cold % (others.len() - cold);
                std::hint::black_box(others[from..from + cold].iter().step_by(8).fold(0, |all, n| all ^ n));
            }
            if w.n == 0 && moves != 0 && d % (draws / moves).max(1) == 0 {
                crate::metal::memory::wrap(spare, 1 << 16);
                crate::metal::memory::unwrap(spare, 1 << 16);
            }
            // Each thread is at another place of its part of the heap, as the title's are (the slots' locks go by place).
            let turn = if same { 0 } else { frame };
            let first = w.n * RING + 16 + ((turn * draws + d) * TABLE + w.n * RING / 8) % (RING - TABLE);
            let table = (view_cpu + u64::from(first) * VIEW) as *mut Record;
            let own = ((if fresh { frame } else { 0 } * draws + d) * UNIQUE) % (CONSTANTS_RING - UNIQUE);
            for k in 0..if same && frame > 0 { 0 } else { textures_at.end } {
                let r = if k < UNIQUE {
                    made[(own + k) as usize]
                } else if k < textures_at.start {
                    // Most draws name few of the pool's views.
                    let u = random();
                    records[((u * u * u) * pool as f32) as usize % records.len()]
                } else {
                    let any = (random() * picture_count as f32) as usize % pictures.len();
                    pictures[if own_pictures { (w.n as usize * 8 + any % 8) % pictures.len() } else { any }]
                };
                // SAFETY: a slot of this thread's part of our heap.
                unsafe { table.add(k as usize).write_unaligned(r) };
            }
            let graphics = heaps.1[(random() * pipelines as f32) as usize % heaps.1.len()];
            let began = timed.then(Instant::now);
            if d % 4 == 0 {
                call!(list, 0xc8, fn(This), graphics);
            }
            call!(list, 0x120, fn(u32, u64), 1, view_gpu + u64::from(first) * VIEW);
            call!(list, 0x120, fn(u32, u64), 2, view_gpu + u64::from(first + textures_at.start) * VIEW);
            let vertex_view = BufferView { address: vertices + u64::from(d % 256) * 4096, size: 96, stride_or_format: 32 };
            call!(list, 0x180, fn(u32, u32, *const BufferView), 0, 1, &vertex_view);
            let index_view = BufferView { address: indices + u64::from(d % 256) * 4096, size: 6, stride_or_format: R16U };
            call!(list, 0x178, fn(*const BufferView), &index_view);
            call!(list, 0x140, fn(u32, u32, *const u32, u32), 4, 4, [d, frame, 0, 0].as_ptr(), 0);
            call!(list, 0x150, fn(u32, u64), 5, base + u64::from(own) * CONSTANTS);
            call!(list, 0x68, fn(u32, u32, u32, i32, u32), 3, 1, 0, 0, 0);
            if let Some(began) = began {
                spent += began.elapsed();
            }
        }
        assert_eq!(call!(list, 0x48, fn() -> i32,), S_OK);
        spent
    };
    let mut queue = std::ptr::null();
    assert_eq!(call!(device, 0x40, fn(*const u32, *const Iid, *mut This) -> i32, [0u32; 4].as_ptr(), &QUEUE, &mut queue), S_OK);
    let mut fence = std::ptr::null();
    assert_eq!(call!(device, 0x120, fn(u64, u32, *const Iid, *mut This) -> i32, 0, 0, &FENCE, &mut fence), S_OK);
    let lists: Vec<This> = recorders.iter().map(|w| w.list).collect();
    let mut fence_value = 0;
    let mut submit = || {
        call!(queue, 0x50, fn(u32, *const This), lists.len() as u32, lists.as_ptr());
        fence_value += 1;
        call!(queue, 0x70, fn(This, u64) -> i32, fence, fence_value);
        call!(fence, 0x48, fn(u64, *mut u8) -> i32, fence_value, std::ptr::null_mut());
    };
    // Unmeasured: the pipeline is made meanwhile.
    let started = Instant::now();
    for frame in 0..3 {
        for w in &recorders {
            record(w, frame);
        }
        submit();
        while graphics.iter().any(|&graphics| crate::pipeline::metal_pipeline(graphics).is_none()) {
            assert!(started.elapsed() < Duration::from_secs(60), "the Metal pipeline is made");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let drawn = crate::list::metal::segments(recorders[0].list).iter().map(|s| s.stream.commands()).sum::<usize>();
    assert!(drawn > draws as usize, "the draws are recorded ({drawn} commands)");
    if let Some(line) = crate::profile::start([]) {
        println!("profile {line}");
    }
    let start = std::sync::Barrier::new(threads as usize + 1);
    let done = std::sync::Barrier::new(threads as usize + 1);
    let mut walls = Vec::new();
    let mut each: Vec<Duration> = std::thread::scope(|scope| {
        let handles: Vec<_> = recorders
            .iter()
            .map(|w| {
                let (record, start, done) = (&record, &start, &done);
                scope.spawn(move || {
                    let mut took = Vec::new();
                    for frame in 3..3 + frames {
                        start.wait();
                        let began = Instant::now();
                        let spent = record(w, frame);
                        took.push(if timed { spent } else { began.elapsed() });
                        done.wait();
                    }
                    took
                })
            })
            .collect();
        for _ in 0..frames {
            start.wait();
            let began = Instant::now();
            done.wait();
            walls.push(began.elapsed());
            submit();
        }
        handles.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    walls.sort_unstable();
    each.sort_unstable();
    println!(
        "title draws: {threads} threads x {draws} draws of {} views: a draw {:.3} us (median of a thread's frames; best {:.3}), all threads done in {:.2} ms (median; best {:.2})",
        if same { 0 } else { textures_at.end },
        each[each.len() / 2].as_secs_f64() * 1e6 / f64::from(draws),
        each[0].as_secs_f64() * 1e6 / f64::from(draws),
        walls[walls.len() / 2].as_secs_f64() * 1e3,
        walls[0].as_secs_f64() * 1e3,
    );
}
