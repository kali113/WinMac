//! A made-up program for tests of [`Options::first_reads`](super::Options) on a device (`winmac-gpu`,
//! `descriptor/metal.rs`), where the converter's fences are.

use super::bitcode::{Attr, Bin, Cast, Term, V};
use super::shader::{FirstReadsScope, Shader, flags};

/// A compute program of 8 x 8 threads over three float textures, whose unordered views are entries 1 to 3 of the
/// heap. A thread writes its texel's place (x, y, x, y) to the first; reads the second, and writes half of that plus
/// the place back; reads the second again, and writes the sum of both reads to the third. With `first_reads` the first
/// read goes through a read-only view; the read again has to see the write and cannot.
pub fn container(first_reads: bool) -> Vec<u8> {
    let _scope = FirstReadsScope::new(first_reads);
    let mut s = Shader::new(false);
    s.threads = Some([8, 8, 1]);
    s.flags |= flags::TYPED_UAV_LOADS;
    let b = s.entry;
    // A 2D texture of four floats, unordered.
    let props = (2 | 1 << 12, 0x409);
    let [place, own, sums] = [1, 2, 3].map(|entry| {
        let entry = s.m.i32(entry);
        s.heap_handle(b, entry, false, false, props)
    });
    let none = s.m.undef(s.t.i32);
    let at = [0, 1].map(|axis| {
        let axis = s.m.i32(axis);
        s.op(b, "threadId.i32", Attr::ReadNone, s.t.i32, 93, &[axis])
    });
    let [x, y] = at.map(|v| s.m.cast(b, Cast::UiToFp, v, s.t.f32));
    let store = |s: &mut Shader, h: V, v: [V; 4]| {
        let all = s.m.i8(15);
        let args = [h, at[0], at[1], none, v[0], v[1], v[2], v[3], all];
        s.op(b, "textureStore.f32", Attr::NoUnwind, s.t.void, 67, &args);
    };
    let load = |s: &mut Shader, h: V| -> [V; 4] {
        let args = [h, none, at[0], at[1], none, none, none, none];
        let r = s.op(b, "textureLoad.f32", Attr::ReadOnly, s.t.res_ret, 66, &args);
        std::array::from_fn(|c| s.m.extract(b, r, c as u32))
    };
    let here = [x, y, x, y];
    store(&mut s, place, here);
    let old = load(&mut s, own);
    let half = s.m.f32(0.5f32.to_bits());
    let new = std::array::from_fn(|c| {
        let h = s.m.bin(b, Bin::Mul, old[c], half);
        s.m.bin(b, Bin::Add, h, here[c])
    });
    store(&mut s, own, new);
    let again = load(&mut s, own);
    let sum = std::array::from_fn(|c| s.m.bin(b, Bin::Add, old[c], again[c]));
    store(&mut s, sums, sum);
    s.m.terminate(b, Term::Ret);
    s.finish()
}
