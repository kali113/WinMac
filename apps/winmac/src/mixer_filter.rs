//! `WINMAC_MIXER_FILTER=1`: the tone filters and the resampler of the title's mixer, in the shape Rosetta runs best.
//!
//! The mixer works on blocks of 256 samples, 5.33 ms of sound. In two recordings of busy stretches on a MacBook Air M5 it
//! kept a core up to 95 % busy, a quarter to two fifths of that in these three:
//!
//! - A second-order filter, a few hundred times a block of sound (16 to 23 % of the mixer's time, the most of any). The
//!   title computes eight samples a step, with a 256-bit matrix that it builds from the five coefficients for each block
//!   and keeps in memory. Rosetta runs every 256-bit instruction as two or more, and the permutes that build the matrix as
//!   several. [`filter`] computes four samples a step from the same products, added in the same order, so its samples
//!   and its state are the title's bit for bit (`the_titles_own_gives_the_same_samples`).
//! - The same filter twice in a row, for a steeper slope (4 to 9 %). The title takes one sample at a time, each of which
//!   waits for the one before. [`twice`] computes four at a time, with 64-bit numbers. Its samples are the title's but for the
//!   last bits, which are nearer the exact ones (`twice_is_as_exact_as_the_titles_own`).
//! - The resampler of voices that play slower than they were recorded (6 %), eight samples a step with 256-bit permutes.
//!   [`resample`] does the same sums four at a time, bit for bit.
//!
//! How an instruction is written counts as much as how wide it is. On an M5, with several under way at once, Rosetta runs
//! one on 128 bits in 0.06 ns in its SSE encoding and in 0.11 in its AVX one, which also has to clear the rest of the
//! register, and one on 256 bits in 0.28. So [`twice`] and [`resample`] are not compiled for AVX, and the fused sums the
//! title's samples come from, which have an AVX encoding only, are written out where they are needed. [`filter`] is: each
//! step waits for the one before, whatever its instructions take.
//!
//! Each function is compared whole before it is replaced, and nothing is placed on another build.

#[cfg(all(windows, target_arch = "x86_64"))]
use crate::title_code::Whole;

/// `mixer_second_order_filter(block, b0, b1, b2, a1, a2, state)`: push rbp, rsi, rdi, rbx ; sub rsp, 5B8h. It calls
/// only the function after it, which takes one number out of eight.
#[cfg(all(windows, target_arch = "x86_64"))]
const FILTER: Whole = Whole {
    name: "the mixer's second-order filter",
    rva: 0x4DC_D7D0,
    entry: &[0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xB8, 0x05, 0x00, 0x00],
    len: 0x7EF,
    hash: 0xC44E_1451_6829_C7A0,
};

/// `mixer_second_order_filter_twice(block, b0, b1, b2, a1, a2, state)`: sub rsp, 68h ; vmovaps [rsp+50h], xmm11. It
/// calls nothing.
#[cfg(all(windows, target_arch = "x86_64"))]
const TWICE: Whole = Whole {
    name: "the mixer's second-order filter twice in a row",
    rva: 0x4DC_CDD0,
    entry: &[0x48, 0x83, 0xEC, 0x68, 0xC5, 0x78, 0x29, 0x5C, 0x24, 0x50],
    len: 0xF4,
    hash: 0x98AF_96E7_9176_5D16,
};

/// `mixer_resample(count, step, from, source, out)`: sub rsp, 68h ; vmovdqa [rsp+50h], xmm11. It calls nothing.
#[cfg(all(windows, target_arch = "x86_64"))]
const RESAMPLE: Whole = Whole {
    name: "the mixer's resampler",
    rva: 0x4FC_7AC0,
    entry: &[0x48, 0x83, 0xEC, 0x68, 0xC5, 0x79, 0x7F, 0x5C, 0x24, 0x50],
    len: 0x142,
    hash: 0xF553_A3CC_F769_FC8C,
};

/// The four rows as columns.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
fn turned([a, b, c, d]: [std::arch::x86_64::__m128; 4]) -> [std::arch::x86_64::__m128; 4] {
    use std::arch::x86_64::*;
    let (ab, cd) = (_mm_unpacklo_ps(a, b), _mm_unpacklo_ps(c, d));
    let (high_ab, high_cd) = (_mm_unpackhi_ps(a, b), _mm_unpackhi_ps(c, d));
    [_mm_movelh_ps(ab, cd), _mm_movehl_ps(cd, ab), _mm_movelh_ps(high_ab, high_cd), _mm_movehl_ps(high_cd, high_ab)]
}

/// In place of the title's function: `y = b0 x + b1 x' + b2 x'' - a1 y' - a2 y''` over `block`, in place. `state` is the
/// last two samples out, then the last two in, the newer first.
///
/// Four samples out are a sum over the four in and the four of `state`: `out = m * [x3 x2 x1 x0, x' x'' y' y'']`. Each
/// row of `m` is the row of its sample alone, plus `-a1` and `-a2` times the rows of the two samples before.
///
/// # Safety
/// A processor with AVX2 and FMA. `block` and `state` are the caller's alone meanwhile.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe extern "system" fn filter(
    block: *mut [f32; 256],
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    state: *mut [f32; 4],
) {
    use std::arch::x86_64::*;
    let (n1, n2) = (-a1, -a2);
    let (by_n1, by_n2) = (_mm_set1_ps(n1), _mm_set1_ps(n2));
    // The rows, each in two halves: over the samples in, newest first, and over the state.
    let new0 = _mm_setr_ps(0.0, 0.0, 0.0, b0);
    let old0 = _mm_setr_ps(b1, b2, n1, n2);
    let new1 = _mm_fmadd_ps(new0, by_n1, _mm_setr_ps(0.0, 0.0, b0, b1));
    let old1 = _mm_fmadd_ps(old0, by_n1, _mm_setr_ps(b2, 0.0, n2, 0.0));
    let new2 = _mm_fmadd_ps(new1, by_n1, _mm_setr_ps(0.0, b0, b1, b2));
    let old2 = _mm_fmadd_ps(old1, by_n1, _mm_setzero_ps());
    let new2 = _mm_fmadd_ps(new0, by_n2, new2);
    let old2 = _mm_fmadd_ps(old0, by_n2, old2);
    let new3 = _mm_fmadd_ps(new2, by_n1, _mm_setr_ps(b0, b1, b2, 0.0));
    let old3 = _mm_fmadd_ps(old2, by_n1, _mm_setzero_ps());
    let new3 = _mm_fmadd_ps(new1, by_n2, new3);
    let old3 = _mm_fmadd_ps(old1, by_n2, old3);
    let [by_x3, by_x2, by_x1, by_x0] = turned([new0, new1, new2, new3]);
    let [by_in1, by_in2, by_out1, by_out2] = turned([old0, old1, old2, old3]);
    // SAFETY: the caller's promises.
    unsafe {
        let [out1, out2, in1, in2] = *state;
        let (mut out1, mut out2) = (_mm_set1_ps(out1), _mm_set1_ps(out2));
        let (mut in1, mut in2) = (_mm_set1_ps(in1), _mm_set1_ps(in2));
        for four in (*block).as_chunks_mut::<4>().0 {
            let x = _mm_loadu_ps(four.as_ptr());
            let low = _mm_fmadd_ps(by_out1, out1, _mm_mul_ps(in1, by_in1));
            let high = _mm_fmadd_ps(by_out2, out2, _mm_mul_ps(in2, by_in2));
            (in1, in2) = (_mm_shuffle_ps::<0xFF>(x, x), _mm_shuffle_ps::<0xAA>(x, x));
            let low = _mm_fmadd_ps(in1, by_x3, low);
            let high = _mm_fmadd_ps(in2, by_x2, high);
            let low = _mm_fmadd_ps(by_x1, _mm_shuffle_ps::<0x55>(x, x), low);
            let high = _mm_fmadd_ps(by_x0, _mm_shuffle_ps::<0x00>(x, x), high);
            let y = _mm_add_ps(high, low);
            _mm_storeu_ps(four.as_mut_ptr(), y);
            (out1, out2) = (_mm_shuffle_ps::<0xFF>(y, y), _mm_shuffle_ps::<0xAA>(y, y));
        }
        *state = [out1, out2, in1, in2].map(|v| _mm_cvtss_f32(v));
    }
}

/// In place of the title's function: a second-order filter twice in a row over `block`, in place. For each sample `x`,
/// `y = b0 x + s; s = b1 x - a1 y + t; t = b2 x - a2 y`, and the same again from `y`. `state` is `s` and `t` of the first
/// pass, then those of the second.
///
/// Four samples out are a sum over the four in and over `s` and `t`, and so are `s` and `t` four samples on. The sums are
/// of 64-bit numbers, two to a register: what counts for what is known only as exactly as it is written, and a filter of
/// a low pitch, whose samples hang on hundreds before them, came out 25 times as far off as the title's with 32 bits.
///
/// # Safety
/// `block` and `state` are the caller's alone meanwhile.
#[cfg(target_arch = "x86_64")]
unsafe extern "system" fn twice(
    block: *mut [f32; 256],
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    state: *mut [f32; 4],
) {
    use std::arch::x86_64::*;
    /// `a * b + c`. Not fused: that has an AVX encoding only, which costs twice.
    #[inline(always)]
    fn sum(a: __m128d, b: __m128d, c: __m128d) -> __m128d {
        // SAFETY: SSE2 is there on every x86-64 processor.
        unsafe { _mm_add_pd(_mm_mul_pd(a, b), c) }
    }
    let (b0, b1, b2) = (f64::from(b0), f64::from(b1), f64::from(b2));
    let (a1, a2) = (f64::from(a1), f64::from(a2));
    // What comes out this many samples after a single 1 goes in, and after `s` alone was 1. `t` is `s` a sample later.
    let in0 = b0;
    let in1 = b1 - a1 * in0;
    let in2 = b2 - a1 * in1 - a2 * in0;
    let in3 = -a1 * in2 - a2 * in1;
    let in4 = -a1 * in3 - a2 * in2;
    let s1 = -a1;
    let s2 = -a1 * s1 - a2;
    let s3 = -a1 * s2 - a2 * s1;
    let s4 = -a1 * s3 - a2 * s2;
    // SAFETY: SSE2 is there; the rest is the caller's promise.
    unsafe {
        // By what each counts in the first two samples out, in the other two, and in `s` and `t` after the four.
        let (early_x0, early_x1) = (_mm_setr_pd(in0, in1), _mm_setr_pd(0.0, in0));
        let (early_s, early_t) = (_mm_setr_pd(1.0, s1), _mm_setr_pd(0.0, 1.0));
        let (late_x0, late_x1) = (_mm_setr_pd(in2, in3), _mm_setr_pd(in1, in2));
        let (late_x2, late_x3) = (_mm_setr_pd(in0, in1), _mm_setr_pd(0.0, in0));
        let (late_s, late_t) = (_mm_setr_pd(s2, s3), _mm_setr_pd(s1, s2));
        let (on_x0, on_x1) = (_mm_setr_pd(in4, -a2 * in3), _mm_setr_pd(in3, -a2 * in2));
        let (on_x2, on_x3) = (_mm_setr_pd(in2, -a2 * in1), _mm_setr_pd(in1, b2 - a2 * in0));
        let (on_s, on_t) = (_mm_setr_pd(s4, -a2 * s3), _mm_setr_pd(s3, -a2 * s2));
        let kept = _mm_loadu_ps(state.cast());
        let mut passes = [_mm_cvtps_pd(kept), _mm_cvtps_pd(_mm_movehl_ps(kept, kept))];
        for four in (*block).as_chunks_mut::<4>().0 {
            let x = _mm_loadu_ps(four.as_ptr());
            let (mut early, mut late) = (_mm_cvtps_pd(x), _mm_cvtps_pd(_mm_movehl_ps(x, x)));
            for pass in &mut passes {
                let (x0, x1) = (_mm_unpacklo_pd(early, early), _mm_unpackhi_pd(early, early));
                let (x2, x3) = (_mm_unpacklo_pd(late, late), _mm_unpackhi_pd(late, late));
                let (s, t) = (_mm_unpacklo_pd(*pass, *pass), _mm_unpackhi_pd(*pass, *pass));
                // `s` and `t` last: they wait for the samples before.
                early = sum(s, early_s, sum(t, early_t, sum(x1, early_x1, _mm_mul_pd(x0, early_x0))));
                let first = sum(x1, late_x1, _mm_mul_pd(x0, late_x0));
                late = sum(s, late_s, sum(t, late_t, sum(x3, late_x3, sum(x2, late_x2, first))));
                let first = sum(x1, on_x1, _mm_mul_pd(x0, on_x0));
                *pass = sum(s, on_s, sum(t, on_t, sum(x3, on_x3, sum(x2, on_x2, first))));
            }
            _mm_storeu_ps(four.as_mut_ptr(), _mm_movelh_ps(_mm_cvtpd_ps(early), _mm_cvtpd_ps(late)));
        }
        _mm_storeu_ps(state.cast(), _mm_movelh_ps(_mm_cvtpd_ps(passes[0]), _mm_cvtpd_ps(passes[1])));
    }
}

/// In place of the title's function: `count` samples, rounded up to eight, of `source` read at `from`, `from + step` and
/// so on, on the line between the two samples there, as numbers of -1 to 1. `step` is less than one.
///
/// # Safety
/// A processor with SSE4.1, AVX and FMA. `source` is as long as the last place asks for, and seven samples more; `out`
/// holds the samples and is the caller's alone meanwhile.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.1")]
unsafe extern "system" fn resample(count: u32, step: f32, from: f32, source: *const i16, out: *mut [f32; 8]) {
    use std::arch::{asm, x86_64::*};
    /// `c + a * b`, rounded once as the title's is. The function is not compiled for FMA, which would give every other
    /// instruction its AVX encoding, which costs twice.
    ///
    /// # Safety
    /// A processor with AVX and FMA.
    #[inline(always)]
    unsafe fn fused(a: __m128, b: __m128, mut c: __m128) -> __m128 {
        // SAFETY: the caller's promise; registers only.
        unsafe {
            asm!("vfmadd231ps {c}, {a}, {b}", a = in(xmm_reg) a, b = in(xmm_reg) b, c = inout(xmm_reg) c,
                options(pure, nomem, nostack, preserves_flags));
        }
        c
    }
    /// The samples at four places, whose whole parts are `whole`, each within seven of the first; `near` is the eight
    /// samples from the first on.
    ///
    /// # Safety
    /// As for `fused`.
    #[inline]
    #[target_feature(enable = "sse4.1")]
    unsafe fn four(at: __m128, whole: __m128i, near: __m128i) -> __m128 {
        // Of each sample's place among the eight, the places of its bytes and of the next one's.
        let place = _mm_mullo_epi32(_mm_sub_epi32(whole, _mm_shuffle_epi32::<0>(whole)), _mm_set1_epi32(0x0202_0202));
        let pairs = _mm_shuffle_epi8(near, _mm_add_epi32(place, _mm_set1_epi32(0x0302_0100)));
        let a = _mm_cvtepi32_ps(_mm_srai_epi32::<16>(_mm_slli_epi32::<16>(pairs)));
        let b = _mm_cvtepi32_ps(_mm_srai_epi32::<16>(pairs));
        let a = _mm_mul_ps(a, _mm_set1_ps(1.0 / 32767.0));
        // SAFETY: the caller's promise.
        unsafe {
            // Less the step to the next sample, times less the way there.
            let down = fused(b, _mm_set1_ps(-1.0 / 32767.0), a);
            fused(_mm_sub_ps(_mm_cvtepi32_ps(whole), at), down, a)
        }
    }
    let (by, first) = (_mm_set1_ps(step), _mm_set1_ps(from));
    // SAFETY: the caller's promise.
    let (mut early, mut late) =
        unsafe { (fused(by, _mm_setr_ps(0.0, 1.0, 2.0, 3.0), first), fused(by, _mm_setr_ps(4.0, 5.0, 6.0, 7.0), first)) };
    let on = _mm_set1_ps(step * 8.0);
    for n in 0..count.div_ceil(8) as usize {
        let (whole_early, whole_late) = (_mm_cvttps_epi32(early), _mm_cvttps_epi32(late));
        let start = _mm_cvtsi128_si32(whole_early);
        // At most four on from there. The title reads sixteen samples from `start` on, whatever the step.
        let past = (_mm_cvtsi128_si32(whole_late).wrapping_sub(start) & 7) as usize;
        // SAFETY: the caller's promises.
        unsafe {
            let source = source.add(usize::from(start as u16));
            let out = out.add(n).cast::<f32>();
            _mm_storeu_ps(out, four(early, whole_early, _mm_loadu_si128(source.cast())));
            _mm_storeu_ps(out.add(4), four(late, whole_late, _mm_loadu_si128(source.add(past).cast())));
        }
        (early, late) = (_mm_add_ps(early, on), _mm_add_ps(late, on));
    }
}

/// With `WINMAC_MIXER_FILTER=1`, replaces the functions in the image of `size` bytes at `base`.
///
/// # Safety
/// `base` is the mapped title image; no title thread runs yet.
#[cfg(windows)]
pub unsafe fn install(base: usize, size: usize) {
    if std::env::var("WINMAC_MIXER_FILTER").as_deref() != Ok("1") {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
        let ours = [
            (&FILTER, filter as *const () as usize),
            (&TWICE, twice as *const () as usize),
            (&RESAMPLE, resample as *const () as usize),
        ];
        for (function, with) in ours {
            // SAFETY: the caller's promise; the processor has what each needs.
            match unsafe { function.replace(base, size, with) } {
                Ok(()) => println!("mixer filter   on: {}, four samples at a time", function.name),
                Err(why) => println!("mixer filter   left out: {why}"),
            }
        }
    } else {
        println!("mixer filter   left out: no AVX2 and FMA here");
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (base, size);
        println!("mixer filter   left out: only in the x86-64 build");
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;

    /// Numbers in `-1.0..1.0`, the same ones each time.
    struct Dice(u32);
    impl Dice {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) as f32 / (1 << 23) as f32 - 1.0
        }
        /// The coefficients of a stable filter: its two poles are inside the unit circle.
        fn filter(&mut self) -> [f32; 5] {
            let (radius, turn) = (0.49 * self.next() + 0.5, 3.1 * self.next().abs());
            [self.next(), self.next(), self.next(), -2.0 * radius * turn.cos(), radius * radius]
        }
    }

    fn supported() -> bool {
        let there = is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma");
        if !there {
            println!("SKIPPED: no AVX2 and FMA");
        }
        there
    }

    /// Runs `f` with denormals flushed to zero, as sound code often has it, or as every thread starts.
    #[cfg(windows)]
    fn flushing(flush: bool, f: impl FnOnce()) {
        let mut before = 0u32;
        // SAFETY: this thread's own control register, put back after; FTZ and DAZ are the two bits.
        unsafe {
            std::arch::asm!("stmxcsr [{}]", in(reg) &mut before, options(nostack));
            let during = if flush { before | 0x8040 } else { before };
            std::arch::asm!("ldmxcsr [{}]", in(reg) &during, options(nostack));
            f();
            std::arch::asm!("ldmxcsr [{}]", in(reg) &before, options(nostack));
        }
    }

    #[test]
    fn four_at_a_time_is_the_filter_one_at_a_time() {
        if !supported() {
            return;
        }
        let mut dice = Dice(1);
        for _ in 0..200 {
            let [b0, b1, b2, a1, a2] = dice.filter();
            let mut state = [0.0f32; 4];
            let mut plain = [0.0f64; 4];
            // Three blocks, so that the state carries over.
            for _ in 0..3 {
                let mut block: [f32; 256] = std::array::from_fn(|_| dice.next());
                let expected = block.map(|x| {
                    let [y1, y2, x1, x2] = plain;
                    let [b0, b1, b2, a1, a2, x] = [b0, b1, b2, a1, a2, x].map(f64::from);
                    let y = b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
                    plain = [y, y1, x, x1];
                    y
                });
                let input = block;
                // SAFETY: AVX2 and FMA are there; both are ours.
                unsafe { filter(&mut block, b0, b1, b2, a1, a2, &mut state) };
                let loudest = expected.iter().fold(1.0f64, |a, b| a.max(b.abs()));
                for (n, (&got, want)) in block.iter().zip(expected).enumerate() {
                    assert!((f64::from(got) - want).abs() <= 2e-4 * loudest, "sample {n}: {got} for {want}");
                }
                assert_eq!(state, [block[255], block[254], input[255], input[254]]);
            }
        }
    }

    /// One pass of `[b0, b1, b2, a1, a2]` with next to no rounding, from the `s` and `t` that the pass keeps.
    fn exact_pass(by: [f32; 5], [s, t]: &mut [f64; 2], x: f64) -> f64 {
        let [b0, b1, b2, a1, a2] = by.map(f64::from);
        let y = b0 * x + *s;
        (*s, *t) = (b1 * x - a1 * y + *t, b2 * x - a2 * y);
        y
    }

    #[test]
    fn twice_is_two_passes_of_the_filter() {
        if !supported() {
            return;
        }
        let mut dice = Dice(3);
        for _ in 0..200 {
            let by @ [b0, b1, b2, a1, a2] = dice.filter();
            let mut state = [0.0f32; 4];
            let mut plain = [[0.0f64; 2]; 2];
            for _ in 0..3 {
                let mut block: [f32; 256] = std::array::from_fn(|_| dice.next());
                let expected = block.map(|x| plain.iter_mut().fold(f64::from(x), |x, pass| exact_pass(by, pass, x)));
                // SAFETY: AVX2 and FMA are there; both are ours.
                unsafe { twice(&mut block, b0, b1, b2, a1, a2, &mut state) };
                let loudest = expected.iter().fold(1.0f64, |a, b| a.max(b.abs()));
                for (n, (&got, want)) in block.iter().zip(expected).enumerate() {
                    assert!((f64::from(got) - want).abs() <= 2e-4 * loudest, "sample {n}: {got} for {want}");
                }
                let kept = plain.as_flattened().iter().fold(1.0f64, |a, b| a.max(b.abs()));
                for (got, want) in state.iter().zip(plain.as_flattened()) {
                    assert!((f64::from(*got) - want).abs() <= 2e-4 * kept, "the state {state:?} for {plain:?}");
                }
            }
        }
    }

    #[test]
    fn resampling_reads_the_line_between_two_samples() {
        if !supported() {
            return;
        }
        let mut dice = Dice(5);
        let source: Vec<i16> = (0..300).map(|_| (dice.next() * 32767.0) as i16).collect();
        for round in 0..500 {
            let step = if round == 0 { 0.999_999_94 } else { dice.next().abs().max(1e-3) };
            let from = dice.next().abs();
            let mut out = [[9.0f32; 8]; 33];
            // SAFETY: AVX2 and FMA are there. The last place is before 257 of 300 samples.
            unsafe { resample(256, step, from, source.as_ptr(), out.as_mut_ptr()) };
            for (n, &got) in out.as_flattened()[..256].iter().enumerate() {
                let at = f64::from(from) + f64::from(step) * n as f64;
                let [a, b] = [at as usize, at as usize + 1].map(|i| f64::from(source[i]) / 32767.0);
                let want = a + (b - a) * at.fract();
                // The place itself is rounded, up to 256.
                assert!((f64::from(got) - want).abs() < 2e-4, "sample {n} at {at}: {got} for {want}");
            }
            assert_eq!(out[32], [9.0; 8], "nothing past the count");
        }
    }

    /// Against the title's own function (`WINMAC_GAME_EXE`): how far each is from the samples computed with next to no
    /// rounding, for filters of every pitch, the lowest ones too, where rounding counts most; and what each takes.
    #[test]
    #[ignore = "needs the title's executable; a timing"]
    #[cfg(windows)]
    fn twice_is_as_exact_as_the_titles_own() {
        type Twice = unsafe extern "system" fn(*mut [f32; 256], f32, f32, f32, f32, f32, *mut [f32; 4]);
        #[repr(align(32))]
        #[derive(Clone, Copy)]
        struct Aligned<T>(T);
        let Some(image) = crate::title_code::Unbound::open() else { return };
        if !supported() {
            return;
        }
        // SAFETY: the function, compared; it calls nothing.
        let title: Twice = unsafe { std::mem::transmute(image.address(&TWICE)) };
        let ours: Twice = twice;
        let mut dice = Dice(11);
        let mut worst = 0.0f64;
        for (kind, name) in ["low pass", "high pass", "a peak", "any zeros"].into_iter().enumerate() {
            let (mut all, mut furthest) = ([0.0f64; 2], [0.0f64; 2]);
            for _ in 0..200 {
                // 20 Hz to 20 kHz, of 48,000 samples a second.
                let turn = std::f32::consts::TAU * 20.0 * 1000.0f32.powf(dice.next().abs()) / 48000.0;
                let (sin, cos) = turn.sin_cos();
                let alpha = sin / (2.0 * (0.5 + 7.0 * dice.next().abs()));
                let gain = 1.0 + dice.next().abs();
                let [b0, b1, b2, a0, a1, a2] = match kind {
                    0 => [(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha],
                    1 => [(1.0 + cos) / 2.0, -1.0 - cos, (1.0 + cos) / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha],
                    2 => [1.0 + alpha * gain, -2.0 * cos, 1.0 - alpha * gain, 1.0 + alpha / gain, -2.0 * cos, 1.0 - alpha / gain],
                    _ => [dice.next(), dice.next(), dice.next(), 1.0 + alpha, -2.0 * cos, 1.0 - alpha],
                };
                let by @ [b0, b1, b2, a1, a2] = [b0, b1, b2, a1, a2].map(|c| c / a0);
                let mut states = [Aligned([0.0f32; 4]); 2];
                let mut plain = [[0.0f64; 2]; 2];
                let (mut off, mut loud) = ([0.0f64; 2], 0.0f64);
                for _ in 0..40 {
                    let block = Aligned(std::array::from_fn::<f32, 256, _>(|_| dice.next()));
                    let exact = block.0.map(|x| plain.iter_mut().fold(f64::from(x), |x, pass| exact_pass(by, pass, x)));
                    loud += exact.iter().map(|x| x * x).sum::<f64>();
                    for ((f, state), off) in [title, ours].iter().zip(&mut states).zip(&mut off) {
                        let mut block = block;
                        // SAFETY: both take a block and a state of ours.
                        unsafe { f(&mut block.0, b0, b1, b2, a1, a2, &mut state.0) };
                        *off += block.0.iter().zip(exact).map(|(&y, want)| (f64::from(y) - want).powi(2)).sum::<f64>();
                    }
                }
                // As the error's share of the sound.
                let off = off.map(|off| (off / loud).sqrt());
                worst = worst.max(off[1] / off[0].max(1e-7));
                for n in 0..2 {
                    all[n] += off[n] / 200.0;
                    furthest[n] = furthest[n].max(off[n]);
                }
            }
            println!(
                "{name}: off by {:.2e} of the sound (the title's), {:.2e} (ours); at worst {:.2e} and {:.2e}",
                all[0], all[1], furthest[0], furthest[1]
            );
            assert!(all[1] <= 1.2 * all[0] && furthest[1] <= 1.5 * furthest[0], "{name}");
        }
        println!("ours at worst {worst:.2} times as far off as the title's, for the same filter");
        let [b0, b1, b2, a1, a2] = [0.2, 0.3, 0.2, -0.9, 0.4];
        let mut best = [f64::MAX; 2];
        for _ in 0..30 {
            for (f, best) in [title, ours].iter().zip(&mut best) {
                let (mut block, mut state) = (Aligned(std::array::from_fn::<f32, 256, _>(|_| dice.next())), Aligned([0.0; 4]));
                let from = std::time::Instant::now();
                for _ in 0..5000 {
                    // SAFETY: as above.
                    unsafe { f(&mut block.0, b0, b1, b2, a1, a2, &mut state.0) };
                }
                *best = best.min(from.elapsed().as_secs_f64() * 1e9 / 5000.0);
            }
        }
        println!("a block of 256 samples twice: the title's {:.0} ns, ours {:.0} ns", best[0], best[1]);
    }

    /// Against the title's own function (`WINMAC_GAME_EXE`): the same samples bit for bit, and what each takes.
    #[test]
    #[ignore = "needs the title's executable; a timing"]
    #[cfg(windows)]
    fn the_titles_own_resamples_to_the_same() {
        type Resample = unsafe extern "system" fn(u32, f32, f32, *const i16, *mut [f32; 8]);
        #[repr(align(32))]
        #[derive(Clone, Copy, PartialEq, Debug)]
        struct Aligned<T>(T);
        let Some(image) = crate::title_code::Unbound::open() else { return };
        if !supported() {
            return;
        }
        // SAFETY: the function, compared; it calls nothing.
        let title: Resample = unsafe { std::mem::transmute(image.address(&RESAMPLE)) };
        let ours: Resample = resample;
        let mut dice = Dice(13);
        // Any samples, the two ends among them.
        let source: Vec<i16> = (0..600).map(|n| if n % 50 < 2 { [i16::MIN, i16::MAX][n % 2] } else { (dice.next() * 32767.0) as i16 }).collect();
        for round in 0..20_000u32 {
            let step = match round % 100 {
                0 => 0.999_999_94,
                1 => 0.5,
                2 => 1e-7,
                _ => dice.next().abs().min(0.999_999_94),
            };
            let from = if round % 7 == 0 { 0.0 } else { dice.next().abs() * [1.0, 250.0][round as usize % 2] };
            let count = if round % 3 == 0 { round / 3 % 257 } else { 256 };
            let mut outs = [Aligned([[7.0f32; 8]; 34]); 2];
            for (f, out) in [title, ours].iter().zip(&mut outs) {
                // SAFETY: the last place is before 507 of 600 samples, and the most written 33 times eight.
                flushing(round % 2 == 1, || unsafe { f(count, step, from, source.as_ptr(), out.0.as_mut_ptr()) });
            }
            let [title, ours] = outs.map(|out| out.0.as_flattened().iter().map(|x| x.to_bits()).collect::<Vec<_>>());
            assert_eq!(title, ours, "{count} samples from {from} by {step}");
        }
        let mut best = [f64::MAX; 2];
        for _ in 0..30 {
            for (f, best) in [title, ours].iter().zip(&mut best) {
                let mut out = Aligned([[0.0f32; 8]; 32]);
                let from = std::time::Instant::now();
                for _ in 0..5000 {
                    // SAFETY: as above.
                    unsafe { f(256, 0.73, 0.2, source.as_ptr(), out.0.as_mut_ptr()) };
                    std::hint::black_box(&out);
                }
                *best = best.min(from.elapsed().as_secs_f64() * 1e9 / 5000.0);
            }
        }
        println!("256 samples: the title's {:.0} ns, ours {:.0} ns", best[0], best[1]);
    }

    /// Against the title's own function, from the reader's own executable (`WINMAC_GAME_EXE`): the same samples and the same
    /// state bit for bit, and what each takes.
    #[test]
    #[ignore = "needs the title's executable; a timing"]
    #[cfg(windows)]
    fn the_titles_own_gives_the_same_samples() {
        type Filter = unsafe extern "system" fn(*mut [f32; 256], f32, f32, f32, f32, f32, *mut [f32; 4]);
        #[repr(align(32))]
        #[derive(Clone, Copy)]
        struct Aligned<T>(T);
        let Some(image) = crate::title_code::Unbound::open() else { return };
        if !supported() {
            return;
        }
        // SAFETY: the function, compared; what it calls is in the image too.
        let title: Filter = unsafe { std::mem::transmute(image.address(&FILTER)) };
        let ours: Filter = filter;
        let mut dice = Dice(7);
        let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        for round in 0..2000 {
            let [b0, b1, b2, a1, a2] = if round % 3 == 0 {
                // Any coefficients, stable or not: infinities and NaNs come out of some.
                std::array::from_fn(|_| 3.0 * dice.next())
            } else {
                dice.filter()
            };
            let mut states = [Aligned([0.0f32; 4]); 2];
            for n in 0..4 {
                let quiet = if round % 5 == 0 { 1e-38 } else { 1.0 };
                let block = Aligned(std::array::from_fn::<f32, 256, _>(|_| quiet * dice.next()));
                let mut blocks = [block; 2];
                for ((f, block), state) in [title, ours].iter().zip(&mut blocks).zip(&mut states) {
                    // SAFETY: both take a block and a state of ours.
                    flushing(n % 2 == 1, || unsafe { f(&mut block.0, b0, b1, b2, a1, a2, &mut state.0) });
                }
                assert_eq!(bits(&blocks[0].0), bits(&blocks[1].0), "round {round}");
                assert_eq!(bits(&states[0].0), bits(&states[1].0), "round {round}");
            }
        }
        let [b0, b1, b2, a1, a2] = [0.2, 0.3, 0.2, -0.9, 0.4];
        let mut best = [f64::MAX; 2];
        for _ in 0..30 {
            for (f, best) in [title, ours].iter().zip(&mut best) {
                let (mut block, mut state) = (Aligned(std::array::from_fn::<f32, 256, _>(|_| dice.next())), Aligned([0.0; 4]));
                let from = std::time::Instant::now();
                for _ in 0..5000 {
                    // SAFETY: as above.
                    unsafe { f(&mut block.0, b0, b1, b2, a1, a2, &mut state.0) };
                }
                *best = best.min(from.elapsed().as_secs_f64() * 1e9 / 5000.0);
            }
        }
        println!("a block of 256 samples: the title's {:.0} ns, ours {:.0} ns", best[0], best[1]);
    }
}
