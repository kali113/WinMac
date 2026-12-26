// SPDX-License-Identifier: GPL-3.0-or-later
//! mac: a top level's instances gone through with each bottom level looked up once
//! (`WINMAC_METAL_RT_TOP_ONCE=1`, off unless set).
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! The title's scene names some thousands of instances a frame of some two thousand bottom levels. For each instance
//! the structure was looked up in the map of all of them, its object and its copy's range were read for the same few
//! words, a set was asked whether the object is held already, and the transform was classified word by word. Here a
//! thread keeps what an address gave for the rest of the call ([`get`]/[`put`]), and the transform is checked as
//! whole numbers ([`in_range`]). The buffer's bytes, what is held and in which order, and every count are the same.
//! With the switch off, [`super::instances`] takes its old path word for word.

use super::*;
use std::cell::RefCell;

/// Whether the top levels are filled in here.
pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = FORCED.get() {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_METAL_RT_TOP_ONCE");
        if on {
            tracing::info!("WINMAC_METAL_RT_TOP_ONCE=1: a top level's bottom levels are looked up once a build");
        }
        on
    })
}

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether every float of a 3x4 transform is finite and at most [`super::RT_MAX_COORD`] either way: as whole numbers,
/// the bits of a float without its sign grow with it, and those of no number (infinity, NaN) come last, above every
/// finite magnitude. The same answer as [`super::transform_finite_and_bounded`], for every bit pattern.
#[inline]
pub(super) fn in_range(t: &[u32; 12]) -> bool {
    const MOST: u32 = RT_MAX_COORD.to_bits();
    t.iter().fold(0u32, |over, &bits| over | u32::from(bits & 0x7fff_ffff > MOST)) == 0
}

/// What the instances that name an address are given.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum What {
    /// A bottom level with no triangle: its instances are masked out, and counted nowhere.
    Empty,
    /// No bottom level is there (nothing built, or a top level named): counted unbuilt.
    Unbuilt,
    /// Its bottom level: `id` is its object's, `copy` its copy's offset in the positions' pool
    /// ([`super::NONE`] without one), and `missing` where a copy-less one is counted (255: it has a copy).
    Built { id: u64, copy: u32, missing: u8 },
}

/// One address's answer, kept for the rest of a call.
#[derive(Clone, Copy, Debug)]
pub(super) struct Row {
    at: u64,
    /// The call it was met in.
    call: u32,
    what: What,
}

/// Rows of a thread's table; a call fills at most [`FILLED`] of them, and looks the addresses past those up each time.
const ROWS: usize = 4096;
const FILLED: usize = ROWS / 8 * 5;

struct Met {
    rows: Vec<Row>,
    call: u32,
    filled: usize,
}

thread_local! {
    static MET: RefCell<Met> = const { RefCell::new(Met { rows: Vec::new(), call: 0, filled: 0 }) };
}

/// Starts a call's keeping: the number that tags its rows. Rows of older calls are ignored, and overwritten first.
pub(super) fn begin() -> u32 {
    MET.with(|met| {
        let met = &mut *met.borrow_mut();
        if met.rows.is_empty() || met.call == u32::MAX {
            met.rows.clear();
            met.rows.resize(ROWS, Row { at: 0, call: 0, what: What::Unbuilt });
            met.call = 0;
        }
        met.call += 1;
        met.filled = 0;
        met.call
    })
}

/// The row of `at` in call `call`, if this call has met it and kept it.
pub(super) fn get(call: u32, at: u64) -> Option<What> {
    MET.with(|met| {
        let met = met.borrow();
        let mut k = slot(at);
        loop {
            let row = &met.rows[k];
            if row.call != call {
                return None;
            }
            if row.at == at {
                return Some(row.what);
            }
            k = (k + 1) % ROWS;
        }
    })
}

/// Keeps `what` for `at` in call `call`, once there is room left in the table this call.
pub(super) fn put(call: u32, at: u64, what: What) {
    MET.with(|met| {
        let met = &mut *met.borrow_mut();
        if met.filled >= FILLED || met.call != call {
            return;
        }
        let mut k = slot(at);
        while met.rows[k].call == call && met.rows[k].at != at {
            k = (k + 1) % ROWS;
        }
        if met.rows[k].call != call {
            met.filled += 1;
        }
        met.rows[k] = Row { at, call, what };
    })
}

#[inline]
fn slot(at: u64) -> usize {
    (at.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 52) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fast generator of numbers for the tests.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
            (self.0 ^ (self.0 >> 29)).wrapping_mul(0xbf58_476d_1ce4_e5b9) ^ (self.0 >> 32)
        }

        fn below(&mut self, n: u64) -> u64 {
            (self.next() >> 8) % n
        }
    }

    fn finite_bounded(t: &[u32; 12]) -> bool {
        t.iter().all(|&b| {
            let f = f32::from_bits(b);
            f.is_finite() && f.abs() <= RT_MAX_COORD
        })
    }

    /// The whole-number check of a transform says what the float check says, for every kind of word.
    #[test]
    fn a_transform_is_in_range_where_the_float_check_says_so() {
        let mut rng = Rng(3);
        let edges = [
            0u32, 0x8000_0000, 1, 0x8000_0001, 0x47C3_5000, 0xC7C3_5000, 0x47C3_5001, 0xC7C3_5001, 0x47C3_4FFF, 0x7F80_0000, 0xFF80_0000,
            0x7FC0_0000, 0xFFFF_FFFF, 0x7F7F_FFFF, 0x3F80_0000,
        ];
        assert_eq!(RT_MAX_COORD.to_bits(), edges[4]);
        let mut kinds = [0; 2];
        for round in 0..20_000 {
            let odd = rng.below(4);
            let t: [u32; 12] = std::array::from_fn(|_| match rng.below(16) {
                0 if odd > 0 => edges[rng.below(edges.len() as u64) as usize],
                1 if odd > 1 => rng.next() as u32,
                _ => ((rng.below(200_000) as f32 - 100_000.0) * 0.999).to_bits(),
            });
            let valid = finite_bounded(&t);
            assert_eq!(in_range(&t), valid, "round {round}: {t:x?}");
            kinds[usize::from(valid)] += 1;
        }
        assert!(kinds[0] > 2000 && kinds[1] > 2000, "{kinds:?}");
        for bits in edges {
            for k in 0..12 {
                let mut t = [0u32; 12];
                t[k] = bits;
                assert_eq!(in_range(&t), finite_bounded(&t), "{bits:#x} at {k}");
            }
        }
    }

    /// A call's rows are found again in it, missed in the next, and past the filled count nothing is kept.
    #[test]
    fn rows_are_kept_for_one_call_only() {
        let mut rng = Rng(9);
        let what = |id: u64| What::Built { id, copy: id as u32, missing: 255 };
        let at = |k: u64| 0x10_0000 + k * 256;
        let call = begin();
        for k in 0..FILLED as u64 {
            put(call, at(k), what(k));
        }
        for k in 0..FILLED as u64 {
            assert_eq!(get(call, at(k)), Some(what(k)), "address {k}");
        }
        // Past the filled count: looked up each time, never kept.
        put(call, at(FILLED as u64 + 5), what(999));
        assert_eq!(get(call, at(FILLED as u64 + 5)), None);
        // Another call starts empty, whatever the rows say.
        let next = begin();
        assert_ne!(next, call);
        for k in [0u64, 7, FILLED as u64 - 1] {
            assert_eq!(get(next, at(k)), None, "address {k} of the last call");
        }
        // Collisions walk to the next free row and still find their own.
        let call = begin();
        let mut used = Vec::new();
        for k in 0..500u64 {
            let a = 0x20_0000 + rng.below(64) * 256 + k * 0x100_0000;
            used.push((a, what(k + 1000)));
        }
        for &(a, w) in &used {
            put(call, a, w);
        }
        for &(a, w) in &used {
            assert_eq!(get(call, a), Some(w));
        }
    }

    /// An object no Metal object stands behind; never dropped.
    fn object(n: u64) -> Arc<Object> {
        let object = Arc::new(Object {
            handle: (0x6000_0000_0000 + n * 0x60) as Handle,
            id: 0xb000_0000 + n * 64,
            size: 0,
            submitted: std::sync::atomic::AtomicBool::new(true),
        });
        std::mem::forget(object.clone());
        object
    }

    fn bottom(object: Arc<Object>, positions: Option<Arc<Range>>, top: bool, empty: bool, shared: bool) -> Arc<Built> {
        let built = Arc::new(Built {
            object,
            top,
            empty,
            shared,
            usage: 0,
            data: None,
            holds: Vec::new(),
            members: 1,
            positions,
            ranges: Vec::new(),
            side: None,
            shape: Vec::new(),
            sizes: [0; 3],
            updates: 0,
            places: None,
            compacted: None,
        });
        std::mem::forget(built.clone());
        built
    }

    /// Both ways of filling a top level in give the same bytes, hold the same in the same order, and count the same
    /// bounds. Needs a Metal device; without one it returns as the other device tests do.
    #[test]
    fn a_top_level_filled_in_once_is_the_one_filled_in_by_instance() {
        let Some(m) = crate::metal::metal() else { return };
        let mut rng = Rng(11);
        // Addresses no other test uses.
        const BASE: u64 = 0x3a_0000_0000;
        let mut addresses = Vec::new();
        for k in 0..3000u64 {
            let at = BASE + k * 0x700;
            addresses.push(at);
            if k % 17 == 0 {
                // Nothing is built there.
                continue;
            }
            let copy = |n: u64| {
                let range = Arc::new(Range { at: n * 48, len: 48, triangles: 1, stale: std::sync::atomic::AtomicBool::new(false) });
                std::mem::forget(range.clone());
                range
            };
            let built = match k % 13 {
                // The same object as an address before, with another copy: named at two addresses.
                1 if k > 40 => bottom(object(k - 13), Some(copy(k)), false, false, true),
                2 => bottom(object(k), None, false, false, true),
                3 => bottom(object(k), None, false, false, false),
                4 => bottom(object(k), None, false, true, false),
                5 => bottom(object(k), None, true, false, false),
                _ => bottom(object(k), Some(copy(k)), false, false, false),
            };
            map().insert(at, built);
        }
        let stand = StandIn { object: object(1 << 20), vertices: Buffer::new(m, 48).unwrap() };
        let top = object((1 << 20) + 1);
        for (round, &(n, of)) in [(0usize, 1u64), (1, 1), (15, 4), (16, 4), (500, 60), (3000, 700), (7000, 2400), (9000, 3000), (12_000, 3000)]
            .iter()
            .enumerate()
        {
            let list: Vec<[u32; 16]> = (0..n)
                .map(|_| {
                    let mut d: [u32; 16] = std::array::from_fn(|_| (rng.below(20_000) as f32 - 10_000.0).to_bits());
                    if rng.below(50) == 0 {
                        d[rng.below(12) as usize] = [0x7FC0_0000u32, 0x7F80_0000, 0x6000_0000][rng.below(3) as usize];
                    }
                    (d[12], d[13]) = (rng.next() as u32, rng.next() as u32);
                    let at = if rng.below(40) == 0 { 0 } else { addresses[rng.below(of) as usize] };
                    (d[14], d[15]) = (at as u32, (at >> 32) as u32);
                    d
                })
                .collect();
            let job = Job { dest: BASE - 0x1000 - round as u64 * 256, top: true, flags: 0, geometries: Vec::new(), instances: list, count: n as u32 };
            let run = |once: bool| {
                FORCED.set(Some(once));
                let (data, holds, view, ranges) = instances(m, &job, n, &top, &stand, None).unwrap();
                FORCED.set(None);
                // SAFETY: the buffer's shared bytes.
                let bytes = unsafe { std::slice::from_raw_parts(data.cpu as *const u8, array_at(n) + 4 * n.max(1)) }.to_vec();
                let tops = TOPS.lock().unwrap_or_else(|e| e.into_inner());
                let seen = tops.get(&job.dest).map(|t| (t.2, t.3.map(f32::to_bits), t.4.map(f32::to_bits)));
                drop(tops);
                let hold: Vec<usize> = holds.iter().map(|o| Arc::as_ptr(o) as usize).collect();
                let range: Vec<usize> = ranges.iter().map(|r| Arc::as_ptr(r) as usize).collect();
                (bytes, view.map(|v| v.map(f32::to_bits)), hold, range, seen)
            };
            let (old, new, again) = (run(false), run(true), run(true));
            for new in [&new, &again] {
                // The header names the buffer's own GPU address (bytes 8..16): only that differs between buffers.
                assert_eq!(old.0[..8], new.0[..8], "round {round}: header");
                assert_eq!(old.0[16..], new.0[16..], "round {round}: other bytes");
                assert_eq!(old.1, new.1, "round {round}: view");
                assert_eq!(old.2, new.2, "round {round}: other objects held");
                assert_eq!(old.3, new.3, "round {round}: other copies held");
                assert_eq!(old.4, new.4, "round {round}: bounds");
            }
        }
        for at in addresses {
            std::mem::forget(map().remove(&at));
        }
    }
}
