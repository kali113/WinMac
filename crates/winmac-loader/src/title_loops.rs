//! Three loops of the title's code with less work for the processor, for the supported build only, adapted from earlier
//! GPL-3.0-or-later projects (see NOTICE). `WINMAC_TITLE_LOOPS`: `1` all, or a list of `counter,sweep,ring`; unset or
//! `0` none. Each compares the title's bytes first and leaves any other code as it is, and each gives exactly what the
//! title's code gives.
//!
//! - `counter`: 44 places move a count of a graphics context up or down by 0x4000000 with a loop around
//!   `lock cmpxchg`, which goes round again whenever another thread was faster. Each becomes one `lock xadd`.
//! - `sweep` (+0x4da9ec0): the look through 2,248 slots of a context, nearly all empty, tests 16 at a time.
//! - `ring` (+0x55ae4b0): the job ring finds its next place without a division, unless the cursor is past the end.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::detour::{DetourError, detour, jump_stub, patch};

const STEP: [u8; 4] = 0x0400_0000u32.to_le_bytes();
const STEP_BACK: [u8; 4] = (-0x0400_0000i32).to_le_bytes();

/// The counter's loops, all there are in the supported build: where each starts, and its code from the first read of
/// the word (or a no-op after it) to the `jne`. Between the two: `again: lea own, [rcx +- step]; mov eax, ecx;
/// lock cmpxchg [word], own; cmp ecx, eax; mov ecx, eax; jne again`.
const COUNTERS: [(usize, &str); 44] = [
    (0x5_6ab7, "8b4d008d910000000489c8f00fb1550039c189c175ed"),
    (0x5_6add, "8b4d008d91000000fc89c8f00fb1550039c189c175ed"),
    (0x9_3321, "8b0e8d910000000489c8f00fb11639c189c175ee"),
    (0x9_43c4, "418b0f448d810000000489c8f0450fb10739c189c175ec"),
    (0x9_43e8, "418b0f8d91000000fc89c8f0410fb11739c189c175ed"),
    (0xb_fb40, "8b0b8d910000000489c8f00fb11339c189c175ee"),
    (0xb_fb64, "8b0b8d91000000fc89c8f00fb11339c189c175ee"),
    (0xb_fc3d, "8b0b8d910000000489c8f00fb11339c189c175ee"),
    (0xb_fc61, "8b0b8d91000000fc89c8f00fb11339c189c175ee"),
    (0xb_fd14, "8b0b8d910000000489c8f00fb11339c189c175ee"),
    (0xb_fd38, "8b0b8d91000000fc89c8f00fb11339c189c175ee"),
    (0x13_9b59, "8b0f8d91000000fc89c8f00fb11739c189c175ee"),
    (0x13_e39d, "418b0c24448d810000000489c8f0450fb1042439c189c175eb"),
    (0x13_e3c3, "418b0c248d91000000fc89c8f0410fb1142439c189c175ec"),
    (0x14_06ae, "8b0f8d91000000fc89c8f00fb11739c189c175ee"),
    (0x27_47e2, "8b4d008d910000000489c8f00fb1550039c189c175ed"),
    (0x27_4808, "8b4d008d91000000fc89c8f00fb1550039c189c175ed"),
    (0x248_cb24, "418b4d008d910000000489c8f0410fb1550039c189c175ec"),
    (0x248_cb4c, "418b4d008d91000000fc89c8f0410fb1550039c189c175ec"),
    (0x248_cc74, "418b4d008d910000000489c8f0410fb1550039c189c175ec"),
    (0x248_cc9c, "418b4d008d91000000fc89c8f0410fb1550039c189c175ec"),
    (0x248_cd74, "418b0e448d810000000489c8f0450fb10639c189c175ec"),
    (0x248_cd98, "418b0e8d91000000fc89c8f0410fb11639c189c175ed"),
    (0x248_ce92, "8b4d008d910000000489c8f00fb1550039c189c175ed"),
    (0x248_ceb8, "8b4d008d91000000fc89c8f00fb1550039c189c175ed"),
    (0x248_d08f, "418b4d008d910000000489c8f0410fb1550039c189c175ec"),
    (0x248_d0b7, "418b4d008d91000000fc89c8f0410fb1550039c189c175ec"),
    (0x248_d238, "418b0c248d910000000489c8f0410fb1142439c189c175ec"),
    (0x248_d260, "418b0c248d91000000fc89c8f0410fb1142439c189c175ec"),
    (0x248_d3df, "418b4d008d910000000489c8f0410fb1550039c189c175ec"),
    (0x248_d407, "418b4d008d91000000fc89c8f0410fb1550039c189c175ec"),
    (0x248_d588, "418b0c248d910000000489c8f0410fb1142439c189c175ec"),
    (0x248_d5b0, "418b0c248d91000000fc89c8f0410fb1142439c189c175ec"),
    (0x249_0e44, "8b0e8d91000000fc89c8f00fb11639c189c175ee"),
    (0x249_0e9d, "8b0e8d910000000489c8f00fb11639c189c175ee"),
    (0x249_21c7, "8b0e8d910000000489c8f00fb11639c189c175ee"),
    (0x249_21dd, "8b0e8d91000000fc89c8f00fb11639c189c175ee"),
    (0x325_b220, "8b0e488dbba81200008d910000000489c8f00fb11639c189c175ee"),
    (0x4e3_3e94, "418b4d000f1f8400000000008d910000000489c8f0410fb1550039c189c175ec"),
    (0x4e3_3ec4, "418b4d000f1f8400000000008d91000000fc89c8f0410fb1550039c189c175ec"),
    (0x555_e6a1, "418b0e6666662e0f1f8400000000008d910000000489c8f0410fb11639c189c175ed"),
    (0x555_e6d3, "418b0e662e0f1f8400000000008d91000000fc89c8f0410fb11639c189c175ed"),
    (0x555_e87d, "418b0c246666666666662e0f1f8400000000008d910000000489c8f0410fb1142439c189c175ec"),
    (0x555_e8b4, "418b0c240f1f8400000000008d91000000fc89c8f0410fb1142439c189c175ec"),
];

fn bytes(hex: &str) -> Vec<u8> {
    let digit = |d: u8| (d as char).to_digit(16).expect("a hexadecimal digit") as u8;
    hex.as_bytes().chunks(2).map(|d| digit(d[0]) << 4 | digit(d[1])).collect()
}

/// `len` bytes that do nothing, in few instructions.
fn no_ops(mut len: usize) -> Vec<u8> {
    const LONGEST: [u8; 9] = [0x66, 0x0f, 0x1f, 0x84, 0, 0, 0, 0, 0];
    const BY_LENGTH: [&[u8]; 9] = [
        &[],
        &[0x90],
        &[0x66, 0x90],
        &[0x0f, 0x1f, 0x00],
        &[0x0f, 0x1f, 0x40, 0],
        &[0x0f, 0x1f, 0x44, 0, 0],
        &[0x66, 0x0f, 0x1f, 0x44, 0, 0],
        &[0x0f, 0x1f, 0x80, 0, 0, 0, 0],
        &[0x0f, 0x1f, 0x84, 0, 0, 0, 0, 0],
    ];
    let mut out = Vec::with_capacity(len);
    while len >= LONGEST.len() {
        out.extend(LONGEST);
        len -= LONGEST.len();
    }
    out.extend(BY_LENGTH[len]);
    out
}

/// One of the counter's loops as a single `lock xadd`, of the same length and with no branch: `mov eax, step;
/// lock xadd [word], eax; mov ecx, eax; lea own, [rcx +- step]; cmp ecx, eax`. EAX, ECX, the loop's own register and the
/// flags end as after the loop. `None` when `old` is not such a loop.
fn one_add(old: &[u8]) -> Option<Vec<u8>> {
    // From the end: jne (2), mov ecx, eax (2), cmp ecx, eax (2).
    let body = old.strip_suffix(&[*old.last()?])?.strip_suffix(&[0x39, 0xc1, 0x89, 0xc1, 0x75])?;
    // lock cmpxchg dword [word], own: F0, perhaps REX, 0F B1 and the operand.
    let at = body.windows(2).rposition(|w| w == [0x0f, 0xb1])?;
    let (head, exchange) = body.split_at(at);
    let (head, rex) = match head {
        [head @ .., 0xf0] => (head, None),
        [head @ .., 0xf0, rex @ 0x40..=0x4f] => (head, Some(*rex)),
        _ => return None,
    };
    let head = head.strip_suffix(&[0x89, 0xc8])?; // mov eax, ecx
    // lea own, [rcx + disp32]: perhaps REX.R, 8D, ModRM 10 own 001, the step.
    let (head, step) = head.split_last_chunk::<4>()?;
    let own = *head.last()? >> 3 & 7;
    if *head.last()? != 0x81 | own << 3 || (*step != STEP && *step != STEP_BACK) {
        return None;
    }
    let head = head.strip_suffix(&[0x8d, 0x81 | own << 3])?;
    // The same register in the exchange, high half (REX.R) included; `44` is REX.R alone.
    let high = rex.is_some_and(|r| r & 4 != 0);
    let (head, lea) = if high { (head.strip_suffix(&[0x44])?, vec![0x44]) } else { (head, Vec::new()) };
    let operand = &exchange[2..];
    let modrm = *operand.first()?;
    if modrm >> 3 & 7 != own || modrm >> 6 == 3 {
        return None;
    }
    // The `jne` goes back to the `lea`.
    let again = old.len() as isize + isize::from(*old.last()? as i8);
    if again != head.len() as isize {
        return None;
    }
    // Before the loop: the read `mov ecx, [word]`, which only gave the loop its first guess, no-ops, and at one place
    // `lea rdi, [rbx+12A8h]`, which stays.
    let mut read = Vec::new();
    read.extend(rex.map(|r| r & !4).filter(|&r| r != 0x40));
    read.push(0x8b);
    read.push(modrm & 0xc7 | 1 << 3);
    read.extend(&operand[1..]);
    let between = head.strip_prefix(&read[..])?;
    const KEPT: [u8; 7] = [0x48, 0x8d, 0xbb, 0xa8, 0x12, 0, 0];
    let kept: &[u8] = if between == KEPT {
        &KEPT
    } else if between.is_empty() || is_no_op(between) {
        &[]
    } else {
        return None;
    };
    let mut new = kept.to_vec();
    new.push(0xb8); // mov eax, step
    new.extend(step);
    new.push(0xf0); // lock xadd [word], eax
    new.extend(rex.map(|r| r & !4).filter(|&r| r != 0x40));
    new.extend([0x0f, 0xc1, modrm & 0xc7]);
    new.extend(&operand[1..]);
    new.extend([0x89, 0xc1]); // mov ecx, eax
    new.extend(lea); // lea own, [rcx + step]
    new.extend([0x8d, 0x81 | own << 3]);
    new.extend(step);
    new.extend([0x39, 0xc1]); // cmp ecx, eax
    let left = old.len().checked_sub(new.len())?;
    new.extend(no_ops(left));
    Some(new)
}

/// The one long no-op a compiler puts before a loop: prefixes, `0F 1F 84 00` and four zeros.
fn is_no_op(code: &[u8]) -> bool {
    code.strip_suffix(&[0x0f, 0x1f, 0x84, 0, 0, 0, 0, 0]).is_some_and(|p| p.iter().all(|&b| b == 0x66 || b == 0x2e))
}

/// Rewrites every loop of `sites`, or none: all are compared before the first is written.
///
/// # Safety
/// As [`install`], for the places in `sites`.
unsafe fn counters(base: usize, sites: &[(usize, &str)]) -> Result<(), DetourError> {
    let mut all = Vec::with_capacity(sites.len());
    for &(at, hex) in sites {
        let old = bytes(hex);
        // SAFETY: by contract.
        unsafe { holds(base, at, &old)? };
        let new = one_add(&old).ok_or(DetourError::OtherCode(base + at))?;
        all.push((base + at, old, new));
    }
    for (n, (at, old, new)) in all.iter().enumerate() {
        // SAFETY: whole instructions that only the loop's own `jne` enters behind their first.
        if let Err(e) = unsafe { patch(*at, old, new) } {
            for (at, old, new) in &all[..n] {
                // SAFETY: the bytes written just now go back.
                let _ = unsafe { patch(*at, new, old) };
            }
            return Err(e);
        }
    }
    Ok(())
}

/// The sweep: a call of [`FIRST`] with the context, then for each slot that is not zero, in order, a call of [`EACH`]
/// with the context and the slot's value, after which the slot is zeroed. The detour moves `push rsi; push rdi;
/// sub rsp, 28h`.
const SWEEP_AT: usize = 0x4da_9ec0;
const SWEEP: [u8; 129] = [
    0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xce, 0xe8, 0x42, 0x0b, 0x0e, 0x00, 0xbf, 0x40,
    0xdb, 0x00, 0x00, 0x66, 0x66, 0x66, 0x66, 0x2e, 0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x48, 0x8b, 0x14, 0x3e, 0x48, 0x85, 0xd2, 0x75, 0x0f, 0x48, 0x83, 0xc7, 0x08, 0x48, 0x81, 0xff,
    0x00, 0xe8, 0x00, 0x00, 0x75, 0xea, 0xeb, 0x12, 0x48, 0x89, 0xf1, 0xe8, 0x50, 0x00, 0x00, 0x00,
    0x48, 0xc7, 0x04, 0x3e, 0x00, 0x00, 0x00, 0x00, 0xeb, 0xdf, 0xbf, 0x00, 0xe8, 0x00, 0x00, 0x90,
    0x48, 0x8b, 0x14, 0x3e, 0x48, 0x85, 0xd2, 0x75, 0x0f, 0x48, 0x83, 0xc7, 0x08, 0x48, 0x81, 0xff,
    0x80, 0x21, 0x01, 0x00, 0x75, 0xea, 0xeb, 0x12, 0x48, 0x89, 0xf1, 0xe8, 0x20, 0x00, 0x00, 0x00,
    0x48, 0xc7, 0x04, 0x3e, 0x00, 0x00, 0x00, 0x00, 0xeb, 0xdf, 0x48, 0x83, 0xc4, 0x28, 0x5f, 0x5e,
    0xc3,
];
const SWEEP_MOVED: usize = 6;
const FIRST: usize = 0x4e8_aa10;
const EACH: usize = 0x4da_9f50;
/// The slots of eight bytes, from the context.
const SLOTS: std::ops::Range<usize> = 0xdb40..0x1_2180;
/// How many are tested at once.
const AT_ONCE: usize = 16;

type Each = extern "system" fn(usize, u64);

static SWEEP_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static BASE: AtomicUsize = AtomicUsize::new(0);

/// `count` slots at `slot`, one after the other as the title does it: read when its turn comes, zeroed after its call.
///
/// # Safety
/// The slots are the caller's to read and write, and `each` may be called for them.
unsafe fn one_by_one(context: usize, slot: *mut u64, count: usize, each: Each) {
    for i in 0..count {
        // SAFETY: by contract.
        unsafe {
            let value = slot.add(i).read_volatile();
            if value != 0 {
                each(context, value);
                slot.add(i).write_volatile(0);
            }
        }
    }
}

/// # Safety
/// `context + SLOTS` is the caller's to read and write, and `each` may be called for what is in it.
unsafe fn sweep(context: usize, each: Each) {
    let first = (context + SLOTS.start) as *mut u64;
    let count = SLOTS.len() / 8;
    let mut i = 0;
    while i < count {
        let n = AT_ONCE.min(count - i);
        // SAFETY: inside the slots.
        unsafe {
            let slot = first.add(i);
            let empty = n == AT_ONCE && slot.cast::<[u64; AT_ONCE]>().read_unaligned().iter().fold(0, |a, b| a | b) == 0;
            if !empty {
                one_by_one(context, slot, n, each);
            }
        }
        i += n;
    }
}

/// In place of the title's sweep.
extern "system" fn swept(context: usize) {
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: the title's own functions, called as its sweep calls them, on the context it was given.
    unsafe {
        let first: extern "system" fn(usize) = std::mem::transmute(base + FIRST);
        let each: Each = std::mem::transmute(base + EACH);
        first(context);
        sweep(context, each);
    }
}

/// The ring's two divisions `xor edx, edx; lea eax, [cursor+1]; div esi`: where, their bytes, and the bytes that follow
/// (`mov eax, cursor` and the exchange, which writes EAX and the flags before anything reads them).
const RING: [(usize, &[u8], &[u8]); 2] = [
    (0x55a_e4c9, &[0x31, 0xd2, 0x41, 0x8d, 0x40, 0x01, 0xf7, 0xf6], &[0x44, 0x89, 0xc0, 0x66, 0xf0, 0x0f, 0xb1]),
    (0x55a_e562, &[0x31, 0xd2, 0x8d, 0x41, 0x01, 0xf7, 0xf6], &[0x89, 0xc8, 0x66, 0xf0, 0x0f, 0xb1]),
];

/// The division's stand-in, which goes on at `back`. EDX (the place) and EAX (the quotient) are the division's; a
/// cursor past the end is divided as before, and so is a size of 0, which faults as before.
fn ring_stub(division: &[u8], back: usize) -> Vec<u8> {
    let mut code = division[2..division.len() - 2].to_vec(); // lea eax, [cursor+1]
    code.extend([0x31, 0xd2]); // xor edx, edx
    code.extend([0x39, 0xf0]); // cmp eax, esi
    code.extend([0x72, 0, 0x74, 0]); // jb below; je end
    let branches = code.len();
    code.extend([0xf7, 0xf6]); // div esi
    code.extend([0xeb, 0]); // jmp out
    let below = code.len();
    code.push(0x92); // xchg edx, eax: the place is cursor + 1, the quotient 0
    code.extend([0xeb, 0]); // jmp out
    let end = code.len();
    code.extend([0xb8, 1, 0, 0, 0]); // mov eax, 1: the place is 0
    let out = code.len();
    code.extend([0xff, 0x25, 0, 0, 0, 0]); // jmp [rip+0]
    code.extend(back.to_le_bytes());
    code[branches - 3] = (below - (branches - 2)) as u8;
    code[branches - 1] = (end - branches) as u8;
    code[below - 1] = (out - below) as u8;
    code[end - 1] = (out - end) as u8;
    code
}

/// # Safety
/// As [`install`]; `at` and `code` lie in the image.
unsafe fn holds(base: usize, at: usize, code: &[u8]) -> Result<(), DetourError> {
    let at = base.wrapping_add(at);
    // SAFETY: mapped code, by contract.
    if unsafe { std::slice::from_raw_parts(at as *const u8, code.len()) } == code { Ok(()) } else { Err(DetourError::OtherCode(at)) }
}

/// Which of the three `WINMAC_TITLE_LOOPS` asks for.
fn asked(value: &str, name: &str) -> bool {
    value.trim() == "1" || value.split(',').any(|v| v.trim().eq_ignore_ascii_case(name))
}

/// Puts in what `WINMAC_TITLE_LOOPS` names; `size` is the image's.
///
/// # Safety
/// The title's image is mapped at `base` for `size` bytes and stays mapped; no thread runs its code yet.
pub unsafe fn install(base: usize, size: usize) {
    let value = std::env::var("WINMAC_TITLE_LOOPS").unwrap_or_default();
    if matches!(value.trim(), "" | "0") {
        return;
    }
    if size < COUNTERS[COUNTERS.len() - 1].0 + 0x100 {
        tracing::warn!(size, "title loops: the image is too small to be the known build");
        return;
    }
    for name in ["counter", "sweep", "ring"].into_iter().filter(|n| asked(&value, n)) {
        // SAFETY: the caller's promise.
        let done = unsafe {
            match name {
                "counter" => counters(base, &COUNTERS),
                "sweep" => sweeper(base),
                _ => ring(base),
            }
        };
        match done {
            Ok(()) => tracing::info!("title loops: {name} placed (WINMAC_TITLE_LOOPS)"),
            Err(e) => tracing::warn!("title loops: {name} left as it is: {e}"),
        }
    }
}

/// # Safety
/// As [`install`].
unsafe fn sweeper(base: usize) -> Result<(), DetourError> {
    // SAFETY: the caller's promise; whole instructions at the function's entry.
    unsafe {
        holds(base, SWEEP_AT, &SWEEP)?;
        BASE.store(base, Ordering::Relaxed);
        detour(base + SWEEP_AT, &SWEEP[..SWEEP_MOVED], &[], swept as *const () as usize, &SWEEP_ORIGINAL)
    }
}

/// # Safety
/// As [`install`].
unsafe fn ring(base: usize) -> Result<(), DetourError> {
    // SAFETY: the caller's promise; both places are compared, with what follows, before the first is written.
    unsafe {
        for (at, division, after) in RING {
            holds(base, at, division)?;
            holds(base, at + division.len(), after)?;
        }
        for (at, division, _) in RING {
            jump_stub(base + at, division, &ring_stub(division, base + at + division.len()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
