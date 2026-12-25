//! What a listener gets where two XMA contexts join: one steady sound, played whole through one context
//! and in two pieces through two. The stream is made here, not taken from a title, so this shows what the
//! decoder does with a join, not that a title makes one.

use super::*;

const RATE: f64 = 48_000.0;
const FRAME: usize = xma::FRAME_SAMPLES;
const FRAMES: usize = 24;
/// The frame that the second piece starts with.
const JOIN: usize = 12;
const RING_BLOCKS: u32 = 8;

/// The test sound: three steady tones, none of which repeats from frame to frame.
fn sound(sample: f64) -> f64 {
    let tone = |hz: f64, level: f64| level * (std::f64::consts::TAU * hz * sample / RATE).sin();
    tone(110.0, 0.30) + tone(441.0, 0.15) + tone(1_730.0, 0.05)
}

/// `FRAMES` mono frames of one 512-sample block, one frame to a packet: a plain transform coder with one
/// step size for all bands and every coefficient written out in full.
fn stream() -> Vec<u8> {
    const STEP_DB: i32 = 40;
    let step = 10f64.powf(STEP_DB as f64 / 20.0) / 32_768.0;
    let n = FRAME as f64;
    let mut data = vec![0u8; FRAMES * xma::PACKET_BYTES];
    for frame in 0..FRAMES {
        // The block spans this frame's output and the next one's.
        let coefficients: Vec<i32> = (0..FRAME)
            .map(|k| {
                let sum: f64 = (0..2 * FRAME)
                    .map(|i| {
                        let window = ((i as f64 + 0.5) * std::f64::consts::PI / (2.0 * n)).sin();
                        let turn = (i as f64 + 0.5 + n / 2.0) * (k as f64 + 0.5) * std::f64::consts::PI / n;
                        -sound((frame * FRAME + i) as f64) * window * turn.cos()
                    })
                    .sum();
                (sum / step).round() as i32
            })
            .collect();
        let used = coefficients.iter().rposition(|&c| c != 0).map_or(0, |last| last + 1);

        let mut bits: Vec<bool> = Vec::new();
        let mut put = |value: u32, width: u32| bits.extend((0..width).rev().map(|i| value >> i & 1 == 1));
        put(0, 15); // The length, known at the end.
        put(0b10, 2); // Fixed layout: one block of 512.
        put(0, 8 + 1 + 1 + 1); // Gain, no trim, no fill bits, reserved.
        put(0b11, 2); // Coefficients follow, and how many are vector coded:
        put(0, 8); // none.
        put(0x20, 6); // A step 32 below the usual 90, and more to take off:
        put((90 - 32 - STEP_DB) as u32, 5);
        put(0, 2); // The scale factor step,
        put(0x7f_ffff, 23); // and the same scale factor for each of the 23 bands at 48 kHz.
        put(0, 1); // The first run and level table.
        for &c in &coefficients[..used] {
            put(74, 8); // "Written out in full":
            match c.unsigned_abs() {
                v @ 0..=0xff => put(v, 1 + 8),
                v => put(0b10 << 16 | v, 2 + 16),
            }
            put(0, 1); // no zeros before the next one,
            put(u32::from(c >= 0), 1); // and the sign.
        }
        if used < FRAME {
            put(43, 7); // The rest are zero.
        }
        put(0, 1);
        let length = bits.len();
        assert!(length < xma::PACKET_BYTES * 8 - 32, "frame {frame} does not fit its packet");
        for (i, bit) in bits[..15].iter_mut().enumerate() {
            *bit = length >> (14 - i) & 1 == 1;
        }
        let packet = &mut data[frame * xma::PACKET_BYTES..][..xma::PACKET_BYTES];
        packet[..4].copy_from_slice(&(1u32 << 26).to_be_bytes());
        for (i, _) in bits.iter().enumerate().filter(|(_, bit)| **bit) {
            packet[4 + i / 8] |= 0x80 >> (i % 8);
        }
    }
    data
}

struct Memory {
    host: *mut u8,
    apu: u32,
}

impl Memory {
    fn new(bytes: usize, align: u32) -> Self {
        let (mut host, mut apu) = (std::ptr::null_mut(), 0);
        assert_eq!(ApuAlloc(&mut host, &mut apu, bytes as u32, align, 1), S_OK);
        Self { host: host.cast(), apu }
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        ApuFree(self.host.cast());
    }
}

/// Frames of the stream and what a title writes about them.
struct Piece {
    frames: Range<usize>,
    /// Frames of these that go in the second input buffer.
    second_input: usize,
    skip_subframes: u32,
    /// The overlap buffer's device address.
    overlap: u32,
}

impl Piece {
    fn of(frames: Range<usize>) -> Self {
        Self { frames, second_input: 0, skip_subframes: 0, overlap: 0 }
    }
}

/// Plays a piece through a context of its own as a title does, taking blocks until the input has run out.
fn play(data: &[u8], piece: &Piece) -> Vec<i16> {
    let bytes = &data[piece.frames.start * xma::PACKET_BYTES..piece.frames.end * xma::PACKET_BYTES];
    let input = Memory::new(bytes.len(), xma::PACKET_BYTES as u32);
    let ring = Memory::new(RING_BLOCKS as usize * BLOCK_BYTES, 0x100);
    // SAFETY: allocated with this size.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), input.host, bytes.len()) };
    let mut words = [[0u32; 16]; 1];
    let xma = Xma::new(words.as_mut_ptr() as usize, 1);
    let context = xma.context(0).unwrap();
    let (first, second) = (piece.frames.len() - piece.second_input, piece.second_input);
    let valid = 1 | u32::from(second > 0) << 1;
    context.set(0, first as u32 | valid << 20 | RING_BLOCKS << 22);
    context.set(1, 1 << 31 | 3 << 27 | piece.skip_subframes << 24 | second as u32);
    context.set(2, 32);
    context.set(5, input.apu);
    context.set(6, input.apu + (first * xma::PACKET_BYTES) as u32);
    context.set(7, ring.apu);
    context.set(8, piece.overlap);
    xma.enable_with(0, |_| {});

    let mut heard = Vec::new();
    loop {
        xma.pump();
        let (write, read) = (context.field(0, 27, 5), context.field(9, 0, 5));
        let full = context.field(1, 31, 1) == 0;
        let ready = if full { RING_BLOCKS } else { (write + RING_BLOCKS - read) % RING_BLOCKS };
        for block in 0..ready {
            let at = ((read + block) % RING_BLOCKS) as usize * BLOCK_BYTES;
            // SAFETY: a block of the ring, which nothing writes now.
            let block = unsafe { std::slice::from_raw_parts(ring.host.add(at), BLOCK_BYTES) };
            heard.extend(block.as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b)));
        }
        if ready > 0 {
            xma.advance_read(0, ready);
            continue;
        }
        // A pass that only skipped has nothing to take yet either.
        let guard = lock(&xma.voices[0]);
        let voice = guard.as_ref().unwrap();
        assert_eq!(voice.trace.bad_frames, 0);
        if voice.ended {
            return heard;
        }
    }
}

/// How `heard` differs from the unbroken sound.
#[derive(Debug)]
struct Fault {
    /// Samples that are off by more than rounding, first and last.
    span: Option<(usize, usize)>,
    /// The largest difference, of 32,768.
    largest: i32,
    /// The largest jump from one sample to the next near the join.
    jump: i32,
    /// The error's level against the sound's, in the samples that are off.
    error_db: f64,
}

fn fault(heard: &[i16], whole: &[i16]) -> Fault {
    let off: Vec<i32> = heard.iter().zip(whole).map(|(&a, &b)| i32::from(a) - i32::from(b)).collect();
    let first = off.iter().position(|d| d.abs() > 1);
    let span = first.map(|first| (first, off.iter().rposition(|d| d.abs() > 1).unwrap()));
    let power = |v: &mut dyn Iterator<Item = f64>| v.map(|x| x * x).sum::<f64>();
    let error_db = span.map_or(f64::NEG_INFINITY, |(a, b)| {
        let error = power(&mut off[a..=b].iter().map(|&d| f64::from(d)));
        let sound = power(&mut whole[a..=b].iter().map(|&s| f64::from(s)));
        10.0 * (error / sound).log10()
    });
    let near = JOIN * FRAME - FRAME..((JOIN + 2) * FRAME).min(heard.len());
    let jump = heard[near].windows(2).map(|w| (i32::from(w[1]) - i32::from(w[0])).abs()).max();
    Fault {
        span,
        largest: off.iter().map(|d| d.abs()).max().unwrap_or(0),
        jump: jump.unwrap_or(0),
        error_db,
    }
}

/// The unbroken sound: every frame's samples, without the tail played after the last one.
fn whole(data: &[u8]) -> Vec<i16> {
    let mut whole = play(data, &Piece::of(0..FRAMES));
    assert_eq!(whole.len(), FRAMES * FRAME + FRAME / 2);
    whole.truncate(FRAMES * FRAME);
    // The coder and the decoder agree: past the fade-in of the first frame, this is the test sound.
    for (i, &s) in whole.iter().enumerate().skip(FRAME) {
        let want = sound(i as f64) * 32_768.0;
        assert!((f64::from(s) - want).abs() < 12.0, "sample {i}: {s}, not {want:.0}");
    }
    whole
}

/// Two pieces, the first without its last `drop` samples, one after the other.
fn joined(data: &[u8], drop: usize, second: Piece) -> Vec<i16> {
    let mut heard = play(data, &Piece::of(0..JOIN));
    assert_eq!(heard.len(), JOIN * FRAME + FRAME / 2);
    heard.truncate(heard.len() - drop);
    heard.extend(play(data, &second));
    heard
}

#[test]
fn a_context_refilled_through_its_second_input_joins_exactly() {
    let data = stream();
    let heard = play(&data, &Piece { second_input: FRAMES - JOIN, ..Piece::of(0..FRAMES) });
    assert_eq!(heard[..FRAMES * FRAME], whole(&data));
}

/// A title that starts the second context a frame early and skips that frame's four subframes hears no
/// join, as long as it does not play the first context's tail.
#[test]
fn a_second_context_started_a_frame_early_joins_exactly() {
    let data = stream();
    let second = Piece { skip_subframes: 4, ..Piece::of(JOIN - 1..FRAMES) };
    let heard = joined(&data, FRAME / 2, second);
    assert_eq!(heard[..FRAMES * FRAME], whole(&data));
}

/// A second context that starts right at the join has nothing of the frame before to overlap with: the
/// sound drops out and fades in over one frame. On the console the title hands the overlap on.
#[test]
fn a_second_context_started_at_the_join_is_heard() {
    let data = stream();
    let whole = whole(&data);
    let steady = fault(&whole, &whole);
    println!("unbroken: {steady:?}");

    let cold = joined(&data, FRAME / 2, Piece::of(JOIN..FRAMES));
    let at_join = fault(&cold[..FRAMES * FRAME], &whole);
    println!("second piece from nothing: {at_join:?}");
    let (first, last) = at_join.span.unwrap();
    assert!(first >= JOIN * FRAME && last < (JOIN + 1) * FRAME, "only the frame after the join is off");
    assert!(at_join.largest > 4_000);
    assert!(at_join.error_db > -6.0, "the error is nearly as loud as the sound");
    assert!(at_join.jump > 2 * steady.jump);

    // With the first context's tail played too, the rest of the sound is also half a frame late.
    let tail = joined(&data, 0, Piece::of(JOIN..FRAMES));
    println!("the same, first piece's tail played: {} samples more", tail.len() - cold.len());
    assert_eq!(tail.len() - cold.len(), FRAME / 2);
    let late = JOIN * FRAME + FRAME / 2 + FRAME;
    assert_eq!(tail[late..FRAMES * FRAME + FRAME / 2], whole[late - FRAME / 2..]);
    let tail = fault(&tail[..(JOIN + 1) * FRAME + FRAME / 2], &{
        // Against the sound held in step with each side of the join.
        let mut kept = whole[..JOIN * FRAME + FRAME / 2].to_vec();
        kept.extend(&whole[JOIN * FRAME..(JOIN + 1) * FRAME]);
        kept
    });
    println!("the same, first piece's tail played: {tail:?}");
    assert!(tail.jump > 2 * steady.jump);

    // Skipping subframes at the join itself only cuts the sound short.
    for skip_subframes in [2, 4] {
        let heard = joined(&data, FRAME / 2, Piece { skip_subframes, ..Piece::of(JOIN..FRAMES) });
        println!(
            "{skip_subframes} subframes skipped at the join: {} samples missing, {:?}",
            cold.len() - heard.len(),
            fault(&heard[..(FRAMES - 1) * FRAME], &whole)
        );
        assert_eq!(cold.len() - heard.len(), skip_subframes as usize * xma::SUBFRAME_SAMPLES);
    }
}

/// With `WINMAC_XMA_CARRY=1` every way to join is exact, whether the title passes the overlap buffer on or copies
/// it, and a voice that is not gone on from loses its tail and nothing else.
#[test]
fn a_carried_overlap_joins_exactly_in_every_way() {
    let _serial = lock(&super::tests::CONTEXT_TESTS);
    carry::tests::FORCED.set(Some(true));
    let data = stream();
    let whole = whole(&data);
    const HALF: usize = 0x200;
    let buffers = Memory::new(2 * HALF, 0x100);
    let bytes = || {
        // SAFETY: allocated with this size; nothing plays between two pieces.
        unsafe { std::slice::from_raw_parts(buffers.host, 2 * HALF) }.to_vec()
    };
    let first = Piece { overlap: buffers.apu, ..Piece::of(0..JOIN) };
    // A title clears the buffer for a new sound.
    // SAFETY: as above.
    let clear = || unsafe { buffers.host.write_bytes(0, 2 * HALF) };
    let first_ends_at_the_join = || {
        clear();
        let heard = play(&data, &first);
        assert_eq!(heard, whole[..JOIN * FRAME], "no tail");
        heard
    };

    for (way, start, skip_subframes, copied) in [
        ("at the join, the same buffer", JOIN, 0, false),
        ("at the join, a copy", JOIN, 0, true),
        ("a frame early, the same buffer", JOIN - 1, 4, false),
        ("a frame early, a copy", JOIN - 1, 4, true),
    ] {
        let mut heard = first_ends_at_the_join();
        let mut overlap = buffers.apu;
        if copied {
            // SAFETY: the two halves.
            unsafe { std::ptr::copy_nonoverlapping(buffers.host, buffers.host.add(HALF), HALF) };
            overlap += HALF as u32;
        }
        let went_on = carry::went_on();
        heard.extend(play(&data, &Piece { skip_subframes, overlap, ..Piece::of(start..FRAMES) }));
        assert_eq!(carry::went_on(), went_on + 1, "{way}");
        assert_eq!(heard, whole, "{way}");
        println!("carried, {way}: exact");
    }
    let two_inputs = Piece { second_input: FRAMES - JOIN, overlap: buffers.apu, ..Piece::of(0..FRAMES) };
    clear();
    assert_eq!(play(&data, &two_inputs), whole, "one context, two inputs");

    // A new sound over a buffer that was not cleared takes the old sound's last half frame into its first frame.
    let stale = play(&data, &Piece { overlap: buffers.apu, ..Piece::of(0..FRAMES) });
    let off = fault(&stale, &whole);
    println!("carried, a new sound over an old buffer: {off:?}");
    assert!(off.span.unwrap().1 < FRAME, "nothing past the first frame");

    // Without a buffer, or with the switch off, all is as before and the buffer is left alone.
    let as_before = FRAMES * FRAME + FRAME / 2;
    assert_eq!(play(&data, &Piece::of(0..FRAMES)).len(), as_before);
    // SAFETY: as above.
    unsafe { buffers.host.write_bytes(0x55, 2 * HALF) };
    carry::tests::FORCED.set(Some(false));
    let off = Piece { overlap: buffers.apu, ..Piece::of(0..FRAMES) };
    assert_eq!(play(&data, &off), play(&data, &Piece::of(0..FRAMES)));
    assert!(bytes()[..carry::MARK_BYTES].iter().all(|&b| b == 0x55));
    carry::tests::FORCED.set(None);
    carry::forget_all();
}
