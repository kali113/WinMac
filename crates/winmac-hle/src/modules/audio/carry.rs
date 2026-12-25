//! `WINMAC_XMA_CARRY=1`: a sound that goes on in another XMA context goes on without a break.
//!
//! The console's decoder keeps the overlap of a context's last frame in the buffer of word 8, and the title hands
//! that buffer, or a copy of it, to the voice's next context. With the switch, a context whose input runs out keeps
//! its decoder's overlap here instead of playing it as a tail, and leaves a mark in the buffer that names it. A
//! context that finds the mark goes on from there. The title sizes the buffer for the console's own state, not for
//! ours, so only the mark goes in.
//!
//! shortcut: a voice that ends for good on a context with an overlap buffer loses the tail, half a frame (5.3 ms at
//! 48 kHz). A context disabled before its input ran out leaves no mark: the next one starts from nothing, as
//! without the switch.
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).

use super::*;

/// The mark: this, then the key of what is kept.
const MAGIC: [u8; 8] = *b"WMcarry1";
pub(super) const MARK_BYTES: usize = 16;
/// Overlaps kept at most, one for each context the title asks for (about 2 KiB each in stereo). Past this the
/// oldest goes: its voice never went on.
const KEPT: usize = 512;

pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = tests::FORCED.get() {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WINMAC_XMA_CARRY").is_some_and(|v| v == "1"))
}

struct Kept {
    /// Keys only grow, so the first is the oldest.
    next: u64,
    /// With the sample rate field of the context that left it.
    by_key: BTreeMap<u64, (u32, xma::Carry)>,
}

// Taken inside `HEAP`, never around it. Also serializes marks, which two decoders could write to one buffer.
static CARRIES: Mutex<Kept> = Mutex::new(Kept { next: 1, by_key: BTreeMap::new() });
/// Contexts that went on from another, for `join_log`.
static WENT_ON: AtomicU32 = AtomicU32::new(0);

pub(super) fn went_on() -> u32 {
    WENT_ON.load(Ordering::Relaxed)
}

/// The contexts are released: no mark goes on into those allocated after.
pub(super) fn forget_all() {
    lock(&CARRIES).by_key.clear();
}

/// Runs `with` on the mark's place in the context's overlap buffer; `None` without a buffer in the heap.
fn at_mark<T>(context: Context, with: impl FnOnce(&mut [u8; MARK_BYTES]) -> T) -> Option<T> {
    let heap = HEAP.read().unwrap_or_else(|e| e.into_inner());
    heap.with_writable(context.get(8), MARK_BYTES, Writer::Decoder, |at| {
        // SAFETY: inside a live block whose writes and pins this excludes; the title leaves the buffer of an
        // enabled context to the decoder.
        with(unsafe { &mut *at.cast::<[u8; MARK_BYTES]>() })
    })
}

fn key(mark: &[u8; MARK_BYTES]) -> Option<u64> {
    let (magic, key) = mark.split_at(8);
    (magic == MAGIC).then(|| u64::from_le_bytes(key.try_into().unwrap()))
}

/// Keeps the decoder's overlap for the voice's next context; false when there is no buffer to hand on.
pub(super) fn save(context: Context, decoder: &xma::Decoder) -> bool {
    at_mark(context, |mark| {
        let mut carries = lock(&CARRIES);
        // One already named here was never gone on from.
        if let Some(old) = key(mark) {
            carries.by_key.remove(&old);
        }
        let new = carries.next;
        carries.next += 1;
        carries.by_key.insert(new, (context.field(1, 27, 2), decoder.carry()));
        if carries.by_key.len() > KEPT {
            carries.by_key.pop_first();
        }
        mark[..8].copy_from_slice(&MAGIC);
        mark[8..].copy_from_slice(&new.to_le_bytes());
    })
    .is_some()
}

/// Lets a new decoder go on from the overlap that the context's buffer names, once: the mark is cleared. False, and
/// the decoder starts from nothing, without a mark or when it is of other channels or another rate.
pub(super) fn resume(context: Context, decoder: &mut xma::Decoder) -> bool {
    let carry = at_mark(context, |mark| {
        let key = key(mark)?;
        mark.fill(0);
        lock(&CARRIES).by_key.remove(&key)
    });
    let went_on = matches!(carry.flatten(), Some((rate, carry))
        if rate == context.field(1, 27, 2) && decoder.resume(&carry));
    WENT_ON.fetch_add(u32::from(went_on), Ordering::Relaxed);
    went_on
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        /// The switch as a test wants it, on its own thread.
        pub(in super::super) static FORCED: Cell<Option<bool>> = const { Cell::new(None) };
    }

    /// A 48 kHz mono context with its overlap buffer at `buffer`.
    fn context(words: &mut [u32; 16], buffer: u32) -> Context {
        let context = Context(words.as_mut_ptr());
        context.set(1, 3 << 27);
        context.set(8, buffer);
        context
    }

    #[test]
    fn a_mark_is_gone_on_from_once_and_only_by_its_own_kind() {
        let _serial = lock(&super::super::tests::CONTEXT_TESTS);
        let (mut memory, mut apu) = (std::ptr::null_mut(), 0);
        assert_eq!(ApuAlloc(&mut memory, &mut apu, 0x100, 0x100, 1), S_OK);
        // SAFETY: the block just allocated.
        unsafe { memory.cast::<u8>().write_bytes(0x55, 0x100) };
        let decoder = |channels| xma::Decoder::new(channels, 48_000);
        let mut words = [0u32; 16];
        let a = context(&mut words, apu);

        assert!(!resume(a, &mut decoder(1)), "no mark yet");
        assert!(save(a, &decoder(1)));
        // SAFETY: as above.
        let bytes = unsafe { std::slice::from_raw_parts(memory.cast::<u8>(), 0x100) }.to_vec();
        assert!(bytes[MARK_BYTES..].iter().all(|&b| b == 0x55), "written past the mark");
        assert!(resume(a, &mut decoder(1)));
        assert!(!resume(a, &mut decoder(1)), "once");

        assert!(save(a, &decoder(1)));
        assert!(!resume(a, &mut decoder(2)), "other channels");
        assert!(save(a, &decoder(1)));
        a.set(1, 0);
        assert!(!resume(a, &mut decoder(1)), "another rate");

        // The oldest goes when there are too many, and its mark then names nothing.
        a.set(1, 3 << 27);
        forget_all();
        assert!(save(a, &decoder(1)));
        let mut words = [0u32; 16];
        let b = context(&mut words, apu + 0x80);
        for _ in 0..KEPT {
            // SAFETY: the second half, as a title that reuses the buffer for something else.
            unsafe { memory.cast::<u8>().add(0x80).write_bytes(0, MARK_BYTES) };
            assert!(save(b, &decoder(1)));
        }
        assert_eq!(lock(&CARRIES).by_key.len(), KEPT);
        assert!(!resume(a, &mut decoder(1)), "dropped");
        assert!(resume(b, &mut decoder(1)), "the newest is there");

        assert!(save(b, &decoder(1)));
        forget_all();
        assert!(!resume(b, &mut decoder(1)), "released with the contexts");

        // No room for a mark, or no buffer: the tail is played as before.
        a.set(8, apu + 0xf8);
        assert!(!save(a, &decoder(1)));
        a.set(8, 0);
        assert!(!save(a, &decoder(1)));
        ApuFree(memory);
    }
}
