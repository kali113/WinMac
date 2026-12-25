//! `WINMAC_FAR_SHADOW_CULL=<n>` (off unless set): fewer small things drawn into the sun's two farthest shadow maps.
//!
//! The title draws the scene once more for each of the sun's shadow maps and leaves out what is too small in one: it
//! compares a thing's squared size on that map with a limit, one for the third map and one for the fourth, which it
//! writes into its shadow record once a frame. With the switch the third limit is `n` times the title's and the fourth
//! `2n` times. The limits are of squared sizes, so with `n` 48 a thing must be about 7 times as large as the title
//! asks to throw a shadow in the third map, and about 10 times in the fourth. The shadows near the player, in the
//! first two maps, stay as they are.
//!
//! The title asks a small function whether the sun's shadows are off (`mode` 1 or 2) right after it wrote the limits.
//! That one call goes through a stub of ours, which gives the same answer. The call and the function are compared
//! byte for byte first; nothing is written where one differs.
//!
//! Ported from earlier GPL-3.0-or-later projects (see NOTICE).

/// The title's call, with the shadow record in `rsi` and the number of shadow maps at `[rsp + 0xE0]`.
#[cfg(windows)]
const CALL: usize = 0x97_F542;
#[cfg(windows)]
const CALL_CODE: [u8; 5] = [0xE8, 0x39, 0x0D, 0xA5, 0x04];
/// What it calls: `mode == 1 || mode == 2`, whole (dec ecx; cmp ecx, 2; setb al; ret).
#[cfg(windows)]
const SHADOWS_OFF: usize = CALL + 5 + 0x4A5_0D39;
#[cfg(windows)]
const SHADOWS_OFF_CODE: [u8; 9] = [0xFF, 0xC9, 0x83, 0xF9, 0x02, 0x0F, 0x92, 0xC0, 0xC3];
/// The limits of the third and the fourth map in the record (`f32`, squared sizes).
#[cfg(windows)]
const LIMITS: usize = 0x2EB0;

/// The switch's value: 1 to 100, else the switch is off.
fn factor(value: Option<&str>) -> Option<f32> {
    value?.trim().parse::<f32>().ok().filter(|n| (1.0..=100.0).contains(n) && *n != 1.0)
}

/// The limits for the third and the fourth map. A limit that is no positive number is the title's own business.
#[cfg(any(windows, test))]
fn raised([third, fourth]: [f32; 2], n: f32) -> [f32; 2] {
    let times = |limit: f32, by: f32| if limit.is_finite() && limit > 0.0 { limit * by } else { limit };
    [times(third, n), times(fourth, 2.0 * n)]
}

/// Puts the switch in the image at `base` where `WINMAC_FAR_SHADOW_CULL` asks for it and the bytes match.
///
/// # Safety
/// `base` is the mapped title image of `size` bytes; no title thread runs yet.
#[cfg(windows)]
pub unsafe fn install(base: usize, size: usize) {
    let asked = std::env::var("WINMAC_FAR_SHADOW_CULL").ok();
    let Some(n) = factor(asked.as_deref()) else {
        if asked.is_some_and(|v| !matches!(v.trim(), "" | "0" | "1")) {
            println!("far shadows    WINMAC_FAR_SHADOW_CULL is not a number from 1 to 100: left as the title has them");
        }
        return;
    };
    // SAFETY: the caller's promise.
    match unsafe { site::place(base, size, n) } {
        Ok(()) => println!("far shadows    small things left out of the two farthest maps (WINMAC_FAR_SHADOW_CULL={n})"),
        Err(why) => println!("far shadows    left as the title has them: {why}"),
    }
}

#[cfg(windows)]
mod site {
    use super::{CALL, CALL_CODE, LIMITS, SHADOWS_OFF, SHADOWS_OFF_CODE, raised};
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

    static FACTOR: AtomicU32 = AtomicU32::new(0);

    /// The title's question, with the record and the number of maps the stub adds.
    unsafe extern "system" fn shadows_off(mode: u32, record: *mut u8, maps: *const i32) -> u8 {
        let off = mode == 1 || mode == 2;
        // SAFETY: the title's own record and stack slot at this call, both live through it.
        unsafe {
            if !off && matches!(*maps, 3 | 4) {
                let limits = record.add(LIMITS).cast::<[f32; 2]>();
                limits.write_unaligned(raised(limits.read_unaligned(), f32::from_bits(FACTOR.load(Relaxed))));
            }
        }
        u8::from(off)
    }

    /// `mov rdx, rsi; lea r8, [rsp + 0xE8]; jmp [rip]`: entered by a call, so the slot is 8 further up.
    fn stub(to: usize) -> Vec<u8> {
        let mut code = vec![0x48, 0x89, 0xF2, 0x4C, 0x8D, 0x84, 0x24, 0xE8, 0, 0, 0, 0xFF, 0x25, 0, 0, 0, 0];
        code.extend((to as u64).to_le_bytes());
        code
    }

    /// # Safety
    /// As [`super::install`].
    pub(super) unsafe fn place(base: usize, size: usize, n: f32) -> Result<(), String> {
        // SAFETY: only read inside the mapped image (`size`).
        let is = |at: usize, code: &[u8]| at + code.len() <= size
            && unsafe { std::slice::from_raw_parts((base + at) as *const u8, code.len()) } == code;
        if !is(CALL, &CALL_CODE) || !is(SHADOWS_OFF, &SHADOWS_OFF_CODE) {
            return Err("its code is not the one expected".to_owned());
        }
        FACTOR.store(n.to_bits(), Relaxed);
        // SAFETY: a call whose bytes were compared above; the stub answers as the function it called and, as that
        // function may, changes no register but the volatile ones.
        unsafe { winmac_loader::call_stub(base + CALL, &CALL_CODE, &stub(shadows_off as *const () as usize)) }
            .map_err(|e| e.to_string())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn VirtualAlloc(at: *const core::ffi::c_void, size: usize, kind: u32, protect: u32) -> *mut core::ffi::c_void;
        }
        const RESERVE_AND_COMMIT: u32 = 0x3000;
        const PAGE_EXECUTE_READWRITE: u32 = 0x40;

        /// `ask(record, mode, maps)`: what stands around the call in the title. `rsi` is the record, the number of
        /// maps lies at `[rsp + 0xE0]`; returns the answer.
        type Ask = unsafe extern "system" fn(*mut u8, u32, i32) -> u8;

        fn image() -> (usize, usize) {
            let size = SHADOWS_OFF + 0x1000;
            // SAFETY: a fresh mapping of ours.
            let base = unsafe { VirtualAlloc(std::ptr::null(), size, RESERVE_AND_COMMIT, PAGE_EXECUTE_READWRITE) } as usize;
            assert_ne!(base, 0);
            let mut around = vec![0x56, 0x48, 0x81, 0xEC, 0x00, 0x01, 0, 0]; // push rsi; sub rsp, 0x100
            around.extend([0x48, 0x89, 0xCE]); // mov rsi, rcx
            around.extend([0x44, 0x89, 0x84, 0x24, 0xE0, 0, 0, 0]); // mov [rsp + 0xE0], r8d
            around.extend([0x89, 0xD1]); // mov ecx, edx
            let start = CALL - around.len();
            around.extend(CALL_CODE);
            around.extend([0x48, 0x81, 0xC4, 0x00, 0x01, 0, 0, 0x5E, 0xC3]); // add rsp, 0x100; pop rsi; ret
            for (at, code) in [(start, &around[..]), (SHADOWS_OFF, &SHADOWS_OFF_CODE[..])] {
                // SAFETY: inside our mapping.
                unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), (base + at) as *mut u8, code.len()) };
            }
            (base, start)
        }

        #[test]
        fn the_call_answers_as_before_and_raises_the_two_limits() {
            let (base, start) = image();
            // SAFETY: the code written above, of this signature.
            let ask = unsafe { std::mem::transmute::<usize, Ask>(base + start) };
            let mut record = vec![0u8; LIMITS + 64];
            let mut run = |mode: u32, maps: i32| {
                record.fill(0xA5);
                record[LIMITS..LIMITS + 8].copy_from_slice(&[2.0f32, 3.0].map(f32::to_le_bytes).concat());
                // SAFETY: a record as large as the code reads.
                let answer = unsafe { ask(record.as_mut_ptr(), mode, maps) };
                let at = |i: usize| f32::from_le_bytes(record[i..i + 4].try_into().unwrap());
                assert!(record[..LIMITS].iter().chain(&record[LIMITS + 8..]).all(|&b| b == 0xA5));
                (answer, at(LIMITS), at(LIMITS + 4))
            };
            let before: Vec<_> = (0..5).map(|mode| run(mode, 4).0).collect();
            assert_eq!(before, [0, 1, 1, 0, 0]);
            assert_eq!(run(0, 4), (0, 2.0, 3.0));
            // SAFETY: our mapping, nothing runs in it now.
            unsafe { place(base, SHADOWS_OFF + 0x1000, 48.0) }.unwrap();
            for (mode, was) in before.into_iter().enumerate() {
                let limits = if was == 0 { (0, 96.0, 288.0) } else { (1, 2.0, 3.0) };
                assert_eq!(run(mode as u32, 4), limits, "mode {mode}");
            }
            assert_eq!(run(0, 3), (0, 96.0, 288.0));
            assert_eq!(run(0, 2), (0, 2.0, 3.0));
        }

        #[test]
        fn another_build_is_left_alone() {
            let (base, _) = image();
            // SAFETY: our mapping.
            unsafe { *((base + SHADOWS_OFF + 4) as *mut u8) = 3 };
            // SAFETY: as above.
            assert!(unsafe { place(base, SHADOWS_OFF + 0x1000, 48.0) }.is_err());
            // SAFETY: as above.
            assert_eq!(unsafe { std::slice::from_raw_parts((base + CALL) as *const u8, 5) }, CALL_CODE);
            // SAFETY: too small an image is never read.
            assert!(unsafe { place(base, CALL, 48.0) }.is_err());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_number_in_range_turns_it_on() {
        assert_eq!([None, Some(""), Some("0"), Some("1"), Some("101"), Some("-4"), Some("NaN"), Some("on")].map(factor), [None; 8]);
        assert_eq!((factor(Some(" 48 ")), factor(Some("1.5")), factor(Some("100"))), (Some(48.0), Some(1.5), Some(100.0)));
    }

    #[test]
    fn the_fourth_map_loses_twice_as_much() {
        assert_eq!(raised([0.5, 0.25], 4.0), [2.0, 2.0]);
        let odd = raised([0.0, f32::INFINITY], 4.0);
        assert_eq!(odd, [0.0, f32::INFINITY]);
        assert!(raised([f32::NAN, -1.0], 4.0)[0].is_nan());
    }
}
