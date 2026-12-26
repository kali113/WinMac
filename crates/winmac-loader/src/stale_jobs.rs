//! `WINMAC_STALE_JOB_GUARD=1` (off by default): a guard in the title's job worker, for the supported build only, after an
//! idea from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! The worker takes the lock of the object a job is about, calls the object's method through its table and gives the lock
//! back. An object destroyed while its job was queued has had its memory used again: its table is no table any more, and
//! the call ends the run (0xC0000005 at `title+0x27EFBE`).
//!
//! The call that takes the lock goes through a stub ([`guard`]). An object whose table lies in the title's constant data,
//! where all its classes have theirs, has its lock taken as before. For any other the worker goes on behind the place
//! where it gives the lock back, as after a job that is done: the lock is as little one as the table.
//!
//! An object destroyed after that look is not noticed. The stub is x86-64 code made here, so that it also runs under
//! native ARM64 Wine, where only the title's side is x86-64.

use std::sync::atomic::{AtomicU64, Ordering};

const SWITCH: &str = "WINMAC_STALE_JOB_GUARD";

/// From the lock's argument to behind the unlock: mov rcx, r13 (the lock, +10h of the object in r15); call the lock;
/// cmp dword [r15+0Ch], 3; je the unlock; mov rax, [r15]; mov rcx, r15; call [rax+8]; mov rcx, r13; call the unlock.
const SITE: usize = 0x27_EFA9;
const CODE: [u8; 32] = [
    0x4C, 0x89, 0xE9, 0xE8, 0x8F, 0x5B, 0xD8, 0xFF, 0x41, 0x83, 0x7F, 0x0C, 0x03, 0x74, 0x09, 0x49, 0x8B, 0x07, 0x4C, 0x89,
    0xF9, 0xFF, 0x50, 0x08, 0x4C, 0x89, 0xE9, 0xE8, 0xE7, 0xEA, 0xB1, 0x04,
];
/// The call of the lock in it.
const CALL_AT: usize = 3;
/// `lock(object + 10h)` and its first bytes.
const LOCK: usize = 0x4B40;
const LOCK_ENTRY: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53];

/// The stub, called in place of the lock with its argument in rcx. RAX, RDX and the flags apart, the lock function finds
/// every register and the stack as from the title. `tables`: where a class's table lies, `lock` the title's function,
/// `behind` where the worker goes on without the lock, `said` a function of (lock, table).
fn guard(tables: std::ops::Range<usize>, lock: usize, behind: usize, said: usize) -> Vec<u8> {
    let mut code = vec![0x48, 0x8B, 0x51, 0xF0]; // mov rdx, [rcx-10h]
    let imm = |code: &mut Vec<u8>, value: usize| {
        code.extend([0x48, 0xB8]); // mov rax, value
        code.extend((value as u64).to_le_bytes());
    };
    imm(&mut code, tables.start.wrapping_neg());
    code.extend([0x48, 0x01, 0xD0]); // add rax, rdx: how far into the constant data
    code.extend([0x48, 0x3D]); // cmp rax, its length
    code.extend((tables.len().min(i32::MAX as usize) as u32).to_le_bytes());
    code.extend([0x73, 0x0C]); // jae past the next two
    imm(&mut code, lock);
    code.extend([0xFF, 0xE0]); // jmp rax
    code.extend([0x48, 0x83, 0xEC, 0x28]); // sub rsp, 28h
    imm(&mut code, said);
    code.extend([0xFF, 0xD0]); // call rax
    code.extend([0x48, 0x83, 0xC4, 0x30]); // add rsp, 30h: the frame, and the return address nothing returns to
    imm(&mut code, behind);
    code.extend([0xFF, 0xE0]); // jmp rax
    code
}

/// A job was left out: its object's lock is at `lock`, what stands where the object had its table is `table`.
extern "system" fn left_out(lock: usize, table: u64) {
    static LEFT_OUT: AtomicU64 = AtomicU64::new(0);
    let n = LEFT_OUT.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::warn!(
            so_far = n,
            object = format_args!("{:#x}", lock.wrapping_sub(0x10)),
            table = format_args!("{table:#x}"),
            "stale jobs: a job whose object is gone was left out"
        );
    }
}

fn wanted(value: Option<&str>) -> bool {
    matches!(value.map(str::trim), Some("1" | "on" | "true" | "yes"))
}

/// Offset and bytes of the constant data among the image's `sections`, given by name, offset and bytes.
pub fn constant_data<'a>(sections: impl IntoIterator<Item = (&'a str, u32, u32)>) -> Option<(usize, usize)> {
    let (_, rva, len) = sections.into_iter().find(|&(name, _, len)| name == ".rdata" && len != 0)?;
    Some((rva as usize, len as usize))
}

/// Places the guard in the image at `base`, whose constant data is `tables` ([`constant_data`]); nothing without the
/// switch or where the code is another.
///
/// # Safety
/// The image is mapped at `base`, stays so, and no title thread runs yet.
pub unsafe fn install(base: usize, tables: Option<(usize, usize)>) {
    if !wanted(std::env::var(SWITCH).ok().as_deref()) {
        return;
    }
    // SAFETY: the caller's promise.
    match unsafe { place(base, tables) } {
        Ok(()) => println!("stale jobs     guarded (a job whose object is gone is left out)"),
        Err(why) => println!("stale jobs     left out: {why}"),
    }
}

/// # Safety
/// As [`install`].
unsafe fn place(base: usize, tables: Option<(usize, usize)>) -> Result<(), String> {
    let (start, len) = tables.ok_or("the image names no constant data")?;
    for (rva, code) in [(SITE, &CODE[..]), (LOCK, &LOCK_ENTRY)] {
        // SAFETY: by contract, code of the image.
        if unsafe { std::slice::from_raw_parts((base + rva) as *const u8, code.len()) } != code {
            return Err(format!("the code at title+{rva:#x} is not as expected"));
        }
    }
    let tables = base + start..base + start + len;
    let stub = guard(tables, base + LOCK, base + SITE + CODE.len(), left_out as *const () as usize);
    // Never freed: the title's worker runs it for as long as the process lives.
    let page = crate::tls::near_image(base + SITE, 0, stub.len()).map_err(|e| format!("no room for the guard: {e:#}"))?;
    // SAFETY: a fresh page of ours, longer than the stub; then a direct call, compared above, whose target makes the call
    // or goes on where the worker holds no lock and has the same stack.
    unsafe {
        use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READ, VirtualProtect};
        std::ptr::copy_nonoverlapping(stub.as_ptr(), page as *mut u8, stub.len());
        let mut was = 0;
        if VirtualProtect(page as _, stub.len(), PAGE_EXECUTE_READ, &mut was) == 0 {
            return Err("the guard's page cannot be made executable".to_owned());
        }
        let call = CODE[CALL_AT..CALL_AT + 5].try_into().expect("five bytes");
        crate::detour::call_site(base + SITE + CALL_AT, call, page as usize).map_err(|e| e.to_string())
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

    /// The lock's call names the lock function, the skip of an object in state 3 ends at the unlock, and the unlock's
    /// call is the last of the code.
    #[test]
    fn the_table_is_what_the_titles_code_says() {
        assert_eq!(CODE[CALL_AT], 0xE8);
        let to = i32::from_le_bytes(CODE[CALL_AT + 1..CALL_AT + 5].try_into().unwrap());
        assert_eq!((SITE + CALL_AT + 5).wrapping_add_signed(to as isize), LOCK);
        let skip = CODE.windows(2).position(|w| w == [0x74, 0x09]).unwrap();
        assert_eq!(CODE[skip + 2 + 9..][..3], CODE[..3]);
        assert_eq!(CODE[skip + 2 + 9 + 3], 0xE8);
        assert_eq!(skip + 2 + 9 + 3 + 5, CODE.len());
    }

    #[test]
    fn the_constant_data_is_found_by_its_name() {
        let sections = [(".text", 0x1000, 0x50), (".rdata", 0x6000, 0x800), (".data", 0x7000, 9)];
        assert_eq!(constant_data(sections), Some((0x6000, 0x800)));
        assert_eq!(constant_data([(".text", 0x1000, 0x50), (".rdata", 0x6000, 0)]), None);
    }

    /// The title's own 32 bytes at their place in a stand-in image, with a lock, an unlock and a method that count. A live
    /// object runs as before; one without a table is left out, and neither its lock nor its method is touched.
    #[test]
    fn only_an_object_with_a_table_runs() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_NOACCESS, VirtualAlloc,
        };
        const UNLOCK: usize = SITE + 32 + 0x4B1_EAE7;
        const DATA: usize = 0x50_0000;
        const METHOD: usize = 0x51_0000;
        // push r13 ; push r15 ; sub rsp, 28h ; mov r15, rcx ; lea r13, [rcx+10h]
        const BEFORE: [u8; 15] =
            [0x41, 0x55, 0x41, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x49, 0x89, 0xCF, 0x4C, 0x8D, 0x69, 0x10];
        // add rsp, 28h ; mov rax, r15 ; pop r15 ; pop r13 ; ret
        const AFTER: [u8; 12] = [0x48, 0x83, 0xC4, 0x28, 0x4C, 0x89, 0xF8, 0x41, 0x5F, 0x41, 0x5D, 0xC3];
        // push the lock's eight bytes back off: its entry, then pops, inc dword [rcx], ret
        let lock = [
            &LOCK_ENTRY[..],
            &[0x5B, 0x5D, 0x5F, 0x5E, 0x41, 0x5E, 0x41, 0x5F, 0xFF, 0x01, 0xC3],
        ]
        .concat();
        // inc dword [rcx+4] ; ret, of the lock ; inc dword [rcx+18h] ; ret, of the object
        let (unlock, method) = ([0xFF, 0x41, 0x04, 0xC3], [0xFF, 0x41, 0x18, 0xC3]);
        // SAFETY: address space of the test's own, never freed, and code and data placed in it.
        unsafe {
            let base = VirtualAlloc(std::ptr::null(), 0x4E0_0000, MEM_RESERVE, PAGE_NOACCESS) as usize;
            assert_ne!(base, 0, "no address space");
            let put = |at: usize, code: &[u8]| {
                let page = (base + at) & !0xFFFF;
                assert!(!VirtualAlloc(page as _, 0x1_0000, MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
                std::ptr::copy_nonoverlapping(code.as_ptr(), (base + at) as *mut u8, code.len());
            };
            put(LOCK, &lock);
            put(UNLOCK, &unlock);
            put(METHOD, &method);
            put(DATA, &[0; 0x100]);
            let table = base + DATA + 0x40;
            ((table + 8) as *mut usize).write(base + METHOD);
            put(SITE - BEFORE.len(), &[&BEFORE[..], &CODE, &AFTER].concat());

            // Table, state, the lock's two counts, the method's.
            let run = |table: usize, state: u64| {
                let mut object = [table as u64, state << 32, 0, 0u64];
                let worker: extern "system" fn(*mut u64) -> usize = std::mem::transmute(base + SITE - BEFORE.len());
                let at = object.as_mut_ptr();
                assert_eq!(worker(at), at as usize, "the title's registers and stack");
                (object[2] as u32, (object[2] >> 32) as u32, object[3] as u32)
            };
            assert_eq!((run(table, 0), run(table, 3)), ((1, 1, 1), (1, 1, 0)), "the title's own code");

            assert!(place(base, None).is_err());
            assert!(place(base + 1, Some((DATA, 0x100))).is_err_and(|why| why.contains("not as expected")));
            place(base, Some((DATA, 0x100))).unwrap();
            assert_eq!((run(table, 0), run(table, 3)), ((1, 1, 1), (1, 1, 0)), "a live object");
            for gone in [0, 0xFFFF_FFFF_0000_0000, base + DATA - 8, base + DATA + 0x100, base + METHOD] {
                assert_eq!(run(gone, 0), (0, 0, 0), "{gone:#x}");
            }
        }
    }
}
