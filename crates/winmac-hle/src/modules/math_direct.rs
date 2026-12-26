//! macOS port (`WINMAC_MATH_DIRECT=1`; off unless set): the title's `sinf`, `cosf`, `atan2f` and
//! `fmodf` without Wine, with the same results to the bit.
//!
//! The title calls these from its animation and vehicle code all through a frame. Wine's are plain C that
//! finds its way by a row of branches, calls helpers, and passes values through memory to fix their order;
//! its `fmodf` takes one step for every bit between its two numbers. Under Rosetta every call and every
//! branch guessed wrong costs as much as many of the sums themselves.
//!
//! Ours do the same sums in the same order and choose the coefficients by number instead of by branch. What
//! they don't take goes to Wine's function as it came: numbers that are infinite, denormal or none, angles
//! past nine eighths of a circle, results that would be denormal. So the result is Wine's, in the rounding mode threads start with (to nearest).
//!
//! That Wine's functions are the ones these were made after is looked at when the switch is on: each is
//! compared with ours on [`TRIED`] numbers and more round the places where they change their way. One
//! difference and the title keeps Wine's for that function.
//!
//! Only for the title under Rosetta. Under a native ARM64 Wine a call from the title into this library costs
//! more than it saves, and Wine's own functions are native there.
//!
//! `expf` and `exp2f` stay Wine's: written the same way they were no faster.
//!
//! The polynomials are those of Wine's functions, which come from musl: `sinf`, `cosf` and `atan2f` (c) 1993
//! Sun Microsystems, free to use with this notice.
//! The idea comes from earlier GPL-3.0-or-later projects (see NOTICE).

use std::f64::consts::FRAC_PI_2;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};

use crate::{HleExport, HleModule};

/// The switch.
pub(crate) const SWITCH: &str = "WINMAC_MATH_DIRECT";

type One = unsafe extern "C" fn(f32) -> f32;
type Two = unsafe extern "C" fn(f32, f32) -> f32;

const NAMES: [&std::ffi::CStr; 4] = [c"sinf", c"cosf", c"atan2f", c"fmodf"];
const SINF: usize = 0;
const COSF: usize = 1;
const ATAN2F: usize = 2;
const FMODF: usize = 3;

/// Wine's functions, by [`NAMES`]. Set before one of ours is bound.
static HOST: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];

/// Wine's answer, for what ours don't take.
#[cold]
#[inline(never)]
fn host_one(which: usize, x: f32) -> f32 {
    // SAFETY: `find` put a function of this type there before ours were bound or tried.
    unsafe { std::mem::transmute::<usize, One>(HOST[which].load(Relaxed))(x) }
}

#[cold]
#[inline(never)]
fn host_two(which: usize, a: f32, b: f32) -> f32 {
    // SAFETY: as above.
    unsafe { std::mem::transmute::<usize, Two>(HOST[which].load(Relaxed))(a, b) }
}

const SIGN: u32 = 0x8000_0000;

/// The sine's series for an angle within an eighth of a circle, and the cosine's.
const SINE: [f64; 4] = [-1.0 / 6.0, 1.0 / 120.0, -1.0 / 5040.0, 1.0 / 362_880.0];
const COSINE: [f64; 5] = [-0.5, 1.0 / 24.0, -1.0 / 720.0, 1.0 / 40_320.0, -1.0 / 3_628_800.0];
/// Below these (in size) the sine's and the cosine's series stop after their second term.
const SHORT: [f64; 2] = [f64::from_bits(0x3f80_02aa_4000_0000), f64::from_bits(0x3f80_0200_0000_0000)];
/// The eighths of a circle where the next quarter becomes the nearest, as bits: 1/8, 3/8, 5/8, 7/8 and 9/8.
const EIGHTHS: [u32; 5] = [0x3f49_0fda, 0x4016_cbe3, 0x407b_53d1, 0x40af_eddf, 0x40e2_31d5];

/// The sine of `x` plus `quarter` quarters of a circle; `None` for an angle Wine's has to take.
#[inline(always)]
fn sine(x: f32, quarter: u32) -> Option<f32> {
    let bits = x.to_bits();
    let size = bits & !SIGN;
    // From 2^-12 to nine eighths of a circle.
    if size.wrapping_sub(0x3980_0000) > EIGHTHS[4] - 0x3980_0000 {
        return None;
    }
    // The nearest quarter, by its number: no branch to guess wrong.
    let nearest = EIGHTHS[..4].iter().map(|&e| u32::from(size > e)).sum::<u32>();
    const QUARTERS: [f64; 5] = [0.0, FRAC_PI_2, 2.0 * FRAC_PI_2, 3.0 * FRAC_PI_2, 4.0 * FRAC_PI_2];
    let rest = f64::from(f32::from_bits(size)) - QUARTERS[nearest as usize];
    let z = rest * rest;
    // The sine is odd and the cosine even: the angle's sign turns the result for the one only.
    let (at, odd) = (nearest + quarter, if quarter == 0 { bits & SIGN } else { 0 });
    let long = rest.abs() >= SHORT[(at & 1) as usize];
    let value = if at & 1 == 0 {
        if long {
            let (w, s) = (z * z, z * rest);
            rest + s * (SINE[0] + z * SINE[1]) + s * w * (SINE[2] + z * SINE[3])
        } else {
            rest * (1.0 + SINE[0] * z)
        }
    } else if long {
        1.0 + z * (COSINE[0] + z * (COSINE[1] + z * (COSINE[2] + z * (COSINE[3] + z * COSINE[4]))))
    } else {
        1.0 + COSINE[0] * z
    };
    Some(f32::from_bits((value as f32).to_bits() ^ odd ^ (at & 2) << 30))
}

extern "C" fn sinf(x: f32) -> f32 {
    sine(x, 0).unwrap_or_else(|| host_one(SINF, x))
}

extern "C" fn cosf(x: f32) -> f32 {
    sine(x, 1).unwrap_or_else(|| host_one(COSF, x))
}

/// An interval of the arc tangent: t becomes (a t + b) / (c t + d), and `high` + `low` is added again.
struct Interval {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    high: f32,
    low: f32,
}

const fn interval([a, b, c, d]: [f32; 4], high: u32, low: u32) -> Interval {
    Interval { a, b, c, d, high: f32::from_bits(high), low: f32::from_bits(low) }
}

static INTERVALS: [Interval; 4] = [
    interval([2.0, -1.0, 1.0, 2.0], 0x3eed_6338, 0x31ac_3769),
    interval([1.0, -1.0, 1.0, 1.0], 0x3f49_0fda, 0x3322_2168),
    interval([1.0, -1.5, 1.5, 1.0], 0x3f7b_985e, 0x3314_0fb4),
    interval([0.0, -1.0, 1.0, 0.0], 0x3fc9_0fda, 0x33a2_2168),
];
const ARC: [f32; 5] = [
    f32::from_bits(0x3eaa_aaa9),
    f32::from_bits(0xbe4c_ca98),
    f32::from_bits(0x3e11_f50d),
    f32::from_bits(0xbdda_1247),
    f32::from_bits(0x3d7c_ac25),
];

extern "C" fn atan2f(y: f32, x: f32) -> f32 {
    let [up, across] = [y.to_bits() & !SIGN, x.to_bits() & !SIGN];
    // Both between 2^-63 and 2^64, so the quotient below is neither denormal nor infinite.
    let usual = |size: u32| size.wrapping_sub(0x2000_0000) < 0x4000_0000;
    if !usual(up) || !usual(across) {
        return host_two(ATAN2F, y, x);
    }
    let t = f32::from_bits(up) / f32::from_bits(across);
    let size = t.to_bits();
    // From 2^-12 to 2^26: past either end Wine's leaves the series out.
    if size.wrapping_sub(0x3980_0000) >= 0x4c80_0000 - 0x3980_0000 {
        return host_two(ATAN2F, y, x);
    }
    let series = |t: f32| {
        let z = t * t;
        let w = z * z;
        z * (ARC[0] + w * (ARC[2] + w * ARC[4])) + w * (ARC[1] + w * ARC[3])
    };
    let angle = if size < 0x3ee0_0000 {
        t - t * series(t)
    } else {
        let of = usize::from(size >= 0x3f30_0000) + usize::from(size >= 0x3f98_0000) + usize::from(size >= 0x401c_0000);
        let i = &INTERVALS[of];
        let t = (i.a * t + i.b) / (i.c * t + i.d);
        i.high - ((t * series(t) - i.low) - t)
    };
    // Left of the axis it is half a circle less the angle; below it, the other way round.
    let angle = if x.is_sign_negative() {
        std::f32::consts::PI - (angle + f32::from_bits(0x33bb_bd2e))
    } else {
        angle
    };
    f32::from_bits(angle.to_bits() ^ y.to_bits() & SIGN)
}

extern "C" fn fmodf(x: f32, y: f32) -> f32 {
    let [of, by] = [x.to_bits() & !SIGN, y.to_bits() & !SIGN];
    let usual = |size: u32| size.wrapping_sub(0x0080_0000) < 0x7f00_0000;
    if !usual(by) || !(usual(of) || of == 0) {
        return host_two(FMODF, x, y);
    }
    if of < by {
        return x;
    }
    let (a, b) = (f64::from(f32::from_bits(of)), f64::from(f32::from_bits(by)));
    let quotient = a / b;
    // Both have 24 bits, so a quotient below 2^26 that is not whole is further from the next whole number than
    // the division is off, and its whole part times the divisor fits a double: the difference is exact.
    if quotient >= 67_108_864.0 {
        return host_two(FMODF, x, y);
    }
    let rest = (a - f64::from(quotient as u32) * b) as f32;
    if rest != 0.0 && rest < f32::MIN_POSITIVE {
        return host_two(FMODF, x, y);
    }
    f32::from_bits(rest.to_bits() | x.to_bits() & SIGN)
}

/// Ours, by [`NAMES`].
const ONES: [extern "C" fn(f32) -> f32; 2] = [sinf, cosf];
const TWOS: [extern "C" fn(f32, f32) -> f32; 2] = [atan2f, fmodf];

/// The same bits, or no number from both.
fn equal(a: f32, b: f32) -> bool {
    a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan()
}

/// How many numbers each function is tried on at the start, besides the [`EDGES`].
const TRIED: usize = 40_000;

/// Where Wine's functions or ours change their way.
const EDGES: [u32; 21] = [
    0, 0x0080_0000, 0x2000_0000, 0x3980_0000, 0x3c00_1552, 0x3ee0_0000, 0x3f30_0000, 0x3f49_0fda, 0x3f80_0000, 0x3f98_0000,
    0x3fc9_0fda, 0x4016_cbe3, 0x401c_0000, 0x4049_0fda, 0x407b_53d1, 0x40af_eddf, 0x40e2_31d5,
    0x4c80_0000, 0x4dc9_0fdb, 0x6000_0000, 0x7f80_0000,
];

/// The edges and their neighbours with both signs, then `count` numbers: a quarter any bits, the rest of usual sizes.
fn numbers(count: usize) -> impl Iterator<Item = f32> + Clone {
    let edges = EDGES.iter().flat_map(|&e| e.saturating_sub(4)..=e + 4).flat_map(|b| [b, b | SIGN]).map(f32::from_bits);
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    edges.chain((0..count).map(move |i| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let bits = (seed >> 24) as u32;
        let within = (f64::from(bits) / f64::from(SIGN) - 1.0) as f32;
        [f32::from_bits(bits), within, within * 8.0, within * 100.0][i % 4]
    }))
}

/// Pairs of [`numbers`]: every edge with every edge, then neighbours.
fn pairs(count: usize) -> impl Iterator<Item = (f32, f32)> {
    let edges = || EDGES.iter().flat_map(|&b| [b, b | SIGN]).map(f32::from_bits);
    let shifted = numbers(count).skip(1);
    edges().flat_map(move |a| edges().map(move |b| (a, b))).chain(numbers(count).zip(shifted))
}

/// Puts Wine's functions in their places: for each, whether it is there.
fn find() -> [bool; 4] {
    // SAFETY: names of a module and of functions in it; nothing is called.
    let module = unsafe { GetModuleHandleA(c"ucrtbase.dll".as_ptr().cast()) };
    std::array::from_fn(|i| {
        // SAFETY: as above.
        let found = if module.is_null() { None } else { unsafe { GetProcAddress(module, NAMES[i].as_ptr().cast()) } };
        HOST[i].store(found.map_or(0, |f| f as *const () as usize), Relaxed);
        found.is_some()
    })
}

/// Which of the four give what Wine's give, `None` when nobody asked.
fn bound() -> &'static Option<[bool; 4]> {
    static BOUND: OnceLock<Option<[bool; 4]>> = OnceLock::new();
    BOUND.get_or_init(|| {
        if std::env::var(SWITCH).ok().as_deref() != Some("1") {
            return None;
        }
        let there = find();
        let same: [bool; 4] = std::array::from_fn(|i| {
            there[i]
                && match i {
                    0..2 => numbers(TRIED).all(|x| equal(ONES[i](x), host_one(i, x))),
                    _ => pairs(TRIED).all(|(a, b)| equal(TWOS[i - 2](a, b), host_two(i, a, b))),
                }
        });
        for (name, same) in NAMES.iter().zip(same) {
            if !same {
                tracing::warn!("{SWITCH}: Wine's {} is not the one ours was made after, the title keeps it", name.to_string_lossy());
            }
        }
        tracing::info!(bound = same.iter().filter(|&&s| s).count(), "{SWITCH}: the title's sinf, cosf, atan2f and fmodf without Wine");
        Some(same)
    })
}

/// Asked for, and at least one of them is Wine's to the bit.
pub(crate) fn on() -> bool {
    bound().is_some_and(|b| b.contains(&true))
}

pub(crate) fn module() -> HleModule {
    let ours: [usize; 4] =
        std::array::from_fn(|i| if i < 2 { ONES[i] as *const () as usize } else { TWOS[i - 2] as *const () as usize });
    let exports = (0..4)
        .filter(|&i| bound().is_some_and(|b| b[i]))
        .map(|i| HleExport { name: NAMES[i].to_str().unwrap_or_default(), address: ours[i] })
        .collect();
    HleModule { name: "math_direct", dlls: &["api-ms-win-crt-math-*", "ucrtbase.dll"], exports }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two million numbers of each, the edges among them.
    #[test]
    fn every_result_is_wines_to_the_bit() {
        assert_eq!(find(), [true; 4]);
        for (i, ours) in ONES.iter().enumerate() {
            for x in numbers(2_000_000) {
                let (a, b) = (ours(x), host_one(i, x));
                assert!(equal(a, b), "{:?} of {x:?} ({:#010x}): {a:?}, Wine's {b:?}", NAMES[i], x.to_bits());
            }
        }
        for (i, ours) in TWOS.iter().enumerate() {
            for (x, y) in pairs(2_000_000) {
                let (a, b) = (ours(x, y), host_two(2 + i, x, y));
                assert!(equal(a, b), "{:?} of {x:?}, {y:?}: {a:?}, Wine's {b:?}", NAMES[2 + i]);
            }
        }
    }

    /// Every number there is, for the two that take one. About a minute: `--release -- --ignored every_number`.
    #[test]
    #[ignore = "4 billion numbers for each of two functions"]
    fn every_number_there_is() {
        assert_eq!(find(), [true; 4]);
        std::thread::scope(|s| {
            for part in 0..16u32 {
                s.spawn(move || {
                    for bits in (part << 28)..=(part << 28 | 0x0fff_ffff) {
                        let x = f32::from_bits(bits);
                        for (i, ours) in ONES.iter().enumerate() {
                            assert!(equal(ours(x), host_one(i, x)), "{:?} of {bits:#010x}", NAMES[i]);
                        }
                    }
                });
            }
        });
    }

    /// How long a call takes, ours and Wine's: `--release -- --ignored --nocapture time_of`.
    #[test]
    #[ignore = "a measurement"]
    fn time_of_a_call() {
        assert_eq!(find(), [true; 4]);
        let of: Vec<(f32, f32)> = numbers(400_000).skip(1000).filter(|x| x.abs() < 7.0 && x.abs() > 0.001).map(|x| (x, x * 0.37 + 0.6)).collect();
        let time = |f: &dyn Fn(f32, f32) -> f32| {
            let mut best = f64::MAX;
            for _ in 0..20 {
                let began = std::time::Instant::now();
                of.iter().for_each(|&(a, b)| { std::hint::black_box(f(a, b)); });
                best = best.min(began.elapsed().as_nanos() as f64 / of.len() as f64);
            }
            best
        };
        for i in 0..4 {
            let ours = if i < 2 { time(&|a, _| std::hint::black_box(ONES[i])(a)) } else { time(&|a, b| std::hint::black_box(TWOS[i - 2])(a, b)) };
            let wines = if i < 2 { time(&|a, _| host_one(i, a)) } else { time(&|a, b| host_two(i, a, b)) };
            println!("{:?}: ours {ours:.1} ns, Wine's {wines:.1} ns", NAMES[i]);
        }
    }

    #[test]
    fn serves_the_names_the_title_imports() {
        let module = module();
        for dll in ["api-ms-win-crt-math-l1-1-0.dll", "ucrtbase.dll"] {
            assert!(module.serves(dll));
        }
        assert!(!module.serves("api-ms-win-crt-heap-l1-1-0.dll"));
        assert!(module.exports.is_empty(), "nothing is bound unasked");
    }
}
