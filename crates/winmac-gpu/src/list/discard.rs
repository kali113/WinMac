//! `WINMAC_METAL_DISCARD_LOADS`: render passes that need not load what the title threw away.
//!
//! A pass loads its targets into tile memory unless a clear says otherwise. When the title takes a texture out of
//! the undefined layout into a target's layout with `D3D12_TEXTURE_BARRIER_FLAG_DISCARD`, what the texture held is
//! gone by its own word, and the load brings nothing. `1` leaves such loads out (the load action is "don't
//! care"), `count` only counts them, and `check` clears them to a colour nobody misses (magenta; an odd depth),
//! which shows on the screen whatever a pass wrongly took for thrown away.
//!
//! `2` (`check2`) also takes the undefined layout without the flag. Microsoft's enhanced barrier specification says
//! of it that "the previous layout is irrelevant or undefined" and that such a texture "clearly does not have
//! meaningful data"; a record that is undefined before and after is only about memory and never taken.
//!
//! What was thrown away is kept per list ([`Discards`]) from the barrier to the first pass on it, and forgotten
//! whenever anything else could have written in between. A load left out in error loses a picture, a load kept in
//! error costs a little time: every doubt keeps the load.

use std::sync::atomic::{AtomicU64, Ordering};

/// What the switch asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    Off,
    /// Counted; the GPU's work is as without the switch.
    Count,
    Leave,
    /// Cleared to an odd colour in place of loaded.
    Check,
}

/// The switch: what to do, and whether the undefined layout is enough without the flag.
pub(crate) fn mode() -> (Act, bool) {
    #[cfg(test)]
    if let Some(mode) = TEST_MODE.get() {
        return mode;
    }
    static MODE: std::sync::LazyLock<(Act, bool)> = std::sync::LazyLock::new(|| {
        let v = std::env::var("WINMAC_METAL_DISCARD_LOADS").unwrap_or_default();
        let mode = parse(&v);
        if mode.0 != Act::Off {
            tracing::info!(?mode, "WINMAC_METAL_DISCARD_LOADS: loads of targets the title threw away");
        }
        mode
    });
    *MODE
}

#[cfg(test)]
thread_local! {
    /// The switch for a test of the recorder on this thread.
    pub(crate) static TEST_MODE: std::cell::Cell<Option<(Act, bool)>> = const { std::cell::Cell::new(None) };
}

fn parse(v: &str) -> (Act, bool) {
    match v.trim() {
        "count" => (Act::Count, false),
        "1" => (Act::Leave, false),
        "2" => (Act::Leave, true),
        "check" => (Act::Check, false),
        "check2" => (Act::Check, true),
        _ => (Act::Off, false),
    }
}

/// `D3D12_BARRIER_LAYOUT_UNDEFINED`.
const UNDEFINED: u32 = u32::MAX;
const RENDER_TARGET: u32 = 2;
const DEPTH_STENCIL_WRITE: u32 = 4;
/// `D3D12_BARRIER_ACCESS_NO_ACCESS`.
const NO_ACCESS: u32 = 0x8000_0000;
/// `D3D12_TEXTURE_BARRIER_FLAG_DISCARD`.
const FLAG_DISCARD: u32 = 1;

/// The parts of a `D3D12_TEXTURE_BARRIER` read here: the access before (+8), the layouts before and after (+16,
/// +20), the subresource range (+32, six words) and the flags (+56). The sync and access words before them and the
/// resource at +24 are read by the barrier itself.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Record {
    pub access_before: u32,
    pub before: u32,
    pub after: u32,
    pub range: [u32; 6],
    pub flags: u32,
}

impl Record {
    pub(crate) const BYTES: usize = 64;

    /// # Safety
    /// `at` is a `D3D12_TEXTURE_BARRIER`'s 64 bytes.
    pub(crate) unsafe fn read(at: *const u8) -> Self {
        // SAFETY: every offset below is inside the 64 bytes.
        let word = |offset: usize| unsafe { at.add(offset).cast::<u32>().read_unaligned() };
        Record {
            access_before: word(8),
            before: word(16),
            after: word(20),
            range: std::array::from_fn(|i| word(32 + 4 * i)),
            flags: word(56),
        }
    }

    /// Whether what the range held is gone after this record.
    pub(crate) fn throws_away(&self, unflagged: bool) -> bool {
        self.before == UNDEFINED
            && self.after != UNDEFINED
            && (self.flags & FLAG_DISCARD != 0 || (unflagged && self.access_before == NO_ACCESS))
    }

    /// Whether the texture is a target afterwards: the next use the range is made ready for is a pass.
    fn for_target(&self) -> bool {
        matches!(self.after, RENDER_TARGET | DEPTH_STENCIL_WRITE)
    }
}

/// A texture's subresources: mip levels, array slices, planes (depth and stencil).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shape {
    pub levels: u32,
    pub slices: u32,
    pub planes: u32,
}

/// Levels, slices and planes, each from the first up to and without the second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Part {
    pub levels: (u32, u32),
    pub slices: (u32, u32),
    pub planes: (u32, u32),
}

fn meets(a: (u32, u32), b: (u32, u32)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

fn inside(a: (u32, u32), whole: (u32, u32)) -> bool {
    whole.0 <= a.0 && a.1 <= whole.1
}

impl Part {
    /// All of it.
    pub(crate) fn whole(s: Shape) -> Self {
        Part { levels: (0, s.levels), slices: (0, s.slices), planes: (0, s.planes) }
    }

    /// A pass's attachment: one level, `layers` slices from `slice`, one plane.
    pub(crate) fn target(level: u32, slice: u32, layers: u32, plane: u32) -> Self {
        Part { levels: (level, level + 1), slices: (slice, slice + layers.max(1)), planes: (plane, plane + 1) }
    }

    fn overlaps(&self, other: &Part) -> bool {
        meets(self.levels, other.levels) && meets(self.slices, other.slices) && meets(self.planes, other.planes)
    }

    /// Whether each of its subresources is in one of `parts`.
    fn within(&self, parts: &[Part]) -> bool {
        (self.levels.0..self.levels.1).all(|level| {
            (self.slices.0..self.slices.1).all(|slice| {
                (self.planes.0..self.planes.1).all(|plane| {
                    let one = Part::target(level, slice, 1, plane);
                    parts.iter().any(|p| p.covers(&one))
                })
            })
        })
    }

    fn covers(&self, other: &Part) -> bool {
        inside(other.levels, self.levels) && inside(other.slices, self.slices) && inside(other.planes, self.planes)
    }
}

/// The subresources a `D3D12_BARRIER_SUBRESOURCE_RANGE` names: with no level count its first word is one
/// subresource's index, or all of them (`0xffffffff`); else first and count of levels, slices and planes. `None`
/// for a range that names nothing the texture has.
pub(crate) fn part(range: &[u32; 6], s: Shape) -> Option<Part> {
    let [first, levels, first_slice, slices, first_plane, planes] = *range;
    if levels == 0 {
        if first == u32::MAX {
            return Some(Part::whole(s));
        }
        let (level, rest) = (first % s.levels.max(1), first / s.levels.max(1));
        let (slice, plane) = (rest % s.slices.max(1), rest / s.slices.max(1));
        return (plane < s.planes).then(|| Part::target(level, slice, 1, plane));
    }
    let cut = |first: u32, count: u32, all: u32| {
        let end = first.saturating_add(count).min(all);
        (first < end).then_some((first, end))
    };
    Some(Part {
        levels: cut(first, levels, s.levels)?,
        slices: cut(first_slice, slices, s.slices)?,
        planes: cut(first_plane, planes, s.planes)?,
    })
}

/// Why a pass loads a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// Nothing in this list said it was thrown away.
    NotSaid,
    /// Only some of the slices the pass draws into were.
    Part,
    /// An earlier pass has drawn into it since.
    Drawn,
    /// A later barrier named it.
    Barrier,
    /// A barrier about everything, or one not read, a wait or a pipeline sync.
    Everything,
    /// A clear, a copy, an upscale, a dispatch or draw reading it, or a write through a view.
    Used,
}

struct Entry<T> {
    /// The Metal texture, kept so that its handle names nothing else meanwhile.
    _keep: T,
    texture: u64,
    resource: usize,
    part: Part,
    /// What passes have drawn into since.
    drawn: Vec<Part>,
    /// Dispatches recorded since: D3D12 allows none to touch a texture in a target's layout.
    dispatches: bool,
}

/// What a list's title has thrown away and no pass has drawn into yet.
pub(crate) struct Discards<T> {
    entries: Vec<Entry<T>>,
    /// Textures forgotten since the list began, for the counters.
    forgotten: Vec<(u64, Why)>,
}

impl<T> Default for Discards<T> {
    fn default() -> Self {
        Self { entries: Vec::new(), forgotten: Vec::new() }
    }
}

/// Textures kept at once; the oldest makes room.
const KEPT: usize = 32;

impl<T> Discards<T> {
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn holds(&self, texture: u64) -> bool {
        self.entries.iter().any(|e| e.texture == texture)
    }

    fn forget(&mut self, why: Why, gone: impl Fn(&Entry<T>) -> bool) {
        let forgotten = &mut self.forgotten;
        self.entries.retain(|e| {
            let gone = gone(e);
            if gone {
                forgotten.retain(|f| f.0 != e.texture);
                if forgotten.len() == KEPT {
                    forgotten.remove(0);
                }
                forgotten.push((e.texture, why));
            }
            !gone
        });
    }

    /// A barrier record names `range` of a texture of `shape`. A 3D texture's planes are no subresources: its
    /// record only makes earlier ones void.
    pub(crate) fn barrier(
        &mut self,
        record: &Record,
        unflagged: bool,
        (keep, texture, resource): (T, u64, usize),
        shape: Shape,
        volume: bool,
    ) {
        let named = part(&record.range, shape);
        // A range that cannot be told is about all of it.
        let about = named.unwrap_or_else(|| Part::whole(shape));
        self.forget(Why::Barrier, |e| e.texture == texture && e.part.overlaps(&about));
        if volume || !record.for_target() || !record.throws_away(unflagged) {
            return;
        }
        let Some(part) = named else { return };
        if self.entries.len() == KEPT {
            self.entries.remove(0);
            COUNTS.crowded.fetch_add(1, Ordering::Relaxed);
        }
        self.entries.push(Entry { _keep: keep, texture, resource, part, drawn: Vec::new(), dispatches: false });
    }

    /// Something not about named textures alone.
    pub(crate) fn everything(&mut self) {
        self.forget(Why::Everything, |_| true);
    }

    /// `texture` was read or written by something that is no pass's target.
    pub(crate) fn used(&mut self, texture: u64) {
        self.forget(Why::Used, |e| e.texture == texture);
    }

    /// As [`Discards::used`], by the title's resource.
    pub(crate) fn used_resource(&mut self, resource: usize) {
        self.forget(Why::Used, |e| e.resource == resource);
    }

    pub(crate) fn dispatched(&mut self) {
        self.entries.iter_mut().for_each(|e| e.dispatches = true);
    }

    /// A pass opens on `target` of `texture`: whether what it held was thrown away, and if so whether a dispatch
    /// ran since. The pass draws into it whichever the answer.
    pub(crate) fn pass(&mut self, texture: u64, target: Part) -> Result<bool, Why> {
        let mut answer = Err(self.forgotten.iter().find(|f| f.0 == texture).map_or(Why::NotSaid, |f| f.1));
        for e in self.entries.iter_mut().filter(|e| e.texture == texture && e.part.overlaps(&target)) {
            answer = if e.drawn.iter().any(|d| d.overlaps(&target)) {
                Err(Why::Drawn)
            } else if e.part.covers(&target) {
                Ok(e.dispatches)
            } else {
                Err(Why::Part)
            };
            e.drawn.push(target);
        }
        // Drawn into whole, it has no more to say: with nothing left, barriers look no textures up.
        self.forget(Why::Drawn, |e| e.texture == texture && e.part.within(&e.drawn));
        answer
    }

    /// The load action (0 load, 1 clear, 2 don't care) of a pass's attachment of `bytes` that has `load` so far.
    pub(crate) fn load(&mut self, act: Act, texture: u64, target: Part, load: u8, bytes: u64) -> u8 {
        let answer = self.pass(texture, target);
        note_target((load == 0).then_some(answer), bytes);
        match (load, answer, act) {
            (0, Ok(_), Act::Leave) => 2,
            (0, Ok(_), Act::Check) => 1,
            _ => load,
        }
    }

    /// The list or its segment ends.
    pub(crate) fn end(&mut self) {
        let unused = self.entries.iter().filter(|e| e.drawn.is_empty()).count();
        if unused != 0 {
            add(&COUNTS.list_end, unused as u64);
        }
        self.entries.clear();
        self.forgotten.clear();
    }
}

/// Counters, nothing without the switch.
struct Counts {
    undefined: AtomicU64,
    flagged: AtomicU64,
    /// Records that count as thrown away, by the layout after: target, depth, unordered access, others.
    after: [AtomicU64; 4],
    left: [AtomicU64; 2],
    after_dispatch: AtomicU64,
    kept: [AtomicU64; 6],
    kept_bytes: AtomicU64,
    clears: AtomicU64,
    stored_bytes: AtomicU64,
    crowded: AtomicU64,
    list_end: AtomicU64,
    depth_whole: AtomicU64,
}

static COUNTS: Counts = Counts {
    undefined: AtomicU64::new(0),
    flagged: AtomicU64::new(0),
    after: [const { AtomicU64::new(0) }; 4],
    left: [const { AtomicU64::new(0) }; 2],
    after_dispatch: AtomicU64::new(0),
    kept: [const { AtomicU64::new(0) }; 6],
    kept_bytes: AtomicU64::new(0),
    clears: AtomicU64::new(0),
    stored_bytes: AtomicU64::new(0),
    crowded: AtomicU64::new(0),
    list_end: AtomicU64::new(0),
    depth_whole: AtomicU64::new(0),
};

fn add(counter: &AtomicU64, n: u64) {
    counter.fetch_add(n, Ordering::Relaxed);
}

/// Counts a texture record of a barrier group.
pub(crate) fn note_record(record: &Record, unflagged: bool) {
    if record.before != UNDEFINED {
        return;
    }
    add(&COUNTS.undefined, 1);
    if record.flags & FLAG_DISCARD != 0 {
        add(&COUNTS.flagged, 1);
    }
    if record.throws_away(unflagged) {
        let i = match record.after {
            RENDER_TARGET => 0,
            DEPTH_STENCIL_WRITE => 1,
            3 => 2,
            _ => 3,
        };
        add(&COUNTS.after[i], 1);
    }
}

/// Counts a whole depth texture thrown away: its two sides are then taken to agree and no copy between them is made.
pub(crate) fn note_depth_whole() {
    add(&COUNTS.depth_whole, 1);
}

/// Counts an attachment of `bytes`: cleared (`None`), or loaded or not as [`Discards::pass`] said.
fn note_target(answer: Option<Result<bool, Why>>, bytes: u64) {
    add(&COUNTS.stored_bytes, bytes);
    match answer {
        None => add(&COUNTS.clears, 1),
        Some(Ok(dispatched)) => {
            add(&COUNTS.left[0], 1);
            add(&COUNTS.left[1], bytes);
            add(&COUNTS.after_dispatch, u64::from(dispatched));
        }
        Some(Err(why)) => {
            add(&COUNTS.kept[why as usize], 1);
            add(&COUNTS.kept_bytes, bytes);
        }
    }
}

/// The counters a frame since the last call.
pub(crate) fn log(frames: f64) {
    if mode().0 == Act::Off {
        return;
    }
    let a_frame = |c: &AtomicU64| format!("{:.1}", c.swap(0, Ordering::Relaxed) as f64 / frames);
    let mib = |c: &AtomicU64| format!("{:.1}", c.swap(0, Ordering::Relaxed) as f64 / frames / 1048576.0);
    let list = |c: &[AtomicU64]| c.iter().map(a_frame).collect::<Vec<_>>().join("/");
    let c = &COUNTS;
    tracing::info!(
        undefined = a_frame(&c.undefined),
        flagged = a_frame(&c.flagged),
        to_target_depth_unordered_other = list(&c.after),
        left_out = a_frame(&c.left[0]),
        left_out_mib = mib(&c.left[1]),
        left_out_after_a_dispatch = a_frame(&c.after_dispatch),
        kept_not_said_part_drawn_barrier_everything_used = list(&c.kept),
        kept_mib = mib(&c.kept_bytes),
        cleared = a_frame(&c.clears),
        stored_mib = mib(&c.stored_bytes),
        unused_at_list_end = a_frame(&c.list_end),
        crowded_out = a_frame(&c.crowded),
        whole_depth = a_frame(&c.depth_whole),
        "metal discard loads (WINMAC_METAL_DISCARD_LOADS), a frame: barrier records out of the undefined layout and those with the discard flag, those taken by the layout after, loads left out (or that would be, with count), loads kept by reason, clears, stores"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [u32; 6] = [u32::MAX, 0, 0, 0, 0, 0];
    const COLOUR: Shape = Shape { levels: 3, slices: 4, planes: 1 };
    const DEPTH: Shape = Shape { levels: 1, slices: 4, planes: 2 };
    const A: u64 = 0xa;
    const B: u64 = 0xb;

    fn thrown(after: u32, range: [u32; 6]) -> Record {
        Record { access_before: NO_ACCESS, before: UNDEFINED, after, range, flags: FLAG_DISCARD }
    }

    fn kept(after: u32, range: [u32; 6]) -> Record {
        Record { access_before: 0x80, before: 6, after, range, flags: 0 }
    }

    fn say(d: &mut Discards<()>, texture: u64, r: Record, s: Shape) {
        d.barrier(&r, false, ((), texture, texture as usize + 0x1000), s, false);
    }

    fn with_a() -> Discards<()> {
        let mut d = Discards::default();
        say(&mut d, A, thrown(RENDER_TARGET, ALL), COLOUR);
        d
    }

    const TARGET: Part = Part { levels: (0, 1), slices: (0, 4), planes: (0, 1) };

    #[test]
    fn the_switch_takes_only_its_own_words() {
        assert_eq!(parse(""), (Act::Off, false));
        assert_eq!(parse("0"), (Act::Off, false));
        assert_eq!(parse("on"), (Act::Off, false));
        assert_eq!(parse("count"), (Act::Count, false));
        assert_eq!(parse(" 1 "), (Act::Leave, false));
        assert_eq!(parse("2"), (Act::Leave, true));
        assert_eq!(parse("check"), (Act::Check, false));
        assert_eq!(parse("check2"), (Act::Check, true));
    }

    /// The offsets against the D3D12 bindings' own structure.
    #[test]
    fn a_record_is_read_as_d3d12_lays_it_out() {
        use windows::Win32::Graphics::Direct3D12::*;
        assert_eq!(size_of::<D3D12_TEXTURE_BARRIER>(), Record::BYTES);
        assert_eq!(std::mem::offset_of!(D3D12_TEXTURE_BARRIER, pResource), 24);
        assert_eq!(D3D12_BARRIER_LAYOUT_UNDEFINED.0 as u32, UNDEFINED);
        assert_eq!(D3D12_BARRIER_LAYOUT_RENDER_TARGET.0 as u32, RENDER_TARGET);
        assert_eq!(D3D12_BARRIER_LAYOUT_DEPTH_STENCIL_WRITE.0 as u32, DEPTH_STENCIL_WRITE);
        assert_eq!(D3D12_TEXTURE_BARRIER_FLAG_DISCARD.0 as u32, FLAG_DISCARD);
        assert_eq!(D3D12_BARRIER_ACCESS_NO_ACCESS.0 as u32, NO_ACCESS);
        let b = D3D12_TEXTURE_BARRIER {
            AccessBefore: D3D12_BARRIER_ACCESS_NO_ACCESS,
            LayoutBefore: D3D12_BARRIER_LAYOUT_UNDEFINED,
            LayoutAfter: D3D12_BARRIER_LAYOUT_DEPTH_STENCIL_WRITE,
            Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE {
                IndexOrFirstMipLevel: 1,
                NumMipLevels: 2,
                FirstArraySlice: 3,
                NumArraySlices: 4,
                FirstPlane: 5,
                NumPlanes: 6,
            },
            Flags: D3D12_TEXTURE_BARRIER_FLAG_DISCARD,
            ..Default::default()
        };
        // SAFETY: a whole record.
        let r = unsafe { Record::read((&raw const b).cast()) };
        assert_eq!((r.access_before, r.before, r.after, r.flags), (NO_ACCESS, UNDEFINED, DEPTH_STENCIL_WRITE, 1));
        assert_eq!(r.range, [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn a_range_names_its_subresources() {
        assert_eq!(part(&ALL, DEPTH), Some(Part::whole(DEPTH)));
        // One index: level 1 of slice 2 (2 * 3 + 1), then the stencil plane of slice 3 (4 + 3).
        assert_eq!(part(&[7, 0, 9, 9, 9, 9], COLOUR), Some(Part::target(1, 2, 1, 0)));
        assert_eq!(part(&[7, 0, 0, 0, 0, 0], DEPTH), Some(Part::target(0, 3, 1, 1)));
        assert_eq!(part(&[12, 0, 0, 0, 0, 0], COLOUR), None, "past the last");
        let some = Part { levels: (1, 3), slices: (2, 4), planes: (0, 1) };
        assert_eq!(part(&[1, 2, 2, 2, 0, 1], COLOUR), Some(some));
        assert_eq!(part(&[1, u32::MAX, 2, u32::MAX, 0, 1], COLOUR), Some(some), "cut to the texture");
        for none in [[0, 1, 0, 0, 0, 1], [0, 1, 0, 1, 0, 0], [3, 1, 0, 1, 0, 1], [0, 1, 4, 1, 0, 1]] {
            assert_eq!(part(&none, COLOUR), None);
        }
    }

    #[test]
    fn only_a_discard_out_of_the_undefined_layout_throws_away() {
        let flagged = thrown(RENDER_TARGET, ALL);
        assert!(flagged.throws_away(false));
        assert!(!Record { before: RENDER_TARGET, ..flagged }.throws_away(true), "the flag needs the undefined layout");
        assert!(!Record { after: UNDEFINED, ..flagged }.throws_away(true), "undefined on both sides is about memory only");
        let bare = Record { flags: 0, ..flagged };
        assert!(!bare.throws_away(false));
        assert!(bare.throws_away(true));
        assert!(!Record { access_before: 8, ..bare }.throws_away(true));
    }

    #[test]
    fn a_target_thrown_away_is_not_loaded_once() {
        let mut d = with_a();
        assert_eq!(d.pass(B, TARGET), Err(Why::NotSaid));
        assert_eq!(d.pass(A, TARGET), Ok(false));
        assert_eq!(d.pass(A, TARGET), Err(Why::Drawn), "the pass that follows loads what this one drew");
        assert_eq!(d.pass(A, Part::target(1, 0, 4, 0)), Ok(false), "another level was not drawn into");
    }

    #[test]
    fn a_clear_wins_and_count_changes_nothing() {
        for (act, load) in [(Act::Leave, 2), (Act::Check, 1), (Act::Count, 0)] {
            let mut d = with_a();
            assert_eq!(d.load(act, A, TARGET, 0, 64), load);
            assert_eq!(d.load(act, A, TARGET, 0, 64), 0, "once");
            let mut d = with_a();
            assert_eq!(d.load(act, A, TARGET, 1, 64), 1, "a clear stays a clear");
            assert_eq!(d.load(act, A, TARGET, 0, 64), 0, "and uses it up");
        }
    }

    /// A shadow map's slices, each drawn by a pass of its own.
    #[test]
    fn slices_are_used_up_one_by_one() {
        let mut d = Discards::default();
        say(&mut d, A, thrown(DEPTH_STENCIL_WRITE, ALL), DEPTH);
        for slice in 0..4 {
            assert_eq!(d.pass(A, Part::target(0, slice, 1, 0)), Ok(false));
            assert_eq!(d.pass(A, Part::target(0, slice, 1, 1)), Ok(false), "the stencil plane by itself");
        }
        assert_eq!(d.pass(A, Part::target(0, 2, 1, 0)), Err(Why::Drawn));
    }

    /// Nothing is left to look textures up for once every slice and plane was drawn into.
    #[test]
    fn what_is_drawn_whole_is_done_with() {
        let mut d = Discards::default();
        say(&mut d, A, thrown(DEPTH_STENCIL_WRITE, ALL), DEPTH);
        for level in 0..DEPTH.levels {
            for slice in 0..DEPTH.slices {
                for plane in 0..DEPTH.planes {
                    assert!(!d.is_empty());
                    assert_eq!(d.pass(A, Part::target(level, slice, 1, plane)), Ok(false));
                }
            }
        }
        assert!(d.is_empty());
        assert_eq!(d.pass(A, Part::target(0, 0, 1, 0)), Err(Why::Drawn));
        // Thrown away again: said anew.
        say(&mut d, A, thrown(DEPTH_STENCIL_WRITE, ALL), DEPTH);
        assert_eq!(d.pass(A, Part::target(0, 0, 1, 0)), Ok(false));
    }

    #[test]
    fn a_later_barrier_on_it_keeps_the_load() {
        let mut d = with_a();
        say(&mut d, A, kept(RENDER_TARGET, ALL), COLOUR);
        assert_eq!(d.pass(A, TARGET), Err(Why::Barrier));
        // To a shader's layout, even if thrown away: a shader writes it then.
        let mut d = with_a();
        say(&mut d, A, thrown(3, ALL), COLOUR);
        assert_eq!(d.pass(A, TARGET), Err(Why::Barrier));
        // One slice of it is enough, a level the pass does not draw into is too (the entry goes whole).
        let mut d = with_a();
        say(&mut d, A, kept(6, [0, 1, 3, 1, 0, 1]), COLOUR);
        assert_eq!(d.pass(A, TARGET), Err(Why::Barrier));
        // A range that cannot be told is about all of it.
        let mut d = with_a();
        say(&mut d, A, thrown(RENDER_TARGET, [0, 1, 0, 0, 0, 1]), COLOUR);
        assert_eq!(d.pass(A, TARGET), Err(Why::Barrier));
        // Another texture's changes nothing, nor does another part of the same texture.
        let mut d = Discards::default();
        say(&mut d, A, thrown(RENDER_TARGET, [0, 1, 0, 2, 0, 1]), COLOUR);
        say(&mut d, B, kept(6, ALL), COLOUR);
        say(&mut d, A, kept(6, [0, 1, 2, 2, 0, 1]), COLOUR);
        assert_eq!(d.pass(A, Part::target(0, 0, 2, 0)), Ok(false));
    }

    #[test]
    fn a_barrier_about_everything_keeps_every_load() {
        let mut d = with_a();
        d.everything();
        assert_eq!(d.pass(A, TARGET), Err(Why::Everything));
    }

    #[test]
    fn a_use_in_between_keeps_the_load() {
        let mut d = with_a();
        d.used(B);
        d.used_resource(B as usize + 0x1000);
        assert!(!d.is_empty());
        d.used(A);
        assert_eq!(d.pass(A, TARGET), Err(Why::Used));
        let mut d = with_a();
        d.used_resource(A as usize + 0x1000);
        assert_eq!(d.pass(A, TARGET), Err(Why::Used));
        // Thrown away again afterwards, it counts again.
        say(&mut d, A, thrown(RENDER_TARGET, ALL), COLOUR);
        assert_eq!(d.pass(A, TARGET), Ok(false));
    }

    #[test]
    fn a_part_thrown_away_is_not_the_whole_target() {
        let mut d = Discards::default();
        say(&mut d, A, thrown(RENDER_TARGET, [0, 1, 0, 3, 0, 1]), COLOUR);
        assert_eq!(d.pass(A, TARGET), Err(Why::Part), "three slices of four");
        let mut d = Discards::default();
        say(&mut d, A, thrown(DEPTH_STENCIL_WRITE, [0, 1, 0, 4, 0, 1]), DEPTH);
        assert_eq!(d.pass(A, Part::target(0, 0, 4, 1)), Err(Why::NotSaid), "the stencil plane was not");
        assert_eq!(d.pass(A, Part::target(0, 0, 4, 0)), Ok(false));
        assert_eq!(d.pass(A, Part::target(1, 0, 4, 0)), Err(Why::Drawn), "another level: a reason is for the whole texture");
    }

    #[test]
    fn a_volume_or_another_layout_is_never_taken() {
        let mut d: Discards<()> = Discards::default();
        d.barrier(&thrown(RENDER_TARGET, ALL), false, ((), A, 0), Shape { levels: 1, slices: 1, planes: 1 }, true);
        for after in [0, 1, 3, 5, 6, 8] {
            say(&mut d, A, thrown(after, ALL), COLOUR);
        }
        assert!(d.is_empty());
    }

    #[test]
    fn a_list_s_end_forgets() {
        let mut d = with_a();
        d.end();
        assert_eq!(d.pass(A, TARGET), Err(Why::NotSaid));
    }

    #[test]
    fn the_oldest_makes_room_and_a_dispatch_is_told() {
        let mut d = Discards::default();
        for t in 0..=KEPT as u64 {
            say(&mut d, 0x100 + t, thrown(RENDER_TARGET, ALL), COLOUR);
        }
        assert_eq!(d.pass(0x100, TARGET), Err(Why::NotSaid));
        d.dispatched();
        assert_eq!(d.pass(0x101, TARGET), Ok(true));
    }
}
