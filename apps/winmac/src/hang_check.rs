//! Tells the crash report what the title's own hang check looks like (`winmac_loader::name_stop`).

/// The report's last line for it. What stalled is not known here, so the line says where to look.
const SAYS: &str = "this is the title's own hang check, not a fault of its code: it ends the title when no frame was \
     finished for about 30 seconds or a thread stood still. What stalled is in the lines before the end of the log. \
     WINMAC_NO_HANG_WATCHDOG=1 turns the check off; a stall that never ends then stays a frozen picture";

/// Names the check of the image at `base`, only where the bytes at every site are the ones the table knows.
pub fn name(base: usize, size: usize) {
    let (patches, _) = crate::tables::hang_watchdog(None);
    let known = patches.iter().all(|(rva, old, _)| {
        let at = *rva as usize;
        !old.is_empty()
            && at.checked_add(old.len()).is_some_and(|end| end <= size)
            // SAFETY: inside the mapped image (checked just before); only read.
            && unsafe { std::slice::from_raw_parts((base + at) as *const u8, old.len()) } == &old[..]
    });
    if known && !patches.is_empty() {
        winmac_loader::name_stop(patches.iter().map(|(rva, ..)| base + *rva as usize).collect(), SAYS);
    }
}
