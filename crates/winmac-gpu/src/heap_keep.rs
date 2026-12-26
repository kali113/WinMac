//! mac (`WINMAC_HEAP_KEEP=1`, off unless set): the allocator of our own code (mimalloc, feature `mimalloc`) keeps the
//! memory of blocks given back for a moment and uses it for the next ones, as it is meant to.
//!
//! mimalloc learns that the process has started, and that a thread ends, from pointers it puts between the CRT's
//! markers with `#pragma const_seg`. The compiler of the cross build ignores that pragma without `-fms-extensions`, so
//! the pointers land in plain read-only data and nobody calls them. The allocator then believes for the whole run that
//! the process is still starting: it uses no arenas, so each heap page and each large block is a `VirtualAlloc` of its
//! own, goes back to the system when it is empty, and the next one is faulted in again page by page. The heap of a
//! thread that has ended is never taken apart either.
//!
//! Here the allocator is told both. It gets one arena, whose empty pages go back after `MIMALLOC_PURGE_DELAY` (a second
//! by default). Only in the two cross builds: MSVC compiles the library as C++, where these names differ, and takes the
//! pragma. The idea is adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, Ordering};

use mimalloc as _; // links the library
use windows_sys::Win32::System::Memory::{MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};

unsafe extern "C" {
    fn _mi_preloading() -> bool;
    fn _mi_auto_process_init();
    fn mi_thread_done();
    fn mi_manage_os_memory_ex(
        start: *mut c_void,
        size: usize,
        is_committed: bool,
        is_pinned: bool,
        is_zero: bool,
        numa_node: c_int,
        exclusive: bool,
        arena_id: *mut *mut c_void,
    ) -> bool;
}

/// Address space of the arena. Only what is in use of it takes memory; past it the allocator makes arenas of its own.
const SIZE: usize = 8 << 30;
/// Where the arena goes, a try every [`SIZE`]. The allocator would take the lowest free place, which the title's images
/// and the 40-bit addresses of its GPU memory need. Our own views start at 2 TiB and stay far below this.
const PLACES: std::ops::Range<usize> = (6 << 40)..(6 << 40) + 64 * SIZE;

/// The allocator was told by us, so threads that end are reported to it.
static TOLD: AtomicBool = AtomicBool::new(false);

#[derive(Debug, PartialEq)]
enum Start {
    /// Told now; where the arena is.
    Told(usize),
    /// A build whose compiler took the pragma: the allocator knows already.
    Knew,
    NoRoom,
}

/// Reads the switch. Call it once, first thing in `main`, with no other thread of ours running.
pub fn init() {
    if std::env::var_os("WINMAC_HEAP_KEEP").is_none_or(|v| v != "1") {
        return;
    }
    match tell() {
        Start::Told(at) => println!("our heap: keeps empty pages for a moment, at {at:#x} (WINMAC_HEAP_KEEP=1)"),
        Start::Knew => println!("our heap: keeps empty pages already, WINMAC_HEAP_KEEP=1 changes nothing"),
        Start::NoRoom => println!("our heap: no address space for WINMAC_HEAP_KEEP=1, left as it was"),
    }
}

fn tell() -> Start {
    // SAFETY: reads a flag of the allocator.
    if !unsafe { _mi_preloading() } {
        return Start::Knew;
    }
    for at in PLACES.step_by(SIZE) {
        // SAFETY: reserves address space, at `at` or not at all.
        let p = unsafe { VirtualAlloc(at as *const c_void, SIZE, MEM_RESERVE, PAGE_READWRITE) };
        if p.is_null() {
            continue;
        }
        // SAFETY: the range was reserved above and is left to the allocator for good: reserved, not committed, and zero
        // once it is.
        if unsafe { mi_manage_os_memory_ex(p, SIZE, false, false, true, -1, false, std::ptr::null_mut()) } {
            // SAFETY: the call the allocator missed, once, on the thread that started the process.
            unsafe { _mi_auto_process_init() };
            TOLD.store(true, Ordering::Release);
            return Start::Told(p as usize);
        }
        // SAFETY: the allocator refused the range, so it is still ours alone.
        unsafe { VirtualFree(p, 0, MEM_RELEASE) };
        break;
    }
    Start::NoRoom
}

/// After Rust's thread-locals (`XLB`) and the loader's callback (`XLAV`), which both still free blocks.
#[used]
#[unsafe(link_section = ".CRT$XLY")]
static ON_THREAD: unsafe extern "system" fn(*mut c_void, u32, *mut c_void) = on_thread;

unsafe extern "system" fn on_thread(_: *mut c_void, reason: u32, _: *mut c_void) {
    const DLL_THREAD_DETACH: u32 = 3;
    if reason == DLL_THREAD_DETACH && TOLD.load(Ordering::Acquire) {
        // SAFETY: gives up the ending thread's own heap. Blocks of it still in use stay valid, and a thread without a
        // heap, or one that allocates again after this, is fine too.
        unsafe { mi_thread_done() };
    }
}

#[cfg(test)]
mod tests {
    use std::alloc::{GlobalAlloc, Layout};
    use std::time::Instant;

    use mimalloc::MiMalloc;
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_FREE, MEMORY_BASIC_INFORMATION, VirtualQuery};

    use super::*;

    fn state(at: usize) -> u32 {
        // SAFETY: plain data, and a query about an address.
        unsafe {
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            assert_ne!(VirtualQuery(at as *const c_void, &mut info, size_of_val(&info)), 0);
            info.State
        }
    }

    /// Makes a zeroed block, checks and fills it, gives it back; returns where it was.
    fn round(size: usize) -> usize {
        let layout = Layout::from_size_align(size, 16).unwrap();
        // SAFETY: used within its size, freed once.
        unsafe {
            let p = MiMalloc.alloc_zeroed(layout);
            assert!(!p.is_null());
            let block = std::slice::from_raw_parts_mut(p, size);
            assert!(block.iter().step_by(512).all(|b| *b == 0));
            block.iter_mut().step_by(512).for_each(|b| *b = 0xA5);
            MiMalloc.dealloc(p, layout);
            p as usize
        }
    }

    /// Nanoseconds a round of each size takes, the best of five runs.
    fn time() -> [u128; 3] {
        [16 << 10, 256 << 10, 1 << 20].map(|size| {
            (0..5)
                .map(|_| {
                    let start = Instant::now();
                    (0..200).for_each(|_| _ = round(size));
                    start.elapsed().as_nanos() / 200
                })
                .min()
                .unwrap()
        })
    }

    /// Threads of ours that hold `n` blocks each, end, and leave the blocks to this one.
    fn threads(count: usize, n: usize) {
        let layout = Layout::from_size_align(3000, 16).unwrap();
        for i in 0..count {
            let blocks: Vec<usize> = std::thread::spawn(move || {
                (0..n)
                    .map(|_| {
                        // SAFETY: written within its size.
                        unsafe {
                            let p = MiMalloc.alloc(layout);
                            p.write_bytes(i as u8, layout.size());
                            p as usize
                        }
                    })
                    .collect()
            })
            .join()
            .unwrap();
            for p in blocks {
                // SAFETY: the block outlives its thread, and is freed once.
                unsafe {
                    let block = std::slice::from_raw_parts(p as *const u8, layout.size());
                    assert!(block.iter().all(|b| *b == i as u8), "a block of an ended thread changed");
                    MiMalloc.dealloc(p as *mut u8, layout);
                }
            }
        }
    }

    /// One test: what the allocator was told can't be taken back.
    #[test]
    fn told_of_the_start_it_keeps_memory() {
        // Other tests' blocks may take the place of a freed one, so more than one try.
        assert!((0..8).any(|_| state(round(1 << 20)) == MEM_FREE), "untold, a large block goes back at once");
        let before = time();
        threads(8, 8);

        // A block from before is freed after.
        let layout = Layout::from_size_align(1 << 20, 16).unwrap();
        // SAFETY: as in `round`.
        let old = unsafe { MiMalloc.alloc(layout) };
        let Start::Told(at) = tell() else { panic!("not told") };
        assert_eq!(tell(), Start::Knew, "only once");
        // SAFETY: as in `round`.
        unsafe {
            old.write_bytes(1, layout.size());
            MiMalloc.dealloc(old, layout);
        }

        for _ in 0..8 {
            let p = round(1 << 20);
            assert!((at..at + SIZE).contains(&p), "{p:#x} lies outside the arena");
            assert_eq!(state(p), MEM_COMMIT, "told, the memory is kept for the next block");
        }
        threads(64, 40);
        eprintln!("ns a round of 16 KiB, 256 KiB, 1 MiB: {before:?} untold, {:?} told", time());
    }

    #[test]
    fn the_arena_is_above_all_other_memory() {
        assert!(PLACES.start > 2 << 40, "our own views start at 2 TiB");
        assert!(PLACES.end < 1 << 47, "user addresses end there");
        assert_eq!(PLACES.start % SIZE, 0);
    }
}
