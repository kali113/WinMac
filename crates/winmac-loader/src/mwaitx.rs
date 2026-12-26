// SPDX-License-Identifier: GPL-3.0-or-later
//! Translate AMD `monitorx`/`mwaitx` fence-wait sequences before the title starts
//! (`WINMAC_NATIVE_MWAITX=1`, off by default).
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! Without this pass, [`crate::crash`] lazily rewrites `monitorx` (`0f 01 fa`) to a 3-byte NOP
//! and `mwaitx` (`0f 01 fb`) to `pause; nop` (~10 ns). On Xbox Series X titles whose GPU fence
//! waiter loops `monitorx` -> check -> `mwaitx(100 us)` -> `Sleep(0)` (timed spin branch) or
//! `Sleep(1)` (sleepy wait branch), replacing `mwaitx` with a 10 ns `pause` turns the timed spin
//! branch into a `Sleep(0)` syscall storm and pushes the sleepy branch straight into 1 ms
//! `Sleep(1)` quantization latency.
//!
//! Each matched `xor ecx, ecx; xor edx, edx; monitorx` (7 bytes) records `(rax, *rax)` in a
//! per-thread monitor slot, and each matched `mov ecx, imm32; xor eax, eax; mwaitx` (10 bytes)
//! spins briefly watching that slot for an instant write wakeup before performing a bounded
//! sub-millisecond `NtDelayExecution` wait (default 50 us, tunable via `WINMAC_NATIVE_MWAITX_US`).
//! Every GPR, XMM0..XMM5, and `EFLAGS` is preserved bit-exact to the original instruction bytes.

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use iced_x86::{Decoder, DecoderOptions, Instruction};
use winmac_pe::{ImageInfo, layout::section_flags::MEM_EXECUTE};
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    MEM_RELEASE, PAGE_EXECUTE_READ, VirtualFree, VirtualProtect,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Length of `xor ecx, ecx; xor edx, edx; monitorx` (`31 c9 31 d2 0f 01 fa`).
pub(crate) const MONITORX_BYTES: usize = 7;
/// Length of `mov ecx, imm32; xor eax, eax; mwaitx` (`b9 <imm32> 31 c0 0f 01 fb`).
pub(crate) const MWAITX_BYTES: usize = 10;
/// Executable trampoline bytes reserved per patched site (16-byte aligned, well over ~135 B used).
const CODE_PER_SITE: usize = 256;
/// Number of `pause` spin iterations before yielding/sleeping (~1-2 us, zero syscalls).
const SPIN_ITERS: u32 = 64;
/// Default timed `mwaitx` wait slice in microseconds (half of Xbox's typical 100 us timer).
const DEFAULT_WAIT_US: u32 = 50;
/// Size of one `RUNTIME_FUNCTION` entry in `.pdata`.
const FUNCTION_ENTRY: usize = 12;

type NtDelayExecutionFn = unsafe extern "system" fn(u8, *const i64) -> i32;

thread_local! {
    /// Per-thread armed monitor state `(monitored_address, snapshot_qword)`.
    static MONITOR: Cell<(usize, u64)> = const { Cell::new((0, 0)) };
}

/// Kind of matched wait-hint sequence at an RVA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SiteKind {
    /// `xor ecx, ecx; xor edx, edx; monitorx` (7 bytes).
    Monitorx,
    /// `mov ecx, ext; xor eax, eax; mwaitx` (10 bytes).
    Mwaitx { ext: u32 },
}

/// One matched `monitorx` or `mwaitx` sequence in an executable section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Site {
    pub(crate) rva: u32,
    pub(crate) kind: SiteKind,
}

impl Site {
    const fn len(self) -> usize {
        match self.kind {
            SiteKind::Monitorx => MONITORX_BYTES,
            SiteKind::Mwaitx { .. } => MWAITX_BYTES,
        }
    }
}

/// Matches `xor ecx, ecx; xor edx, edx; monitorx`.
pub(crate) fn decode_monitorx(bytes: &[u8]) -> bool {
    bytes.len() >= MONITORX_BYTES && bytes[..MONITORX_BYTES] == [0x31, 0xc9, 0x31, 0xd2, 0x0f, 0x01, 0xfa]
}

/// Matches `mov ecx, imm32; xor eax, eax; mwaitx` and returns `imm32` (`ext`).
pub(crate) fn decode_mwaitx(bytes: &[u8]) -> Option<u32> {
    if bytes.len() < MWAITX_BYTES {
        return None;
    }
    if bytes[0] != 0xb9 || bytes[5..10] != [0x31, 0xc0, 0x0f, 0x01, 0xfb] {
        return None;
    }
    Some(u32::from_le_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]))
}

/// Configured `mwaitx` sub-millisecond sleep slice in microseconds (`WINMAC_NATIVE_MWAITX_US`).
/// `0` disables `NtDelayExecution` and uses spin + `yield_now()` only.
fn wait_us() -> u32 {
    static US: OnceLock<u32> = OnceLock::new();
    *US.get_or_init(|| {
        std::env::var("WINMAC_NATIVE_MWAITX_US")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .map(|us| us.min(500))
            .unwrap_or(DEFAULT_WAIT_US)
    })
}

/// Sleeps until the watched address no longer holds the value given, if a sleeper is registered with
/// [`sleep_with`]. `false`: nothing was done, look every 50 us as before. Nothing here registers one:
/// the bounded wait below is the whole of it.
pub type Sleeper = fn(usize, u64) -> bool;
static SLEEPER: OnceLock<Sleeper> = OnceLock::new();

/// Sets who sleeps on watched addresses, before the title starts.
pub fn sleep_with(sleeper: Sleeper) {
    let _ = SLEEPER.set(sleeper);
}

/// Resolves `ntdll!NtDelayExecution` once for sub-millisecond relative waits.
fn nt_delay_execution() -> Option<NtDelayExecutionFn> {
    static FN: OnceLock<Option<NtDelayExecutionFn>> = OnceLock::new();
    *FN.get_or_init(|| {
        // SAFETY: static NUL-terminated ASCII module and export names.
        unsafe {
            let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
            if ntdll.is_null() {
                return None;
            }
            let proc = GetProcAddress(ntdll, c"NtDelayExecution".as_ptr().cast())?;
            Some(std::mem::transmute::<*const (), NtDelayExecutionFn>(proc as *const ()))
        }
    })
}

/// Arms the calling thread's monitor slot for `addr`.
///
/// Called from the generated `monitorx` trampoline with all volatile registers and flags saved.
extern "system" fn winmac_mwaitx_monitor(addr: usize) {
    // Only snapshot naturally 8-byte aligned user-space addresses; unaligned/null falls back
    // to a pure timed wait inside `winmac_mwaitx_wait`.
    if addr >= 0x10000 && addr.is_multiple_of(8) {
        // SAFETY: AMD `monitorx` is followed by a title load from `addr` on every matched GPU
        // fence wait; naturally aligned atomic load reads the current fence word without tearing.
        let snapshot = unsafe { (*(addr as *const AtomicU64)).load(Ordering::Acquire) };
        MONITOR.with(|cell| cell.set((addr, snapshot)));
    } else {
        MONITOR.with(|cell| cell.set((0, 0)));
    }
}

/// Waits for a write to the thread's armed monitor address or a bounded sub-millisecond timeout.
///
/// Called from the generated `mwaitx` trampoline with all volatile registers and flags saved.
extern "system" fn winmac_mwaitx_wait(ext: u32, timer_ticks: u32) {
    let (addr, initial) = MONITOR.with(|cell| cell.replace((0, 0)));

    if addr != 0 && SLEEPER.get().is_some_and(|sleep| sleep(addr, initial)) {
        return;
    }

    // Phase 1: short user-mode spin (~1-2 us) so fast GPU fence flips wake with zero syscalls.
    for _ in 0..SPIN_ITERS {
        if addr != 0 {
            // SAFETY: armed by `winmac_mwaitx_monitor` on the same thread for a live fence word.
            let current = unsafe { (*(addr as *const AtomicU64)).load(Ordering::Acquire) };
            if current != initial {
                return;
            }
        }
        std::hint::spin_loop();
    }

    // Phase 2: sub-millisecond wait when the timer extension (bit 1 of ECX) is set, or a single
    // bounded slice when untimed, avoiding both `Sleep(0)` syscall storms and 1 ms `Sleep(1)`
    // quantization overshoot.
    let us = wait_us();
    if us == 0 || (ext & 2 != 0 && timer_ticks <= 2) {
        std::thread::yield_now();
        return;
    }
    if let Some(delay) = nt_delay_execution() {
        // Negative 100 ns units = relative interval (`us * 10`).
        let interval = -(i64::from(us) * 10);
        // SAFETY: non-alertable relative delay with a valid stack pointer.
        unsafe {
            delay(0, &interval);
        }
    } else {
        std::thread::yield_now();
    }
}

/// Appends register/XMM/flag save prologue, calls `helper_addr`, restores all state, and jumps to `resume`.
///
/// `setup_arg` emits instructions right before `movabs rax, helper; call rax` to move any needed
/// argument register (`rcx` / `edx`) into Win64 ABI position.
fn emit_trampoline(
    prefix: &[u8],
    setup_arg: &[u8],
    helper_addr: u64,
    start: u64,
    resume: u64,
) -> Option<Vec<u8>> {
    let mut code = Vec::with_capacity(CODE_PER_SITE);
    // 1. Re-execute the original register-setup prefix so architectural GPRs and EFLAGS are exact.
    code.extend_from_slice(prefix);
    // 2. Save EFLAGS and all Win64 volatile GPRs.
    code.extend_from_slice(&[
        0x9c,       // pushfq
        0x50,       // push rax
        0x51,       // push rcx
        0x52,       // push rdx
        0x41, 0x50, // push r8
        0x41, 0x51, // push r9
        0x41, 0x52, // push r10
        0x41, 0x53, // push r11
    ]);
    // 3. Establish 16-byte aligned frame with 32B Win64 shadow space + 96B XMM0..XMM5 save area.
    code.extend_from_slice(&[
        0x55,                               // push rbp
        0x48, 0x89, 0xe5,                   // mov rbp, rsp
        0x48, 0x83, 0xe4, 0xf0,             // and rsp, -16
        0x48, 0x81, 0xec, 0x80, 0x00, 0x00, 0x00, // sub rsp, 0x80
        0x0f, 0x29, 0x44, 0x24, 0x20,       // movaps [rsp + 0x20], xmm0
        0x0f, 0x29, 0x4c, 0x24, 0x30,       // movaps [rsp + 0x30], xmm1
        0x0f, 0x29, 0x54, 0x24, 0x40,       // movaps [rsp + 0x40], xmm2
        0x0f, 0x29, 0x5c, 0x24, 0x50,       // movaps [rsp + 0x50], xmm3
        0x0f, 0x29, 0x64, 0x24, 0x60,       // movaps [rsp + 0x60], xmm4
        0x0f, 0x29, 0x6c, 0x24, 0x70,       // movaps [rsp + 0x70], xmm5
    ]);
    // 4. Marshal arguments and invoke the Rust helper.
    code.extend_from_slice(setup_arg);
    code.extend_from_slice(&[0x48, 0xb8]); // movabs rax, imm64
    code.extend_from_slice(&helper_addr.to_le_bytes());
    code.extend_from_slice(&[0xff, 0xd0]); // call rax
    // 5. Restore XMM0..XMM5, RSP/RBP, volatile GPRs, and EFLAGS bit-exact.
    code.extend_from_slice(&[
        0x0f, 0x28, 0x44, 0x24, 0x20,       // movaps xmm0, [rsp + 0x20]
        0x0f, 0x28, 0x4c, 0x24, 0x30,       // movaps xmm1, [rsp + 0x30]
        0x0f, 0x28, 0x54, 0x24, 0x40,       // movaps xmm2, [rsp + 0x40]
        0x0f, 0x28, 0x5c, 0x24, 0x50,       // movaps xmm3, [rsp + 0x50]
        0x0f, 0x28, 0x64, 0x24, 0x60,       // movaps xmm4, [rsp + 0x60]
        0x0f, 0x28, 0x6c, 0x24, 0x70,       // movaps xmm5, [rsp + 0x70]
        0x48, 0x89, 0xec,                   // mov rsp, rbp
        0x5d,                               // pop rbp
        0x41, 0x5b,                         // pop r11
        0x41, 0x5a,                         // pop r10
        0x41, 0x59,                         // pop r9
        0x41, 0x58,                         // pop r8
        0x5a,                               // pop rdx
        0x59,                               // pop rcx
        0x58,                               // pop rax
        0x9d,                               // popfq
    ]);
    // 6. Jump back to the instruction immediately after the patched sequence.
    code.extend(crate::masked::jump(start + code.len() as u64, 5, resume)?);
    (code.len() <= CODE_PER_SITE).then_some(code)
}

fn executable(info: &ImageInfo, rva: u32) -> bool {
    info.sections.iter().any(|s| {
        s.characteristics & MEM_EXECUTE != 0
            && rva >= s.rva
            && u64::from(rva) < u64::from(s.rva) + u64::from(s.virtual_size)
    })
}

fn code_ranges(image: &[u8], info: &ImageInfo) -> Vec<(u32, u32)> {
    let mut listed = Vec::new();
    if let Some(pdata) = info.sections.iter().find(|s| s.name.trim_end_matches('\0') == ".pdata") {
        let start = pdata.rva as usize;
        let end = start.saturating_add(pdata.virtual_size as usize).min(image.len());
        let read = |at: usize| {
            image
                .get(at..at + 4)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        };
        let mut at = start;
        while at + FUNCTION_ENTRY <= end {
            if let (Some(begin), Some(stop)) = (read(at), read(at + 4))
                && begin < stop
                && (stop as usize) <= image.len()
                && executable(info, begin)
            {
                listed.push((begin, stop));
            }
            at += FUNCTION_ENTRY;
        }
        listed.sort_unstable();
        listed.dedup();
    }
    let mut out = listed.clone();
    for s in info.sections.iter().filter(|s| s.characteristics & MEM_EXECUTE != 0) {
        let end = (s.rva as usize)
            .saturating_add(s.virtual_size.min(s.file_size) as usize)
            .min(image.len()) as u32;
        let mut covered = s.rva;
        for &(begin, stop) in listed.iter().filter(|(b, _)| *b >= s.rva && *b < end) {
            if begin > covered {
                out.push((covered, begin));
            }
            covered = covered.max(stop);
        }
        if covered < end {
            out.push((covered, end));
        }
    }
    out
}

/// Finds every instruction-aligned `monitorx` and `mwaitx` setup sequence in `image`, sorted by RVA.
pub(crate) fn find_sites(image: &[u8], info: &ImageInfo) -> Vec<Site> {
    let mut found = Vec::new();
    let mut instruction = Instruction::default();
    for (begin, end) in code_ranges(image, info) {
        let code = &image[begin as usize..end as usize];
        let mut decoder = Decoder::with_ip(64, code, u64::from(begin), DecoderOptions::NONE);
        while decoder.can_decode() {
            decoder.decode_out(&mut instruction);
            if instruction.is_invalid() {
                continue;
            }
            let at = instruction.ip() as usize;
            let tail = &image[at..end as usize];
            if decode_monitorx(tail) {
                found.push(Site { rva: at as u32, kind: SiteKind::Monitorx });
            } else if let Some(ext) = decode_mwaitx(tail) {
                found.push(Site { rva: at as u32, kind: SiteKind::Mwaitx { ext } });
            }
        }
    }
    found.sort_unstable_by_key(|s| s.rva);
    found.dedup_by_key(|s| s.rva);
    found
}

/// Installs trampolines for all `sites` in the mapped image at `base`, returning how many were patched.
unsafe fn install(base: usize, image_size: usize, sites: &[Site]) -> usize {
    if sites.is_empty() {
        return 0;
    }
    let Some(bytes) = sites.len().checked_mul(CODE_PER_SITE) else {
        return 0;
    };
    let Ok(pool) = crate::tls::near_image(base, image_size, bytes) else {
        return 0;
    };
    let monitor_addr = winmac_mwaitx_monitor as *const () as usize as u64;
    let wait_addr = winmac_mwaitx_wait as *const () as usize as u64;
    let mut pending: Vec<(u32, Vec<u8>, Vec<u8>)> = Vec::new();
    for (index, &site_desc) in sites.iter().enumerate() {
        let site = base + site_desc.rva as usize;
        let len = site_desc.len();
        // SAFETY: caller verified `[rva..rva+len)` lies inside a mapped executable section.
        let original = unsafe { std::slice::from_raw_parts(site as *const u8, len).to_vec() };
        let start = pool as usize + index * CODE_PER_SITE;
        let resume = (site + len) as u64;
        let code = match site_desc.kind {
            SiteKind::Monitorx => {
                if !decode_monitorx(&original) {
                    continue;
                }
                // `mov rcx, rax` passes the monitored address as arg 1.
                emit_trampoline(&[0x31, 0xc9, 0x31, 0xd2], &[0x48, 0x89, 0xc1], monitor_addr, start as u64, resume)
            }
            SiteKind::Mwaitx { ext } => {
                if decode_mwaitx(&original) != Some(ext) {
                    continue;
                }
                let mut prefix = [0u8; 7];
                prefix[0] = 0xb9;
                prefix[1..5].copy_from_slice(&ext.to_le_bytes());
                prefix[5..7].copy_from_slice(&[0x31, 0xc0]);
                // `ecx` already holds `ext` (arg 1); `mov edx, ebx` passes timer ticks as arg 2.
                emit_trampoline(&prefix, &[0x89, 0xda], wait_addr, start as u64, resume)
            }
        };
        let Some(code) = code else {
            continue;
        };
        let Some(branch) = crate::masked::jump(site as u64, len, start as u64) else {
            continue;
        };
        // SAFETY: `start` is our exclusive writable trampoline slot of `CODE_PER_SITE` bytes.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), start as *mut u8, code.len()) };
        pending.push((site_desc.rva, original, branch));
    }
    let mut protection = 0;
    // SAFETY: mark all trampolines RX and flush I-cache before publishing any jump to them.
    let ready = !pending.is_empty()
        && unsafe {
            VirtualProtect(pool.cast(), bytes, PAGE_EXECUTE_READ, &mut protection) != 0
                && FlushInstructionCache(GetCurrentProcess(), pool.cast(), bytes) != 0
        };
    let patched = if ready {
        pending
            .iter()
            .filter(|(rva, original, branch)| crate::patch_code(base as u64, *rva, original, branch))
            .count()
    } else {
        0
    };
    if patched == 0 {
        // SAFETY: no title instruction references this allocation.
        unsafe { VirtualFree(pool.cast(), 0, MEM_RELEASE) };
    }
    patched
}

/// Finds and translates every `monitorx`/`mwaitx` fence-wait site in the mapped image at `base`.
/// Returns `(patched_count, matched_rvas)`.
pub fn translate_mwaitx_found(base: usize, info: &ImageInfo) -> (usize, Vec<u32>) {
    // SAFETY: loader's own mapped image before any title thread starts.
    let image = unsafe { std::slice::from_raw_parts(base as *const u8, info.size_of_image as usize) };
    let sites: Vec<Site> = find_sites(image, info)
        .into_iter()
        .filter(|s| {
            info.sections.iter().any(|sec| {
                sec.characteristics & MEM_EXECUTE != 0
                    && s.rva
                        .checked_sub(sec.rva)
                        .is_some_and(|off| off as u64 + s.len() as u64 <= u64::from(sec.virtual_size.min(sec.file_size)))
            })
        })
        .collect();
    let rvas: Vec<u32> = sites.iter().map(|s| s.rva).collect();
    // SAFETY: all sites verified inside mapped executable sections before title execution.
    let patched = unsafe { install(base, info.size_of_image as usize, &sites) };
    (patched, rvas)
}

#[cfg(all(test, any(target_arch = "x86_64", target_arch = "arm64ec")))]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use winmac_pe::SectionInfo;
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};

    fn section(name: &str, rva: u32, size: u32, characteristics: u32) -> SectionInfo {
        SectionInfo {
            name: name.to_owned(),
            rva,
            virtual_size: size,
            file_offset: rva,
            file_size: size,
            characteristics,
        }
    }

    #[test]
    fn decoder_and_scanner_match_only_instruction_aligned_monitorx_mwaitx_sequences() {
        let mon = [0x31, 0xc9, 0x31, 0xd2, 0x0f, 0x01, 0xfa];
        let wait = [0xb9, 0x02, 0x00, 0x00, 0x00, 0x31, 0xc0, 0x0f, 0x01, 0xfb];
        assert!(decode_monitorx(&mon));
        assert_eq!(decode_mwaitx(&wait), Some(2));
        assert!(!decode_monitorx(&wait));
        assert_eq!(decode_mwaitx(&mon), None);

        // Build a synthetic PE image with:
        // 1. A real monitorx + mwaitx pair in .text
        // 2. A `mov rax, imm64` carrying monitorx bytes inside its immediate (must NOT match!)
        let mut image = vec![0xccu8; 0x3000];
        let mut code = Vec::new();
        let mon_off = code.len();
        code.extend_from_slice(&mon);
        // mov rax, imm64 containing 31 c9 31 d2 0f 01 fa 00 as immediate data
        code.extend_from_slice(&[0x48, 0xb8, 0x31, 0xc9, 0x31, 0xd2, 0x0f, 0x01, 0xfa, 0x00]);
        let wait_off = code.len();
        code.extend_from_slice(&wait);
        code.push(0xc3);
        image[0x1000..0x1000 + code.len()].copy_from_slice(&code);
        let entry = [0x1000u32, 0x1000 + code.len() as u32, 0x2100];
        for (k, v) in entry.iter().enumerate() {
            image[0x2000 + k * 4..0x2000 + k * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        let info = ImageInfo {
            machine: 0x8664,
            characteristics: 0,
            timestamp: 0,
            subsystem: 2,
            dll_characteristics: 0,
            image_base: 0x1_4000_0000,
            size_of_image: 0x3000,
            entry_rva: 0x1000,
            stack_reserve: 0,
            stack_commit: 0,
            sections: vec![
                section(".text", 0x1000, 0x1000, MEM_EXECUTE),
                section(".pdata", 0x2000, 12, 0),
            ],
            imports: Vec::new(),
            delay_imports: Vec::new(),
            exports: Vec::new(),
            tls: None,
            has_relocations: false,
            has_exception_table: true,
            has_load_config: false,
            codeview: None,
        };
        let sites = find_sites(&image, &info);
        assert_eq!(
            sites,
            vec![
                Site { rva: 0x1000 + mon_off as u32, kind: SiteKind::Monitorx },
                Site { rva: 0x1000 + wait_off as u32, kind: SiteKind::Mwaitx { ext: 2 } },
            ]
        );
    }

    #[test]
    fn translated_monitorx_mwaitx_preserves_state_and_handles_write_and_timeout() {
        // Synthetic function: extern "system" fn(fence_ptr: usize, timer_ticks: u32, out_regs: *mut u64)
        // rcx = fence_ptr, edx = timer_ticks, r8 = out_regs[0..6] (rax, rcx, rdx, r9, r10, flags)
        let mut prog: Vec<u8> = Vec::new();
        prog.extend_from_slice(&[
            0x53,                   // push rbx
            0x89, 0xd3,             // mov ebx, edx          (timer ticks in ebx)
            0x48, 0x89, 0xc8,       // mov rax, rcx          (monitored address in rax)
            0x49, 0xb9, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, // movabs r9, canary1
            0x49, 0xba, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x01, 0x23, // movabs r10, canary2
        ]);
        let mon_rva = prog.len() as u32;
        prog.extend_from_slice(&[0x31, 0xc9, 0x31, 0xd2, 0x0f, 0x01, 0xfa]); // xor ecx,ecx; xor edx,edx; monitorx
        let wait_rva = prog.len() as u32;
        prog.extend_from_slice(&[0xb9, 0x02, 0x00, 0x00, 0x00, 0x31, 0xc0, 0x0f, 0x01, 0xfb]); // mov ecx,2; xor eax,eax; mwaitx
        // Capture post-mwaitx architectural state into [r8 + 0..48]:
        prog.extend_from_slice(&[
            0x9c,                         // pushfq
            0x49, 0x89, 0x00,             // mov [r8 + 0], rax
            0x49, 0x89, 0x48, 0x08,       // mov [r8 + 8], rcx
            0x49, 0x89, 0x50, 0x10,       // mov [r8 + 16], rdx
            0x4d, 0x89, 0x48, 0x18,       // mov [r8 + 24], r9
            0x4d, 0x89, 0x50, 0x20,       // mov [r8 + 32], r10
            0x58,                         // pop rax (saved EFLAGS)
            0x49, 0x89, 0x40, 0x28,       // mov [r8 + 40], rax
            0x5b,                         // pop rbx
            0xc3,                         // ret
        ]);

        let sites = [
            Site { rva: mon_rva, kind: SiteKind::Monitorx },
            Site { rva: wait_rva, kind: SiteKind::Mwaitx { ext: 2 } },
        ];

        // SAFETY: synthetic executable page mapped and patched before invocation.
        unsafe {
            let page = VirtualAlloc(std::ptr::null(), 4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!page.is_null());
            std::ptr::copy_nonoverlapping(prog.as_ptr(), page.cast(), prog.len());
            let mut old = 0;
            assert_ne!(VirtualProtect(page, 4096, PAGE_EXECUTE_READ, &mut old), 0);
            assert_eq!(install(page as usize, 4096, &sites), 2);

            let run: extern "system" fn(usize, u32, *mut u64) = std::mem::transmute(page);
            let fence = Arc::new(AtomicU64::new(1));
            let mut out = [0u64; 6];

            // 1. Timed wakeup with unchanged fence: must return cleanly within <50 ms and preserve all state.
            let t0 = Instant::now();
            run(Arc::as_ptr(&fence) as usize, 100_000, out.as_mut_ptr());
            let elapsed = t0.elapsed();
            assert!(elapsed < Duration::from_millis(50), "timed mwaitx took too long: {elapsed:?}");
            assert_eq!(out[0], 0, "rax must be 0 from xor eax, eax");
            assert_eq!(out[1], 2, "rcx must be 2 from mov ecx, 2");
            assert_eq!(out[2], 0, "rdx must be 0 from xor edx, edx");
            assert_eq!(out[3], 0x8877_6655_4433_2211, "r9 canary preserved");
            assert_eq!(out[4], 0x2301_ffee_ddcc_bbaa, "r10 canary preserved");
            let expected_flags: u64;
            #[cfg(target_arch = "x86_64")]
            std::arch::asm!("xor eax, eax", "pushfq", "pop {f}", out("eax") _, f = lateout(reg) expected_flags);
            // The same five flags as a comparison of equals leaves.
            #[cfg(target_arch = "arm64ec")]
            {
                expected_flags = crate::rewrite::tests::compare_flags(0, 0);
            }
            assert_eq!(out[5] & 0x8d5, expected_flags & 0x8d5, "EFLAGS exact to xor eax, eax");

            // 2. Concurrent write wakeup: verify helper wakes cleanly when monitor word flips.
            let f2 = fence.clone();
            let writer = std::thread::spawn(move || {
                for v in 2..=1000u64 {
                    f2.store(v, Ordering::Release);
                    std::hint::spin_loop();
                }
            });
            run(Arc::as_ptr(&fence) as usize, 100_000, out.as_mut_ptr());
            writer.join().unwrap();
            assert_eq!(out[3], 0x8877_6655_4433_2211);
            assert_eq!(out[4], 0x2301_ffee_ddcc_bbaa);

            let branch = page.cast::<u8>().add(mon_rva as usize);
            let disp = branch.add(1).cast::<i32>().read_unaligned() as isize;
            let pool = branch.add(5).wrapping_offset(disp);
            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);
            assert_ne!(VirtualFree(pool.cast(), 0, MEM_RELEASE), 0);
        }
    }
}
