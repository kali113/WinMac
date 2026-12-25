//! Names a crash the title makes on purpose, in the crash report.
//!
//! The title's hang check ends the title by writing to address 0. The report of that is an access violation deep in the
//! title like any other, and players and their logs give it as a crash of its own. The check itself is on the stack
//! then: a return address inside the function whose code `WINMAC_NO_HANG_WATCHDOG` patches says what it was.

use std::sync::OnceLock;
use windows_sys::Win32::System::Diagnostics::Debug::{IMAGE_RUNTIME_FUNCTION_ENTRY, RtlLookupFunctionEntry};

struct KnownStop {
    /// Addresses inside the function that stops the title.
    sites: Vec<usize>,
    says: String,
}

static STOP: OnceLock<KnownStop> = OnceLock::new();

/// From now on the report of a write to address 0 made by the function that holds one of `sites` (or called by it) ends
/// with the line `says`.
pub fn name_stop(sites: Vec<usize>, says: impl Into<String>) {
    let _ = STOP.set(KnownStop { sites, says: says.into() });
}

/// The line for a crash with these `frames` (the faulting instruction, then return addresses), if it is the known one.
pub(crate) fn of(write_to: Option<usize>, frames: &[u64]) -> Option<&'static str> {
    let stop = STOP.get().filter(|_| write_to == Some(0))?;
    let functions: Vec<_> = stop.sites.iter().filter_map(|&site| function(site as u64)).collect();
    frames
        .iter()
        .enumerate()
        // A call that never returns can be a function's last instruction: its return address is the next function's.
        .filter_map(|(i, &pc)| function(pc.wrapping_sub(u64::from(i > 0))))
        .any(|f| functions.contains(&f))
        .then_some(stop.says.as_str())
}

/// The start of the function `pc` is in. A compiler may put parts of one apart; each part's unwind data then names the
/// part before it, down to the first.
fn function(pc: u64) -> Option<u64> {
    if !crate::crash::user_address(pc) {
        return None;
    }
    let mut image = 0;
    // SAFETY: looks up the function table entry covering `pc`, if any.
    let mut entry: *const IMAGE_RUNTIME_FUNCTION_ENTRY =
        unsafe { RtlLookupFunctionEntry(pc, &mut image, std::ptr::null_mut()) };
    if entry.is_null() {
        return None;
    }
    for _ in 0..16 {
        // SAFETY: `entry` is the loaded image's own, and so is its unwind info: version and flags, prologue size, count
        // of two-byte codes, frame register, the codes padded to an even count, then the chained entry if flagged.
        unsafe {
            let info = (image as usize + (*entry).Anonymous.UnwindInfoAddress as usize) as *const u8;
            const CHAINED: u8 = 4;
            if (info.read() >> 3) & CHAINED == 0 {
                break;
            }
            entry = info.add(4 + 2 * usize::from(info.add(2).read()).next_multiple_of(2)).cast();
        }
    }
    // SAFETY: as above.
    Some(image + u64::from(unsafe { std::ptr::addr_of!((*entry).BeginAddress).read_unaligned() }))
}
