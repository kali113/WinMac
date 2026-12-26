use super::*;
use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, Mnemonic, Register};
use std::sync::Mutex;
use std::sync::atomic::AtomicU32;
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};

fn decoded(code: &[u8], at: usize) -> Vec<Instruction> {
    let all: Vec<_> = Decoder::with_ip(64, code, at as u64, DecoderOptions::NONE).into_iter().collect();
    assert!(all.iter().all(|i| !i.is_invalid()), "{code:02x?}");
    assert_eq!(all.iter().map(Instruction::len).sum::<usize>(), code.len());
    all
}

fn executable(code: &[u8]) -> usize {
    // SAFETY: a fresh allocation, written before anything runs it.
    unsafe {
        let at = VirtualAlloc(std::ptr::null(), code.len().max(0x1000), MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE).cast::<u8>();
        assert!(!at.is_null());
        std::ptr::copy_nonoverlapping(code.as_ptr(), at, code.len());
        at as usize
    }
}

/// The registers by number (RSP left out) and the flags after them.
type Registers = [u64; 17];

/// `code` between a load of every register but RSP and the flags from its argument, and a store of them back.
fn framed(code: &[u8]) -> extern "system" fn(*mut Registers) {
    let mut all = vec![0x53, 0x55, 0x56, 0x57]; // push rbx; push rbp; push rsi; push rdi
    all.extend([0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, 0x51]); // push r12 to r15; push rcx
    all.extend([0xff, 0xb1, 0x80, 0, 0, 0, 0x9d]); // push [rcx+80h]; popfq
    let store = |all: &mut Vec<u8>, op: u8, r: u8, base: u8| {
        all.extend([0x48 | r >> 3 << 2, op, 0x40 | (r & 7) << 3 | base, r * 8]);
    };
    for r in (0..16u8).filter(|&r| r != 4 && r != 1) {
        store(&mut all, 0x8b, r, 1);
    }
    store(&mut all, 0x8b, 1, 1); // rcx last
    all.extend(code);
    // xchg [rsp], rcx keeps the code's RCX on the stack and gives the argument back; pushfq and pops leave flags be.
    all.extend([0x48, 0x87, 0x0c, 0x24, 0x9c]); // xchg [rsp], rcx; pushfq
    for r in (0..16u8).filter(|&r| r != 4 && r != 1) {
        store(&mut all, 0x89, r, 1);
    }
    all.extend([0x8f, 0x81, 0x80, 0, 0, 0]); // pop [rcx+80h]
    all.extend([0x8f, 0x41, 8]); // pop [rcx+8]: the code's RCX
    all.extend([0x41, 0x5f, 0x41, 0x5e, 0x41, 0x5d, 0x41, 0x5c, 0x5f, 0x5e, 0x5d, 0x5b, 0xc3]);
    // SAFETY: a function of one pointer that keeps the registers a caller relies on.
    unsafe { std::mem::transmute(executable(&all)) }
}

#[test]
fn every_counter_becomes_one_locked_add() {
    for (at, hex) in COUNTERS {
        let old = bytes(hex);
        let new = one_add(&old).unwrap_or_else(|| panic!("{at:#x}"));
        assert_eq!(new.len(), old.len(), "{at:#x}");
        let made = decoded(&new, at);
        assert!(made.iter().all(|i| i.flow_control() == FlowControl::Next), "{at:#x}: no branch");
        let locked: Vec<_> = made.iter().filter(|i| i.has_lock_prefix()).collect();
        assert!(matches!(locked[..], [i] if i.mnemonic() == Mnemonic::Xadd), "{at:#x}");
        let was = decoded(&old, at).into_iter().find(Instruction::has_lock_prefix).unwrap();
        let word = |i: &Instruction| (i.memory_base(), i.memory_index(), i.memory_displacement64());
        assert_eq!(word(locked[0]), word(&was), "{at:#x}: the same word");
    }
    assert!(COUNTERS.windows(2).all(|w| w[0].0 + w[0].1.len() / 2 <= w[1].0), "in order, none over another");
}

#[test]
fn what_is_not_the_loop_is_refused() {
    let old = bytes(COUNTERS[0].1);
    assert!(one_add(&old).is_some());
    for at in 0..old.len() {
        // The two bytes of the step below the lowest are zero, and any other value is another step.
        for other in [old[at] ^ 1, old[at] ^ 8, old[at] ^ 0x40] {
            let mut code = old.clone();
            code[at] = other;
            assert!(one_add(&code).is_none(), "byte {at} = {other:#x}");
        }
    }
    assert!(one_add(&old[..old.len() - 1]).is_none() && one_add(&old[1..]).is_none() && one_add(&[]).is_none());
}

#[test]
fn no_ops_are_whole() {
    for len in 0..40 {
        let code = no_ops(len);
        assert_eq!(code.len(), len);
        assert!(decoded(&code, 0).iter().all(|i| i.mnemonic() == Mnemonic::Nop));
    }
}

#[test]
fn an_add_leaves_what_the_loop_leaves() {
    for (at, hex) in COUNTERS {
        let old = bytes(hex);
        let word = decoded(&old, at).into_iter().find(Instruction::has_lock_prefix).unwrap();
        let base = word.memory_base().number();
        let codes = [framed(&old), framed(&one_add(&old).unwrap())];
        for start in [0u32, 1, 0x0400_0000, 0x7fff_ffff, 0x8000_0000, 0xfc00_0000, 0xffff_ffff, 0x1234_5678] {
            for flags in [0x202, 0xad7] {
                let cell = AtomicU32::new(0);
                let after = codes.map(|code| {
                    cell.store(start, Ordering::Relaxed);
                    let mut r: Registers = std::array::from_fn(|i| 0x1111_1111_1111_1111 * (i as u64 % 15 + 1));
                    r[base] = (cell.as_ptr() as u64).wrapping_sub(word.memory_displacement64());
                    r[4] = 0;
                    r[16] = flags;
                    code(&mut r);
                    r[16] &= 0x8d5; // the arithmetic flags
                    (r, cell.load(Ordering::Relaxed))
                });
                assert_eq!(after[0], after[1], "{at:#x} from {start:#x}");
                let step = if hex.contains("00000004") { 0x0400_0000 } else { 0xfc00_0000 };
                assert_eq!(after[1].1, start.wrapping_add(step), "{at:#x}");
                assert_eq!(after[1].0[Register::RAX.number()], u64::from(start), "{at:#x}");
            }
        }
    }
}

#[test]
fn loops_and_adds_count_together_across_threads() {
    let of = |step: &str| bytes(COUNTERS.iter().find(|(_, h)| h.contains(step)).unwrap().1);
    let (up, down) = (of("00000004"), of("000000fc"));
    let word = AtomicU32::new(0x0800_0000);
    std::thread::scope(|s| {
        for code in [&up, &one_add(&up).unwrap(), &down, &one_add(&down).unwrap()] {
            let run = framed(code);
            let base = decoded(code, 0).into_iter().find(Instruction::has_lock_prefix).unwrap().memory_base().number();
            let word = &word;
            s.spawn(move || {
                for _ in 0..20_000 {
                    let mut r: Registers = [0; 17];
                    r[base] = word.as_ptr() as u64;
                    r[16] = 0x202;
                    run(&mut r);
                }
            });
        }
    });
    assert_eq!(word.load(Ordering::Relaxed), 0x0800_0000);
}

#[test]
fn all_counters_are_rewritten_or_none() {
    let mut image = vec![0xccu8; 0x100];
    let (first, second) = (bytes(COUNTERS[0].1), bytes(COUNTERS[1].1));
    image[..first.len()].copy_from_slice(&first);
    image[0x40..0x40 + second.len()].copy_from_slice(&second);
    let sites = [(0, COUNTERS[0].1), (0x40, COUNTERS[1].1)];
    image[0x44] ^= 1;
    let base = executable(&image);
    // SAFETY: the test's own copy; nothing runs it.
    let now = || unsafe { std::slice::from_raw_parts(base as *const u8, image.len()) };
    // SAFETY: as above.
    unsafe {
        assert!(counters(base, &sites).is_err());
        assert_eq!(now(), image, "the first stays when the second is other code");
        *((base + 0x44) as *mut u8) ^= 1;
        counters(base, &sites).unwrap();
        assert_eq!(now()[..first.len()], one_add(&first).unwrap()[..]);
        assert_eq!(now()[0x40..0x40 + second.len()], one_add(&second).unwrap()[..]);
        assert!(counters(base, &sites).is_err(), "once only");
    }
}

/// The values the sweep's call saw. Tests that use it hold [`ONE`].
static SEEN: Mutex<Vec<u64>> = Mutex::new(Vec::new());
static ONE: Mutex<()> = Mutex::new(());

/// Notes the value; one that starts with A names a slot further on, which it fills, as a call of the title's may.
extern "system" fn noted(context: usize, value: u64) {
    SEEN.lock().unwrap().push(value);
    if value >> 60 == 0xa {
        // SAFETY: a slot of the test's context.
        unsafe { ((context + (value & 0xf_ffff) as usize) as *mut u64).write_volatile(value & 0xf_ffff | 0xb << 60) };
    }
}

#[test]
fn the_sweep_calls_and_zeroes_as_the_title_s() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    // The title's function in an image of its own, with the two it calls: nothing first, and `noted`.
    let mut image = vec![0xcc; 0x200];
    let (at, each) = (0x100, 0x190);
    assert_eq!(EACH - SWEEP_AT, each - at);
    image[at..at + SWEEP.len()].copy_from_slice(&SWEEP);
    let calls: Vec<_> = decoded(&SWEEP, SWEEP_AT).into_iter().filter(|i| i.mnemonic() == Mnemonic::Call).collect();
    assert_eq!(calls.iter().map(|i| i.near_branch_target() as usize).collect::<Vec<_>>(), [FIRST, EACH, EACH]);
    // The first call lies far off in the title: here it goes to a `ret` close by.
    let first = at + calls[0].ip() as usize - SWEEP_AT;
    image[first + 1..first + 5].copy_from_slice(&(0x10i32 - (first as i32 + 5)).to_le_bytes());
    image[0x10] = 0xc3;
    image[each..each + 6].copy_from_slice(&[0xff, 0x25, 0, 0, 0, 0]);
    image[each + 6..each + 14].copy_from_slice(&(noted as *const () as u64).to_le_bytes());
    // SAFETY: the title's function, of one pointer.
    let title: extern "system" fn(usize) = unsafe { std::mem::transmute(executable(&image) + at) };

    let slots: Vec<usize> = SLOTS.step_by(8).collect();
    assert_eq!(slots.len(), 2248);
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = move |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    let mut filled_ahead = 0;
    for round in 0..80 {
        let mut context = vec![0x5a5a_5a5a_5a5a_5a5au64; SLOTS.end / 8 + 8];
        for &at in &slots {
            let full = match round {
                0 => false,
                1 => true,
                2 => at == SLOTS.start || at == SLOTS.end - 8,
                _ => random([3, 17, 200, 2000][round % 4]) == 0,
            };
            context[at / 8] = if full { 1 + random(1000) } else { 0 };
        }
        if round > 2 {
            let i = random(slots.len() as u64 - 40) as usize;
            context[slots[i] / 8] = 0xa << 60 | slots[i + 1 + random(30) as usize] as u64;
        }
        let after = [true, false].map(|as_title| {
            let mut context = context.clone();
            SEEN.lock().unwrap().clear();
            let at = context.as_mut_ptr() as usize;
            // SAFETY: the test's context holds the slots.
            if as_title { title(at) } else { unsafe { sweep(at, noted) } }
            (std::mem::take(&mut *SEEN.lock().unwrap()), context)
        });
        assert!(after[0] == after[1], "round {round}");
        assert!(slots.iter().all(|&at| after[1].1[at / 8] == 0), "round {round}");
        filled_ahead += after[1].0.iter().filter(|&&v| v >> 60 == 0xb).count();
    }
    assert!(filled_ahead > 0);
}

#[test]
fn the_ring_s_next_place_is_the_division_s() {
    for (n, (_, division, _)) in RING.into_iter().enumerate() {
        let title = framed(division);
        // The stub with its last jump taken off: what is left runs on into the code after it.
        let mut stub = ring_stub(division, 0x1234_5678_9abc);
        decoded(&stub[..stub.len() - 8], 0);
        assert_eq!(stub[stub.len() - 14..stub.len() - 8], [0xff, 0x25, 0, 0, 0, 0]);
        assert_eq!(stub[stub.len() - 8..], 0x1234_5678_9abcu64.to_le_bytes());
        stub.truncate(stub.len() - 14);
        let ours = framed(&stub);
        let cursor_in = [Register::R8, Register::RCX][n].number();
        for size in [1u64, 2, 3, 7, 0x400, 0x1000, 0xffff, 0x1_0000, 0x7fff_ffff, 0xffff_ffff] {
            for cursor in [0, 1, 2, size.wrapping_sub(2), size.wrapping_sub(1), size, size + 1, 0x1234, 0xffff] {
                let cursor = cursor & 0xffff; // the title reads sixteen bits
                let after = [title, ours].map(|code| {
                    let mut r: Registers = std::array::from_fn(|i| 0x0101_0101_0101_0101 * i as u64);
                    (r[4], r[16]) = (0, 0x202);
                    r[Register::RSI.number()] = 0xdead_0000_0000_0000 | size;
                    r[cursor_in] = cursor;
                    code(&mut r);
                    r[16] = 0; // a division leaves the flags undefined
                    r
                });
                assert_eq!(after[0], after[1], "size {size:#x} cursor {cursor:#x}");
                assert_eq!(after[1][2], (cursor + 1) % size);
            }
        }
    }
}

#[test]
fn the_ring_s_code_is_placed_and_comes_back() {
    // Both places as in the title, each followed by `mov eax, edx; ret`: too short for the whole function, so the
    // stubs go in one at a time here.
    for (_, division, _) in RING {
        let mut code = vec![0x56, 0x89, 0xd6]; // push rsi; mov esi, edx (the size); the cursor is RCX or R8
        code.extend([0x41, 0x89, 0xc8]); // mov r8d, ecx
        let at = code.len();
        code.extend(division);
        code.extend([0x89, 0xd0, 0x5e, 0xc3]); // mov eax, edx; pop rsi; ret
        let base = executable(&code);
        // SAFETY: the test's code, which nothing runs yet; then a function of two numbers.
        let next: extern "system" fn(u32, u32) -> u32 = unsafe {
            jump_stub(base + at, division, &ring_stub(division, base + at + division.len())).unwrap();
            std::mem::transmute(base)
        };
        assert_eq!([next(4, 8), next(6, 8), next(7, 8), next(8, 8), next(12, 8)], [5, 7, 0, 1, 5]);
    }
}

#[test]
fn the_switch_names_one_or_all() {
    assert!(asked("1", "ring") && asked("counter, Sweep", "sweep"));
    assert!(!asked("counter,sweep", "ring") && !asked("0", "ring"));
}
