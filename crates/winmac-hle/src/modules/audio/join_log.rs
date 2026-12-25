//! `WINMAC_XMA_JOINS=1`: logs where the title goes on with a sound in another XMA context, or in the same one
//! after disabling it. The console's decoder keeps the overlap of the last frame in the buffer of context word 8
//! and the title hands it on; ours starts from nothing there (see `joins` for what that sounds like), so this
//! finds out whether the title does it, and how loud the sound is then.
//!
//! The decoder leaves a mark in that buffer after each frame, where the console leaves the overlap. A context
//! enabled with a mark in its buffer was given another's, or its own again. Only the log reads it. It comes after
//! the mark of `carry`, so the two switches work together.

use super::*;

const WORDS: usize = 10;
const MAGIC: [u32; 2] = [0x4a6f_696e, 0x9e37_79b1];
const OFFSET: usize = carry::MARK_BYTES;
/// Joins logged one by one; the totals go on.
const LINES: u32 = 40;

pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WINMAC_XMA_JOINS").is_some_and(|v| v == "1"))
}

fn now_ms() -> u32 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u32
}

/// The input buffer in use and the next bit read from it.
fn position(context: Context) -> [u32; 2] {
    let input = if context.field(4, 31, 1) == 0 { 5 } else { 6 };
    [context.get(input), context.field(2, 0, 26)]
}

/// The state a frame leaves behind.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Mark {
    /// Which buffer it was written to: another one means the title copied it.
    buffer: u32,
    context: u32,
    at: [u32; 2],
    /// Whether the input had run out, so its tail was played.
    ended: bool,
    /// The loudest sample of the last frame.
    level: u32,
    ms: u32,
}

impl Mark {
    fn words(self) -> [u32; WORDS] {
        let mut w = [
            MAGIC[0],
            MAGIC[1],
            self.buffer,
            self.context,
            self.at[0],
            self.at[1],
            u32::from(self.ended),
            self.level,
            self.ms,
            0,
        ];
        w[WORDS - 1] = w[..WORDS - 1].iter().fold(0, |sum, &v| sum.rotate_left(5) ^ v);
        w
    }

    fn read(w: [u32; WORDS]) -> Option<Self> {
        let mark = Self {
            buffer: w[2],
            context: w[3],
            at: [w[4], w[5]],
            ended: w[6] != 0,
            level: w[7],
            ms: w[8],
        };
        (mark.words() == w).then_some(mark)
    }
}

/// After a frame, or the tail when the input ran out: marks the overlap buffer, if the title gave one.
pub(super) fn leave(context: Context, ended: bool, samples: &[i16]) {
    let buffer = context.get(8);
    let mark = Mark {
        buffer,
        context: context.0 as usize as u32,
        at: position(context),
        ended,
        level: samples.iter().map(|s| u32::from(s.unsigned_abs())).max().unwrap_or(0),
        ms: now_ms(),
    };
    let heap = HEAP.read().unwrap_or_else(|e| e.into_inner());
    heap.with_writable(buffer, OFFSET + WORDS * 4, Writer::Decoder, |at| {
        // SAFETY: inside a live block, whose writes this excludes.
        unsafe { at.add(OFFSET).cast::<[u32; WORDS]>().write_unaligned(mark.words()) }
    });
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Start {
    /// No overlap buffer, or none that is ours to read.
    NoBuffer,
    /// A buffer with no mark: a new sound.
    New,
    /// A mark the title copied here: the next piece of the sound that left it.
    Handed(Mark),
    /// The buffer's own mark, and the input goes on where it stopped: a sound taken up again.
    Resumed(Mark),
    /// The buffer's own mark, and other input: a new sound over an old buffer, or a next piece.
    LeftOver(Mark),
}

/// What a context that is being enabled goes on from. Never waits, as the title's mixer calls it: `None` while the
/// heap is being changed.
pub(super) fn start(context: Context) -> Option<Start> {
    let buffer = context.get(8);
    let heap = HEAP.try_read().ok()?;
    let words = heap.with_writable(buffer, OFFSET + WORDS * 4, Writer::Mixer, |at| {
        // SAFETY: inside a live block.
        unsafe { at.add(OFFSET).cast::<[u32; WORDS]>().read_unaligned() }
    });
    Some(match words.map(Mark::read) {
        None => Start::NoBuffer,
        Some(None) => Start::New,
        Some(Some(mark)) if mark.buffer != buffer => Start::Handed(mark),
        Some(Some(mark)) if mark.at == position(context) => Start::Resumed(mark),
        Some(Some(mark)) => Start::LeftOver(mark),
    })
}

/// Counts and logs a context being enabled.
pub(super) fn arrive(index: u32, context: Context) {
    static COUNTS: [AtomicU32; 6] = [const { AtomicU32::new(0) }; 6];
    static LOGGED: AtomicU32 = AtomicU32::new(0);
    static TOTALS_MS: AtomicU32 = AtomicU32::new(0);
    let Some(start) = start(context) else {
        return;
    };
    let skipped = context.field(1, 24, 3);
    let (kind, name, mark) = match start {
        Start::NoBuffer => (0, "", None),
        Start::New => (1, "", None),
        Start::Handed(mark) => (2, "handed on", Some(mark)),
        Start::Resumed(mark) => (3, "resumed", Some(mark)),
        Start::LeftOver(mark) => (4, "left over", Some(mark)),
    };
    COUNTS[kind].fetch_add(1, Ordering::Relaxed);
    if matches!(kind, 2 | 3) && skipped == 0 {
        COUNTS[5].fetch_add(1, Ordering::Relaxed);
    }
    let now = now_ms();
    if let Some(mark) = mark
        && LOGGED.fetch_add(1, Ordering::Relaxed) < LINES
    {
        tracing::info!(
            kind = name,
            index,
            skipped_subframes = skipped,
            level = mark.level,
            input_ended = mark.ended,
            gap_ms = now.wrapping_sub(mark.ms),
            from_bit = mark.at[1],
            at_bit = context.field(2, 0, 26),
            same_input = mark.at[0] == position(context)[0],
            "XMA join"
        );
    }
    let last = TOTALS_MS.load(Ordering::Relaxed);
    if now.wrapping_sub(last) >= 10_000
        && TOTALS_MS.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_ok()
    {
        let [no_buffer, new, handed_on, resumed, left_over, from_nothing] =
            COUNTS.each_ref().map(|c| c.load(Ordering::Relaxed));
        let went_on = carry::went_on();
        tracing::info!(no_buffer, new, handed_on, resumed, left_over, from_nothing, went_on, "XMA joins so far");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Other tests change the heap meanwhile.
    fn start(context: Context) -> Start {
        loop {
            if let Some(start) = super::start(context) {
                return start;
            }
            std::thread::yield_now();
        }
    }

    #[test]
    fn marks_tell_a_copied_buffer_from_a_kept_one() {
        let (mut memory, mut apu) = (std::ptr::null_mut(), 0);
        assert_eq!(ApuAlloc(&mut memory, &mut apu, 0x400, 0x100, 1), S_OK);
        let mut words = [[0u32; 16]; 2];
        let [a, b] = words.each_mut().map(|w| Context(w.as_mut_ptr()));
        assert_eq!(start(a), Start::NoBuffer);
        leave(a, false, &[1]);
        for (context, buffer) in [(a, apu), (b, apu + 0x200)] {
            context.set(5, 0x800);
            context.set(8, buffer);
            assert_eq!(start(context), Start::New);
        }

        a.set(2, 777);
        leave(a, true, &[3, i16::MIN, 5]);
        assert_eq!(start(b), Start::New, "nothing copied yet");
        let Start::Resumed(mark) = start(a) else { panic!("{:?}", start(a)) };
        assert_eq!((mark.level, mark.ended, mark.at), (32_768, true, [0x800, 777]));
        a.set(2, 32);
        assert_eq!(start(a), Start::LeftOver(mark));

        // The title copies the buffer to the next context's.
        // SAFETY: both halves of the allocation.
        unsafe { std::ptr::copy_nonoverlapping(memory.cast::<u8>(), memory.cast::<u8>().add(0x200), 0x200) };
        assert_eq!(start(b), Start::Handed(mark));
        // A buffer cleared or written over is a new sound's.
        // SAFETY: in the second half's mark.
        unsafe { memory.cast::<u8>().add(0x218).write(0xa5) };
        assert_eq!(start(b), Start::New);
        // A buffer too short for a mark at its end is left alone.
        b.set(8, apu + 0x3fc);
        leave(b, false, &[1]);
        assert_eq!(start(b), Start::NoBuffer);
        // SAFETY: the allocation's last word.
        assert_eq!(unsafe { memory.cast::<u32>().add(0xff).read() }, 0);
        ApuFree(memory);
    }
}
