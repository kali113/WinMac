//! `WINMAC_MIXER_FILTER=1`: the tone filter of the title's mixer, four samples at a time.
//!
//! The mixer runs a second-order filter over the 256-sample blocks of its voices, a few hundred times for every 5.33 ms
//! of sound. The title computes eight samples a step, with a 256-bit matrix that it builds from the five coefficients for
//! each block and keeps in memory. Rosetta runs every 256-bit instruction as two or more, and the permutes that build the
//! matrix as several. In a recording of a busy stretch on a MacBook Air M5 this one function took 14 % of the mixer's
//! core, the most of any in it.
//!
//! The replacement computes four samples a step from the same products, added in the same order, so its samples and its
//! state are the title's bit for bit (`the_titles_own_gives_the_same_samples`).
//!
//! The function is compared whole before anything is written, and nothing is placed on another build.

#[cfg(all(windows, target_arch = "x86_64"))]
use crate::title_code::Whole;

/// `mixer_second_order_filter(block, b0, b1, b2, a1, a2, state)`: push rbp, rsi, rdi, rbx ; sub rsp, 5B8h. It calls
/// nothing.
#[cfg(all(windows, target_arch = "x86_64"))]
const FILTER: Whole = Whole {
    name: "the mixer's second-order filter",
    rva: 0x4DC_D7D0,
    entry: &[0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xB8, 0x05, 0x00, 0x00],
    len: 0x7EF,
    hash: 0xC44E_1451_6829_C7A0,
};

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
    /// The four rows as columns.
    #[target_feature(enable = "avx2,fma")]
    fn turned([a, b, c, d]: [__m128; 4]) -> [__m128; 4] {
        let (ab, cd) = (_mm_unpacklo_ps(a, b), _mm_unpacklo_ps(c, d));
        let (high_ab, high_cd) = (_mm_unpackhi_ps(a, b), _mm_unpackhi_ps(c, d));
        [
            _mm_movelh_ps(ab, cd),
            _mm_movehl_ps(cd, ab),
            _mm_movelh_ps(high_ab, high_cd),
            _mm_movehl_ps(high_cd, high_ab),
        ]
    }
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

/// With `WINMAC_MIXER_FILTER=1`, replaces the function in the image of `size` bytes at `base`.
///
/// # Safety
/// `base` is the mapped title image; no title thread runs yet.
#[cfg(windows)]
pub unsafe fn install(base: usize, size: usize) {
    if std::env::var("WINMAC_MIXER_FILTER").as_deref() != Ok("1") {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    let done = if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
        // SAFETY: the caller's promise; the processor has what `filter` needs.
        unsafe { FILTER.replace(base, size, filter as *const () as usize) }
    } else {
        Err("no AVX2 and FMA here".to_owned())
    };
    #[cfg(not(target_arch = "x86_64"))]
    let done: Result<(), String> = {
        let _ = (base, size);
        Err("only in the x86-64 build".to_owned())
    };
    match done {
        Ok(()) => println!("mixer filter   on (four samples a step)"),
        Err(why) => println!("mixer filter   left out: {why}"),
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
        // SAFETY: the function, compared; it calls nothing.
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
