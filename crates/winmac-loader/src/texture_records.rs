//! `WINMAC_TEXTURE_ROOM=1` (off by default): more room in the pool of what the title's texture streaming knows of each
//! texture, for the supported build only, ported from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! The title makes the pool once at its start, of 40,000 records. In a long session, or as a mission loads another part
//! of the world, it can run empty, and the title stops itself at the next take (0x80000003 at `title+0x3E425DA`).
//!
//! The one call that makes it is given a larger count. All that hangs on the count is made from it there and right after:
//! the records, the bits of the free ones, and a lookup table 4,096 entries longer. Indices are 16 bits and the highest
//! few are marks, which bounds the count ([`MOST`]).

use crate::callhook::Regs;

const SWITCH: &str = "WINMAC_TEXTURE_ROOM";

/// The one call that makes the pool, `maker(pool, count: u32, size: u32)`, and what it calls.
const MADE: usize = 0x5DC_1061;
const MAKER: usize = 0x5B5_5A90;
/// The most records it is given. An index is 16 bits, 0xFFFE of them marks an empty pool, and the lookup table made
/// after it from the same count has 4,096 entries more.
const MOST: u32 = 60_000;

/// The count the pool is made with where the title asks for `asked`. One that is larger already is the title's own
/// business, and none stays none.
fn room(asked: u32) -> u32 {
    if asked == 0 { 0 } else { asked.max(MOST) }
}

/// Before the maker runs, with its registers: RDX is the count, R8 the size of a record, both u32.
unsafe extern "C" fn making(regs: *mut Regs) {
    // SAFETY: the thunk's saved registers, ours until it goes on.
    let regs = unsafe { &mut *regs };
    let asked = regs.rdx as u32;
    let given = room(asked);
    if given != asked {
        regs.rdx = u64::from(given);
        let more = u64::from(given - asked) * u64::from(regs.r8 as u32);
        tracing::info!(asked, given, more_kb = more >> 10, "texture records: the title's pool is made larger");
    }
}

fn wanted(value: Option<&str>) -> bool {
    matches!(value.map(str::trim), Some("1" | "on" | "true" | "yes"))
}

/// Has the pool made with more room in the image at `base`; nothing without the switch or where the call is another.
///
/// # Safety
/// The image is mapped at `base` and no title thread runs yet.
pub unsafe fn install(base: usize) {
    if !wanted(std::env::var(SWITCH).ok().as_deref()) {
        return;
    }
    // SAFETY: by contract; the call is compared first.
    match unsafe { crate::callhook::redirect_call(base + MADE, base + MAKER, making) } {
        Ok(()) => println!("texture room   on (the streaming keeps records of {MOST} textures)"),
        Err(why) => println!("texture room   left out: {why:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_unless_asked_for() {
        for (value, on) in [(None, false), (Some("0"), false), (Some("1"), true)] {
            assert_eq!(wanted(value), on, "{value:?}");
        }
    }

    #[test]
    fn every_index_of_the_pool_and_of_its_table_stays_under_the_marks() {
        const { assert!(MOST > 40_000 && MOST + 4_096 <= 0xFFFE) };
        // Twice the title's own count would not.
        const { assert!(40_000 * 2 > 0xFFFE) };
    }

    #[test]
    fn a_smaller_count_is_raised_and_no_count_is_lowered() {
        for asked in [1, 40_000, 59_999] {
            assert_eq!(room(asked), 60_000);
        }
        for kept in [0, 60_000, 60_001, u32::MAX] {
            assert_eq!(room(kept), kept);
        }
    }

    /// The registers of the title's call: the count is changed, all of its register, and nothing else.
    #[test]
    fn the_maker_is_given_the_larger_count() {
        let mut regs = Regs { r11: 1, r10: 2, r9: 3, r8: 16, rdx: 0xAB_0000_9C40, rcx: 5, rax: 6, flags: 7, ret: 8 };
        // SAFETY: registers of the test's own.
        unsafe { making(&mut regs) };
        assert_eq!(regs.rdx, 60_000);
        assert_eq!((regs.r11, regs.r10, regs.r9, regs.r8), (1, 2, 3, 16));
        assert_eq!((regs.rcx, regs.rax, regs.flags, regs.ret), (5, 6, 7, 8));
        regs.rdx = 0xAB_0000_EA61;
        // SAFETY: as above.
        unsafe { making(&mut regs) };
        assert_eq!(regs.rdx, 0xAB_0000_EA61);
    }

    /// The call as it stands in the title, in a stand-in image: the maker gets the larger count and the title its result.
    #[test]
    fn the_call_reaches_the_maker_with_more_and_other_code_is_left_alone() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_NOACCESS, VirtualAlloc,
        };
        // sub rsp, 28h ; call the maker ; add rsp, 28h ; ret
        const CALLER: [u8; 14] = [0x48, 0x83, 0xEC, 0x28, 0xE8, 0x2A, 0x4A, 0xD9, 0xFF, 0x48, 0x83, 0xC4, 0x28, 0xC3];
        // lea rax, [rcx+rdx] ; ret
        const MADE_UP: [u8; 5] = [0x48, 0x8D, 0x04, 0x11, 0xC3];
        // SAFETY: address space of the test's own, never freed, and functions placed in it.
        unsafe {
            let base = VirtualAlloc(std::ptr::null(), 0x600_0000, MEM_RESERVE, PAGE_NOACCESS) as usize;
            assert_ne!(base, 0, "no address space");
            for (at, code) in [(MADE - 4, &CALLER[..]), (MAKER, &MADE_UP[..])] {
                let page = (base + at) & !0xFFFF;
                assert!(!VirtualAlloc(page as _, 0x1_0000, MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
                std::ptr::copy_nonoverlapping(code.as_ptr(), (base + at) as *mut u8, code.len());
            }
            let call: extern "system" fn(u64, u64, u64) -> u64 = std::mem::transmute(base + MADE - 4);
            assert_eq!(call(1 << 32, 40_000, 16), (1 << 32) + 40_000);
            assert!(crate::callhook::redirect_call(base + MADE + 5, base + MAKER, making).is_err());
            assert_eq!(call(1 << 32, 40_000, 16), (1 << 32) + 40_000);
            crate::callhook::redirect_call(base + MADE, base + MAKER, making).unwrap();
            assert_eq!(call(1 << 32, 40_000, 16), (1 << 32) + 60_000);
            assert_eq!(call(1 << 32, 0, 16), 1 << 32);
        }
    }
}
