//! The console's built-in fractional constants (operand codes 240 to 248: 0.5, 1.0, 2.0, 4.0, their negatives and
//! 1/2pi) as sources of `v_pack_b32_f16` and of `v_fma_mix_f32`, `v_fma_mixlo_f16` and `v_fma_mixhi_f16`.
//!
//! A built-in constant has the type of the source it stands in: 1.0 is 0x3C00 in the low half of a 16-bit source and
//! 0x3F800000 in a 32-bit one. So a program with the constant must translate to the very bytes of the same program
//! with that number written out as a literal, whose bits no rule touches. That needs no GPU; `semantics_tests` runs
//! the same instructions on one.

use super::fast_math_tests::lowered;
use super::f16_host_tests::rne16;
use super::lower::Mac;
use crate::{gfx10, resource};

const CODES: std::ops::RangeInclusive<u32> = 240..=248;
/// The source code that says a literal follows.
const LITERAL: u32 = 255;
const V1: u32 = 257;
const V2: u32 = 258;

/// VOP3 (the VOP3P forms too): the opcode with its modifier bits, `v0`, three sources and the second word's upper
/// modifier bits.
fn vop3(head: u32, src: [u32; 3], tail: u32) -> Vec<u32> {
    vec![head, src[0] | src[1] << 9 | src[2] << 18 | tail]
}

/// `v_pack_b32_f16 v0`, with op_sel for its two sources.
fn pack(a: u32, b: u32, opsel: u32) -> Vec<u32> {
    vop3(0xD711_0000 | opsel << 11, [a, b, 0], 0)
}

/// `v_fma_mix*` (`op` 0x20 to 0x22) into `v0`, the sources in `half` 16-bit ones (op_sel_hi).
fn mix(op: u32, src: [u32; 3], half: u32) -> Vec<u32> {
    vop3(0xCC00_0000 | op << 16 | (half >> 2) << 14, src, (half & 3) << 27)
}

/// The 32-bit number of the built-in constant `code`.
fn full(code: u32) -> u32 {
    resource::inline(code as u8).expect("a built-in constant")
}

/// Its 16-bit number: the 32-bit one rounded to nearest even.
fn half(code: u32) -> u32 {
    rne16(f32::from_bits(full(code))).into()
}

fn text(words: &[u32]) -> String {
    let code: Vec<u8> = words.iter().chain(&[0xBF81_0000]).flat_map(|w| w.to_le_bytes()).collect();
    gfx10::decode(&code).expect("decodes")[0].text(true)
}

/// Whether the program with the constant `code` where `form` puts its argument is, byte for byte, the one with the
/// literal `value` there.
fn reads_as(form: &dyn Fn(u32) -> Vec<u32>, code: u32, value: u32, mac: Mac) -> bool {
    let mut literal = form(LITERAL);
    literal.push(value);
    lowered(&form(code), mac).dxil == lowered(&literal, mac).dxil
}

type Form = Box<dyn Fn(u32) -> Vec<u32>>;

/// Instructions with a constant in a 16-bit source, and with one in a 32-bit source.
fn forms() -> (Vec<Form>, Vec<Form>) {
    let mut halves: Vec<Form> = vec![
        Box::new(|k| pack(k, V2, 0)),
        Box::new(|k| pack(V1, k, 0)),
        Box::new(|k| pack(k, k, 0)),
    ];
    let mut fulls: Vec<Form> = Vec::new();
    for op in 0x20..=0x22 {
        // The third source alone, the first two (1.0 * 1.0 + c), and all three.
        halves.push(Box::new(move |k| mix(op, [V1, V2, k], 4)));
        halves.push(Box::new(move |k| mix(op, [k, k, V1], 3)));
        halves.push(Box::new(move |k| mix(op, [V1, k, V2], 7)));
        // 32-bit sources, alone and beside 16-bit registers.
        fulls.push(Box::new(move |k| mix(op, [V1, V2, k], 0)));
        fulls.push(Box::new(move |k| mix(op, [V1, k, V2], 5)));
    }
    (halves, fulls)
}

/// The switch on, alone and beside the 16-bit switches the launchers set.
fn typed() -> [Mac; 2] {
    [Mac::default(), launcher()].map(|mac| Mac { f16_const: true, ..mac })
}

fn launcher() -> Mac {
    Mac {
        f16_host: true,
        f16_lean: true,
        native_f16: true,
        fast_math: true,
        dxil_fast_math: true,
        ..Mac::default()
    }
}

/// [`reads_as`] with every one of `macs`.
fn always(form: &dyn Fn(u32) -> Vec<u32>, code: u32, value: u32, macs: [Mac; 2]) -> bool {
    macs.into_iter().all(|mac| reads_as(form, code, value, mac))
}

#[test]
fn the_test_programs_are_what_their_comments_say() {
    assert_eq!(text(&pack(V1, 242, 0)), "v_pack_b32_f16 v0, v1, 1.0");
    assert_eq!([half(240), half(242), half(247), half(248)], [0x3800, 0x3C00, 0xC400, 0x3118]);
    for (op, name) in [(0x20, "v_fma_mix_f32"), (0x21, "v_fma_mixlo_f16"), (0x22, "v_fma_mixhi_f16")] {
        assert!(text(&mix(op, [V1, V2, 242], 4)).starts_with(name));
    }
}

#[test]
fn a_built_in_constant_of_a_16_bit_source_is_the_16_bit_number() {
    let wrong: Vec<String> = forms()
        .0
        .iter()
        .flat_map(|form| CODES.filter(|&k| !always(form, k, half(k), typed())).map(|k| text(&form(k))))
        .collect();
    assert!(wrong.is_empty(), "{} constants read as something else:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn a_built_in_constant_of_a_32_bit_source_is_the_32_bit_number() {
    for form in forms().1 {
        for k in CODES {
            assert!(always(&form, k, full(k), typed()), "{}", text(&form(k)));
        }
    }
}

/// Off, every constant is the 32-bit number, as before the switch, whatever the source.
#[test]
fn without_the_switch_the_constants_are_as_they_were() {
    let (halves, fulls) = forms();
    for form in halves.iter().chain(&fulls) {
        for k in CODES {
            assert!(always(form, k, full(k), [Mac::default(), launcher()]), "{}", text(&form(k)));
        }
    }
}

/// The constant is in the low half and the upper one, which op_sel can name, is 0: as `half_src` has it for the other
/// 16-bit instructions.
#[test]
fn the_upper_half_of_a_built_in_constant_is_zero() {
    for k in CODES {
        assert_eq!(half(k) >> 16, 0);
        assert!(always(&|k| pack(V1, k, 2), k, half(k), typed()), "{}", text(&pack(V1, k, 2)));
    }
}

/// Registers and built-in integers mean the same in a source of either size, so the switch leaves them.
#[test]
fn the_switch_leaves_registers_and_integers_alone() {
    for form in forms().0 {
        for k in [V1, V2, 128, 129, 192, 193, 208] {
            let program = form(k);
            for (on, off) in typed().into_iter().zip([Mac::default(), launcher()]) {
                assert_eq!(lowered(&program, on).dxil, lowered(&program, off).dxil, "{}", text(&program));
            }
        }
    }
}
