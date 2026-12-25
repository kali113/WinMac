//! mac: the tiles of the hardware-traced light, sorted before they are lit
//! (`WINMAC_RAY_TILE_SORT`, off by default; with `WINMAC_RAY_QUERIES` only).
//!
//! The title sorts the screen's 8 x 4 tiles into 32 classes and lights each
//! class with a program of its own ([`PROGRAM`]), one thread group a tile.
//! A class lists its tiles in the order an atomic counter took them, which
//! is close to random, so neighbouring groups work far apart in the images
//! and volumes they read and write. Lists in column order lit made-up full
//! screens of 1,024 tiles in 44 to 56% less GPU time on an M5 Pro, the
//! sorting included, and a mixed 560 in 31% less; 256 tiles or fewer gained
//! nothing. What the title's own lists hold in play is not known: the log
//! line of this module says it.
//!
//! What is read, all of it per dispatch and none of it at a fixed address:
//!
//! - the list: a typed buffer view of 32-bit words, the second descriptor
//!   of root table 1 ([`LIST_DWORD`]). Class `c` has the words from
//!   `width * height * c` on, a tile each: x in bits 0-7, y in bits 8-15,
//!   data of the title's above;
//! - the counts: the dispatch's own indirect arguments, one record of 32
//!   bytes a class;
//! - the grid's width and height: bytes 2416 and 2420 of the constant buffer
//!   at root table 0 ([`GRID_DWORD`]), which the programs find their class's
//!   words with.
//!
//! The sorting itself is a Metal pass (tools/metal/bridge/ray-tiles.h) that
//! writes the lists into a buffer of ours. The programs reach it through a
//! copy of root table 1 whose list is that buffer: the title's lists, counts
//! and descriptors are never written, so whoever else reads them sees what
//! the title wrote.
//!
//! Anything that is not as described leaves the title's own list in place:
//! what the recorder can see ([`left_alone`]) before a pass is recorded,
//! what only the GPU can (a count past its class, a tile that is there twice
//! or lies outside the grid) in the pass itself. And no program is given a
//! sorted list before [`TRIALS`] of them were read back and held exactly the
//! title's words in the right order on this Mac ([`verify`]).

// The recorder that uses most of it is only built for Windows.
#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::{Mutex, OnceLock, RwLock};

/// The title's programs, `<PROGRAM><class>_<PART>`.
const PROGRAM: &str = "CS_Gather_Classified_";
/// What the names end in: with another ending the program may be another
/// one, whose list may lie elsewhere.
const PART: &str = "_255b235d";
/// The classes, and the bytes of a class's record of indirect arguments.
pub(crate) const CLASSES: usize = 32;
pub(crate) const RECORD: u64 = 32;
/// Where the list's view and the grid's constant buffer are: the dword of
/// their descriptors in root tables 1 and 0.
pub(crate) const LIST_DWORD: u32 = 8;
pub(crate) const GRID_DWORD: u32 = 808;
/// The byte of the grid's width in its constant buffer; the height follows.
pub(crate) const GRID_AT: u32 = 2416;
/// The thread group of the programs: one tile.
pub(crate) const GROUP: [u64; 3] = [8, 4, 1];
/// Descriptors of root table 1 that are copied: more than the programs read.
pub(crate) const TABLE: u32 = 32;
/// The largest list taken (bytes): 32 classes of 256 x 256 tiles.
pub(crate) const MOST: u64 = 32 * 256 * 256 * 4;

/// The shortest list worth sorting, unless the switch says another.
const LEAST: u32 = 512;
/// Sorted lists read back and found right before a program is given one.
const TRIALS: u32 = 3;
/// After those, one pass in this many is read back too.
const CHECK_EVERY: u32 = 64;
/// Passes in a row the GPU left alone for the same kind of reason before
/// they are recorded no more.
const GIVE_UP: u32 = 32;
/// Passes in a row that found short lists only before one in
/// [`LOOK_EVERY`] is recorded, and that number.
const QUIET: u32 = 8;
const LOOK_EVERY: u32 = 16;
/// Reports a line of the log sums up.
const LINE_EVERY: u32 = 600;

/// `WINMAC_RAY_TILE_SORT`: `1` sorts lists of [`LEAST`] tiles or more, a
/// larger number those of so many. Anything else is off.
fn rule(value: Option<&str>) -> Option<u32> {
    match value.map(str::trim).unwrap_or_default().parse::<u32>() {
        Ok(1) => Some(LEAST),
        Ok(n @ 2..=65536) => Some(n),
        _ => None,
    }
}

fn least_asked() -> Option<u32> {
    static ON: OnceLock<Option<u32>> = OnceLock::new();
    *ON.get_or_init(|| rule(std::env::var("WINMAC_RAY_TILE_SORT").ok().as_deref()))
}

/// The shortest list to sort; `None`: off, or no hardware rays.
#[cfg(windows)]
pub(crate) fn least() -> Option<u32> {
    least_asked().filter(|_| crate::mac_switches::ray_queries())
}

/// The class a program lights, by its name.
fn class_of_name(name: &str) -> Option<u8> {
    let digits = name.strip_prefix(PROGRAM)?.strip_suffix(PART)?;
    let plain = digits.bytes().all(|b| b.is_ascii_digit())
        && (digits.len() == 1 || !digits.starts_with('0'));
    digits
        .parse::<u8>()
        .ok()
        .filter(|&c| plain && usize::from(c) < CLASSES)
}

/// The programs seen so far, by their hash as logged, with their class.
static PROGRAMS: RwLock<Vec<(String, u8)>> = RwLock::new(Vec::new());

/// The title passed the shader container `container` of `stage` for the
/// first time, `hash` as logged: remembered if it is one of the programs.
/// Nothing while the switch is off.
#[cfg(windows)]
pub(crate) fn note_program(stage: &str, hash: &str, container: &[u8]) {
    if stage != "compute" || least().is_none() {
        return;
    }
    if let Some(class) = crate::ray_skip::program_name(container)
        .as_deref()
        .and_then(class_of_name)
    {
        PROGRAMS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .push((hash.to_owned(), class));
    }
}

/// The class the program with this hash lights.
pub(crate) fn class(hash: &str) -> Option<u8> {
    PROGRAMS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(h, _)| h == hash)
        .map(|&(_, c)| c)
}

/// Where root parameter `index` of a stage's parameters starts in its
/// argument bytes: constants one after another, everything else 8 bytes at
/// a multiple of 8 (as `list::metal` lays them out). `params`: the dwords of
/// constants, or `None`.
pub(crate) fn argument_at(
    params: impl Iterator<Item = (u32, Option<u32>)>,
    index: u32,
) -> Option<usize> {
    let mut at = 0usize;
    for (i, constants) in params {
        if constants.is_none() {
            at = at.next_multiple_of(8);
        }
        if i == index {
            return Some(at);
        }
        at += constants.map_or(8, |dwords| dwords as usize * 4);
    }
    None
}

/// Whether the program that lights `class` reads its list and the grid's
/// size where they are expected, and nothing past the part of its table that
/// is copied. `used`: the root table, dword and whether it is a shader view
/// of every descriptor it reads from a table, samplers aside. Class 0's
/// words start at 0, so its program may not read the grid.
pub(crate) fn reads_as_expected(class: u8, used: &[(u8, u32, bool)]) -> Result<(), &'static str> {
    let grid = class == 0
        || used
            .iter()
            .any(|&(slot, dword, _)| (slot, dword) == (0, GRID_DWORD));
    if !grid || !used.contains(&(1, LIST_DWORD, true)) {
        return Err("the program reads other descriptors than expected");
    }
    if used
        .iter()
        .any(|&(slot, dword, _)| slot == 1 && (dword % 8 != 0 || dword / 8 >= TABLE))
    {
        return Err("the program's table is larger than expected");
    }
    Ok(())
}

/// Where a dispatch's lists are: descriptors of the bound view heap, and the
/// address of the counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    /// Root table 1.
    pub(crate) table: u32,
    /// The constant buffer with the grid's size.
    pub(crate) grid: u32,
    pub(crate) counts: u64,
}

/// The lists of the dispatch of `class` with its arguments at `records`,
/// from root tables 0 and 1 (`globals`, `table`) in the heap that has the
/// handles `span` and `count` descriptors.
pub(crate) fn place(
    class: u8,
    records: u64,
    globals: u64,
    table: u64,
    span: (u64, u64),
    count: u32,
) -> Result<Place, &'static str> {
    let index = |handle: u64| {
        let inside = (span.0..span.1).contains(&handle) && (handle - span.0) % 32 == 0;
        u32::try_from((handle - span.0.min(handle)) / 32)
            .ok()
            .filter(|_| inside)
    };
    let (Some(first), Some(globals)) = (index(table), index(globals)) else {
        return Err("a root table is outside the view heap");
    };
    let grid = globals.checked_add(GRID_DWORD / 8).filter(|&g| g < count);
    let end = first.checked_add(TABLE).filter(|&e| e <= count);
    let (Some(grid), Some(_)) = (grid, end) else {
        return Err("a root table ends outside the view heap");
    };
    // The class's record tells where class 0's is.
    let counts = records
        .checked_sub(RECORD * u64::from(class))
        .filter(|c| c % 4 == 0);
    Ok(Place {
        table: first,
        grid,
        counts: counts.ok_or("the counts are not where expected")?,
    })
}

/// Words of a pass's report, and what they say (`tools/metal/bridge/ray-tiles.h`).
pub(crate) const REPORT: usize = 136;

/// What the GPU left a list alone for, by the state word less 16.
const WHY: [&str; 10] = [
    "",
    "there is no list",
    "there is no constant buffer with the grid's size",
    "the grid's size is out of range",
    "the list is shorter than 32 classes of the grid",
    "the list is longer than the copy",
    "a count is larger than its class",
    "no list is long enough",
    "a tile is in a list twice or lies outside the grid",
    "a list was not finished",
];
/// The one that is no fault.
const SHORT: u32 = 7;

/// A pass's report, read back.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Report {
    state: u32,
    grid: [u32; 2],
    longest: u32,
    counts: [u32; CLASSES],
    results: [u32; CLASSES],
    sums: [u32; CLASSES],
    mixes: [u32; CLASSES],
}

/// How a pass went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Went {
    /// It has not run, or not to its end.
    Not,
    Sorted,
    /// The title's list was kept, for `WHY[_]`.
    Left(u32),
}

impl Report {
    pub(crate) fn new(words: &[u32; REPORT]) -> Report {
        let part = |at: usize| std::array::from_fn(|c| words[at + c]);
        Report {
            state: words[0],
            grid: [words[1], words[2]],
            longest: words[4],
            counts: part(8),
            results: part(40),
            sums: part(72),
            mixes: part(104),
        }
    }

    fn went(&self) -> Went {
        match self.state {
            1 => Went::Sorted,
            17..=25 => Went::Left(self.state - 16),
            _ => Went::Not,
        }
    }
}

/// Whether `lists` (all 32 classes, as the pass left them) holds what report
/// `r` says the title's lists held: as many words, the same ones by two sums
/// over them, and in every list the pass sorted (`least` words or more) each
/// tile after the one before it, column by column, inside the grid.
pub(crate) fn verify(r: &Report, lists: &[u32], least: u32) -> Result<(), &'static str> {
    let [w, h] = r.grid;
    if !(1..=256).contains(&w) || !(1..=256).contains(&h) {
        return Err("the grid's size");
    }
    let cells = (w * h) as usize;
    if lists.len() < cells * CLASSES {
        return Err("the lists' length");
    }
    for c in 0..CLASSES {
        let n = r.counts[c] as usize;
        if n > cells {
            return Err("a count");
        }
        let want = if n == 0 {
            0
        } else if r.counts[c] < least {
            1
        } else {
            2
        };
        if r.results[c] != want {
            return Err("a list's result");
        }
        if n == 0 {
            continue;
        }
        let list = &lists[cells * c..][..n];
        let (mut sum, mut mix, mut last) = (0u32, 0u32, None);
        for &key in list {
            sum = sum.wrapping_add(key);
            mix = mix.wrapping_add((key ^ (key >> 15)).wrapping_mul(2_654_435_761));
            let (x, y) = (key & 255, key >> 8 & 255);
            if x >= w || y >= h {
                return Err("a tile outside the grid");
            }
            let place = x * h + y;
            if want == 2 && last.is_some_and(|l| l >= place) {
                return Err("the order");
            }
            last = Some(place);
        }
        if (sum, mix) != (r.sums[c], r.mixes[c]) {
            return Err("the tiles");
        }
    }
    Ok(())
}

/// What reading a pass's lists back said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Checked {
    /// They were not read back.
    Not,
    Right,
    /// The lists are right; the copy of the table could not be compared.
    Unsure,
    Wrong(&'static str),
}

/// What to do with the next lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    /// Nothing: the title's order.
    Leave,
    /// Sort them, and give them to the programs (`show`) or only read them
    /// back; read them back (`check`).
    Sort { show: bool, check: bool },
}

/// What became of the passes so far, and what the next one does.
#[derive(Debug, Default)]
struct Course {
    /// Sorted lists that were read back and right.
    right: u32,
    /// They are recorded no more.
    over: bool,
    /// The last passes in a row that were left alone for a fault, or that
    /// did not run.
    faults: u32,
    /// The last in a row that found short lists only.
    short: u32,
    asked: u32,
    sums: Sums,
}

/// Sums for the log line.
#[derive(Debug, Default)]
struct Sums {
    reports: u32,
    sorted: u32,
    programs: u64,
    tiles: u64,
    long: u64,
    longest: u32,
    grid: [u32; 2],
    counts: [u64; CLASSES],
}

/// A line for the log, a warning or not.
#[derive(Debug, PartialEq)]
pub(crate) struct Say {
    pub(crate) warn: bool,
    pub(crate) text: String,
}

impl Course {
    fn ask(&mut self) -> Ask {
        if self.over {
            return Ask::Leave;
        }
        self.asked = self.asked.wrapping_add(1);
        if self.short >= QUIET && self.asked % LOOK_EVERY != 0 {
            return Ask::Leave;
        }
        let show = self.right >= TRIALS;
        Ask::Sort {
            show,
            check: !show || self.asked % CHECK_EVERY == 0,
        }
    }

    /// A pass came back: its report, what a check of its lists said and how
    /// many programs it served.
    fn back(&mut self, r: &Report, checked: Checked, programs: u32, least: u32) -> Option<Say> {
        if self.over {
            return None;
        }
        let fault = |s: &mut Self, why: &str| {
            s.faults += 1;
            if s.faults >= GIVE_UP {
                s.over = true;
                return Some(Say {
                    warn: true,
                    text: format!(
                        "the title's own order stays from now on, {GIVE_UP} times in a row {why}"
                    ),
                });
            }
            (s.faults == 1).then(|| Say {
                warn: false,
                text: format!("the title's own order stays, {why}"),
            })
        };
        let said = match (r.went(), checked) {
            (Went::Sorted, Checked::Wrong(what)) => {
                self.over = true;
                return Some(Say {
                    warn: true,
                    text: format!(
                        "a sorted list was not right when it was read back ({what}): the title's own order stays from now on"
                    ),
                });
            }
            (Went::Sorted, Checked::Unsure) => {
                fault(self, "the copy of the table could not be compared")
            }
            (Went::Sorted, checked) => {
                (self.faults, self.short) = (0, 0);
                if checked == Checked::Right && self.right < TRIALS {
                    self.right += 1;
                    (self.right == TRIALS)
                        .then(|| Say { warn: false, text: format!("{TRIALS} sorted lists were read back and right: the programs get them from now on") })
                } else {
                    None
                }
            }
            (Went::Left(SHORT), _) => {
                self.faults = 0;
                self.short = self.short.saturating_add(1);
                None
            }
            (Went::Left(why), _) => fault(self, WHY[why as usize]),
            (Went::Not, _) => fault(
                self,
                "the pass did not run (tools/macos/metal-bridge.sh says why if the kernels were not made)",
            ),
        };
        if matches!(r.went(), Went::Sorted | Went::Left(SHORT)) {
            let s = &mut self.sums;
            s.reports += 1;
            s.sorted += u32::from(r.went() == Went::Sorted);
            s.programs += u64::from(programs);
            s.grid = r.grid;
            s.longest = s.longest.max(r.longest);
            for (sum, &n) in s.counts.iter_mut().zip(&r.counts) {
                *sum += u64::from(n);
                s.tiles += u64::from(n);
                s.long += u64::from(n >= least);
            }
            if said.is_none() && s.reports >= LINE_EVERY {
                return Some(Say {
                    warn: false,
                    text: std::mem::take(s).line(least),
                });
            }
        }
        said
    }
}

impl Sums {
    fn line(&self, least: u32) -> String {
        let n = f64::from(self.reports.max(1));
        let mut classes: Vec<(usize, f64)> = self
            .counts
            .iter()
            .enumerate()
            .map(|(c, &t)| (c, t as f64 / n))
            .filter(|c| c.1 >= 0.5)
            .collect();
        classes.sort_by(|a, b| b.1.total_cmp(&a.1));
        let shown: Vec<String> = classes
            .iter()
            .take(8)
            .map(|(c, t)| format!("{c}: {t:.0}"))
            .collect();
        format!(
            "{} of the last {} times sorted; a time {:.0} tiles of a {} x {} grid for {:.1} programs, {:.1} lists of {least} or more, the longest {}; tiles by class: {}",
            self.sorted,
            self.reports,
            self.tiles as f64 / n,
            self.grid[0],
            self.grid[1],
            self.programs as f64 / n,
            self.long as f64 / n,
            self.longest,
            if shown.is_empty() {
                "none".to_owned()
            } else {
                shown.join(", ")
            }
        )
    }
}

static COURSE: Mutex<Option<Course>> = Mutex::new(None);

fn with_course<R>(f: impl FnOnce(&mut Course) -> R) -> R {
    f(COURSE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(Course::default))
}

/// What to do with the lists of the dispatch being recorded.
pub(crate) fn ask() -> Ask {
    with_course(Course::ask)
}

/// A pass's segment is done with (the GPU has run it, or never will): its
/// report, unless it was never handed to the GPU as far as can be told.
pub(crate) fn back(r: &Report, checked: Checked, programs: u32, least: u32) {
    if let Some(say) = with_course(|c| c.back(r, checked, programs, least)) {
        if say.warn {
            tracing::warn!("ray tile lists (WINMAC_RAY_TILE_SORT): {}", say.text);
        } else {
            tracing::info!("ray tile lists (WINMAC_RAY_TILE_SORT): {}", say.text);
        }
    }
}

/// The recorder left the lists of a dispatch alone: said once a reason.
/// Returns false, for its caller to hand on.
pub(crate) fn left_alone(hash: &str, why: &'static str) -> bool {
    static SAID: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if !said.contains(&why) {
        said.push(why);
        tracing::warn!(
            hash,
            "ray tile lists (WINMAC_RAY_TILE_SORT): the title's own order stays: {why}"
        );
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_off_unless_it_names_a_length() {
        for off in [
            None,
            Some(""),
            Some("0"),
            Some("off"),
            Some("-1"),
            Some("65537"),
            Some("1.5"),
        ] {
            assert_eq!(rule(off), None, "{off:?}");
        }
        assert_eq!(rule(Some("1")), Some(512));
        assert_eq!(rule(Some(" 300 ")), Some(300));
        assert_eq!(rule(Some("65536")), Some(65536));
    }

    #[test]
    fn a_program_is_known_by_its_whole_name() {
        assert_eq!(class_of_name("CS_Gather_Classified_0_255b235d"), Some(0));
        assert_eq!(class_of_name("CS_Gather_Classified_18_255b235d"), Some(18));
        assert_eq!(class_of_name("CS_Gather_Classified_31_255b235d"), Some(31));
        for other in [
            "CS_Gather_Classified_32_255b235d",
            "CS_Gather_Classified_018_255b235d",
            "CS_Gather_Classified_18_255b235e",
            "CS_Gather_Classified_18",
            "CS_Gather_Classified__255b235d",
            "CS_Gather_Classified_+1_255b235d",
            "CS_Gather_18_255b235d",
            "XCS_Gather_Classified_18_255b235d",
            "CS_ClassifyRayTiles_255b235d",
        ] {
            assert_eq!(class_of_name(other), None, "{other}");
        }
    }

    #[test]
    fn arguments_are_where_the_recorder_puts_them() {
        // Constants of 3 dwords, a view, constants of 1 and 16 dwords, a view.
        let params = [
            (0, Some(3)),
            (2, None),
            (3, Some(1)),
            (4, Some(16)),
            (5, None),
        ];
        let at = |i| argument_at(params.into_iter(), i);
        assert_eq!(
            [at(0), at(2), at(3), at(4), at(5)],
            [Some(0), Some(16), Some(24), Some(28), Some(96)]
        );
        assert_eq!(at(1), None);
    }

    #[test]
    fn a_program_that_reads_something_else_is_left_alone() {
        let usual = [
            (0, 0, true),
            (0, 808, false),
            (1, 0, false),
            (1, 8, true),
            (1, 16, false),
        ];
        assert_eq!(reads_as_expected(18, &usual), Ok(()));
        let with = |class, at: usize, other| {
            let mut used = usual;
            used[at] = other;
            reads_as_expected(class, &used).err()
        };
        let other = Some("the program reads other descriptors than expected");
        // The list: not there, no shader view, in another table.
        for list in [(1, 24, true), (1, 8, false), (0, 8, true)] {
            assert_eq!(with(18, 3, list), other, "{list:?}");
        }
        // The grid's size: not there. Class 0 does without.
        assert_eq!(with(18, 1, (0, 800, false)), other);
        assert_eq!(with(0, 1, (0, 800, false)), None);
        // Past the copied part of the table; its last descriptor is in it.
        assert_eq!(with(18, 4, (1, 31 * 8, false)), None);
        for end in [32 * 8, 12] {
            assert_eq!(
                with(18, 4, (1, end, false)),
                Some("the program's table is larger than expected")
            );
        }
        assert_eq!(reads_as_expected(0, &[]).err(), other);
    }

    #[test]
    fn tables_and_counts_outside_what_is_bound_are_left_alone() {
        let span = (0x10000, 0x10000 + 1000 * 32);
        let at = |i: u64| span.0 + i * 32;
        let usual = place(18, 0x9000 + 18 * 32, at(16), at(272), span, 1000);
        assert_eq!(
            usual,
            Ok(Place {
                table: 272,
                grid: 117,
                counts: 0x9000
            })
        );
        // Every class finds the same lists.
        assert!(
            (0..32).all(
                |c| place(c, 0x9000 + 32 * u64::from(c), at(16), at(272), span, 1000) == usual
            )
        );
        let outside = Err("a root table is outside the view heap");
        for (globals, table) in [
            (at(1000), at(272)),
            (at(16), at(1000)),
            (at(16), 0),
            (0, at(272)),
            (at(16) + 8, at(272)),
            (at(16), at(272) + 4),
            (u64::MAX, at(272)),
        ] {
            assert_eq!(
                place(18, 0x9240, globals, table, span, 1000),
                outside,
                "{globals:x} {table:x}"
            );
        }
        let ends = Err("a root table ends outside the view heap");
        assert!(place(18, 0x9240, at(898), at(968), span, 1000).is_ok());
        assert_eq!(place(18, 0x9240, at(899), at(272), span, 1000), ends);
        assert_eq!(place(18, 0x9240, at(16), at(969), span, 1000), ends);
        assert_eq!(place(18, 0x9240, at(16), at(272), span, 300), ends);
        let counts = Err("the counts are not where expected");
        assert_eq!(place(18, 0x100, at(16), at(272), span, 1000), counts);
        assert_eq!(place(18, 0x9241, at(16), at(272), span, 1000), counts);
    }

    /// Lists of `n[c]` tiles in column order over a `w` x `h` grid, sorted
    /// from `least` on, and the report of the pass that made them.
    fn made(w: u32, h: u32, n: &[(usize, u32)], least: u32) -> (Report, Vec<u32>) {
        let cells = (w * h) as usize;
        let mut lists = vec![0xa3a3_a3a3; cells * CLASSES];
        let mut words = [0u32; REPORT];
        (words[0], words[1], words[2]) = (1, w, h);
        for &(c, n) in n {
            for k in 0..n {
                let place = if n < least { n - 1 - k } else { k };
                let key = (place / h) | (place % h) << 8 | (k & 3) << 16;
                lists[cells * c + k as usize] = key;
                words[72 + c] = words[72 + c].wrapping_add(key);
                words[104 + c] =
                    words[104 + c].wrapping_add((key ^ (key >> 15)).wrapping_mul(2_654_435_761));
            }
            words[8 + c] = n;
            words[40 + c] = if n < least { 1 } else { 2 };
            words[4] = words[4].max(n);
        }
        (Report::new(&words), lists)
    }

    #[test]
    fn a_list_read_back_has_the_same_tiles_in_order() {
        let (r, lists) = made(70, 39, &[(0, 2730), (2, 100), (18, 512), (31, 1)], 512);
        assert_eq!(verify(&r, &lists, 512), Ok(()));
        let cells = 70 * 39;
        let with = |change: &dyn Fn(&mut Vec<u32>)| {
            let mut l = lists.clone();
            change(&mut l);
            verify(&r, &l, 512)
        };
        assert_eq!(with(&|l| l.swap(4, 5)), Err("the order"));
        assert_eq!(
            with(&|l| l[cells * 18 + 3] = l[cells * 18 + 2]),
            Err("the order")
        );
        assert_eq!(
            with(&|l| l[cells * 2 + 3] = l[cells * 2 + 2]),
            Err("the tiles")
        );
        assert_eq!(with(&|l| l[cells * 18 + 511] += 1 << 16), Err("the tiles"));
        assert_eq!(
            with(&|l| l[cells * 31] = 70),
            Err("a tile outside the grid")
        );
        assert_eq!(
            with(&|l| l.truncate(cells * 32 - 1)),
            Err("the lists' length")
        );
        // A short list keeps the title's order, whatever it is.
        assert_eq!(with(&|l| l.swap(cells * 2, cells * 2 + 9)), Ok(()));
        for (change, what) in [
            (
                &(|r: &mut Report| r.counts[18] = 513) as &dyn Fn(&mut Report),
                "a tile outside the grid",
            ),
            (&|r| r.results[18] = 1, "a list's result"),
            (&|r| r.results[5] = 2, "a list's result"),
            (&|r| r.grid = [0, 39], "the grid's size"),
            (&|r| r.counts[0] = 2731, "a count"),
        ] {
            let mut r = r.clone();
            change(&mut r);
            assert_eq!(verify(&r, &lists, 512), Err(what));
        }
    }

    fn left(why: u32) -> Report {
        let mut words = [0u32; REPORT];
        (words[0], words[1], words[2]) = (16 + why, 70, 39);
        Report::new(&words)
    }

    #[test]
    fn programs_get_a_sorted_list_after_three_were_right() {
        let (sorted, _) = made(70, 39, &[(18, 2000)], 512);
        let mut c = Course::default();
        for n in 0..3 {
            assert_eq!(
                c.ask(),
                Ask::Sort {
                    show: false,
                    check: true
                },
                "{n}"
            );
            // A pass that found nothing to sort says nothing about the sorting.
            assert_eq!(c.back(&left(SHORT), Checked::Not, 1, 512), None);
            assert_eq!(c.back(&sorted, Checked::Right, 1, 512).is_some(), n == 2);
        }
        let mut checks = 0;
        for _ in 0..256 {
            let Ask::Sort { show: true, check } = c.ask() else {
                panic!("the programs get it")
            };
            checks += u32::from(check);
        }
        assert_eq!(checks, 4);
        // One that is wrong ends it for good.
        let said = c
            .back(&sorted, Checked::Wrong("the order"), 1, 512)
            .unwrap();
        assert!(said.warn && said.text.contains("the order"), "{said:?}");
        assert_eq!(c.ask(), Ask::Leave);
        assert_eq!(c.back(&sorted, Checked::Right, 1, 512), None);
        assert_eq!(c.ask(), Ask::Leave);
        // One whose table could not be compared counts as none.
        let mut c = Course::default();
        for _ in 0..10 {
            c.back(&sorted, Checked::Unsure, 1, 512);
            assert_eq!(
                c.ask(),
                Ask::Sort {
                    show: false,
                    check: true
                }
            );
        }
    }

    #[test]
    fn a_wrong_trial_ends_it_before_any_program_got_one() {
        let (sorted, _) = made(70, 39, &[(18, 2000)], 512);
        let mut c = Course::default();
        assert_eq!(c.back(&sorted, Checked::Right, 1, 512), None);
        assert!(
            c.back(&sorted, Checked::Wrong("the tiles"), 1, 512)
                .unwrap()
                .warn
        );
        assert_eq!(c.ask(), Ask::Leave);
    }

    #[test]
    fn faults_in_a_row_end_it_and_single_ones_do_not() {
        let (sorted, _) = made(70, 39, &[(18, 2000)], 512);
        let not_run = Report::new(&[0; REPORT]);
        for fault in [left(4), left(6), left(8), not_run] {
            let mut c = Course::default();
            for _ in 0..3 {
                // Said the first time in a row.
                assert!(!c.back(&fault, Checked::Not, 1, 512).unwrap().warn);
                for _ in 0..GIVE_UP - 2 {
                    assert_eq!(c.back(&fault, Checked::Not, 1, 512), None);
                }
                assert_ne!(c.ask(), Ask::Leave);
                assert_eq!(c.back(&sorted, Checked::Not, 1, 512), None);
            }
            for _ in 0..GIVE_UP - 1 {
                c.back(&fault, Checked::Not, 1, 512);
            }
            assert!(c.back(&fault, Checked::Not, 1, 512).unwrap().warn);
            assert_eq!(c.ask(), Ask::Leave);
        }
    }

    #[test]
    fn short_lists_are_looked_at_now_and_then_only() {
        let mut c = Course::default();
        for _ in 0..QUIET {
            assert_ne!(c.ask(), Ask::Leave);
            c.back(&left(SHORT), Checked::Not, 1, 512);
        }
        let asked = (0..160).filter(|_| c.ask() != Ask::Leave).count();
        assert_eq!(asked, 10);
        // A long one brings every pass back.
        let (sorted, _) = made(70, 39, &[(18, 2000)], 512);
        c.back(&sorted, Checked::Right, 1, 512);
        assert!((0..32).all(|_| c.ask() != Ask::Leave));
    }

    #[test]
    fn the_line_says_what_the_lists_hold() {
        let (sorted, _) = made(70, 39, &[(18, 2000), (2, 600), (0, 100)], 512);
        let mut c = Course {
            right: TRIALS,
            ..Default::default()
        };
        let mut lines = Vec::new();
        for k in 0..LINE_EVERY * 2 {
            let r = if k % 2 == 0 {
                sorted.clone()
            } else {
                left(SHORT)
            };
            lines.extend(c.back(&r, Checked::Not, 7, 512));
        }
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0].text,
            "300 of the last 600 times sorted; a time 1350 tiles of a 70 x 39 grid for 7.0 programs, 1.0 lists of 512 or more, \
             the longest 2000; tiles by class: 18: 1000, 2: 300, 0: 50"
        );
        assert_eq!(lines[0], lines[1]);
    }
}
