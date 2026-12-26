// SPDX-License-Identifier: GPL-3.0-or-later
//! mac: the structures' map looked up in constant time, and a compacted size asked for only where one is used
//! (`WINMAC_METAL_RT_STREAM_OPT=1`, off unless set).
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! 1. The map of the structures by name ([`super::MAP`]) is a tree: a lookup per instance of a top level, and one
//!    per structure view a shader binds, walks it. With the switch it is paired with a hash map, made at the first
//!    insertion and kept in step by every insertion and removal; the tree stays for the ranges a free ends. Without
//!    it no hash map is made and every lookup is the tree's, as before.
//! 2. A bottom level built to allow compaction has its compacted size written by a query on the list. Under
//!    `WINMAC_METAL_RT=only` every full build had one, because the title might ask for any structure's size.
//!    With the switch a build has one only where it allows compaction, or where this call asks for its size
//!    ([`needs_compacted_size`]); a size asked for later of a structure that has none is answered 0, as one
//!    nothing was built at is.

use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::OnceLock;

/// Whether the switch's two changes work.
pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = FORCED.get() {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("WINMAC_METAL_RT_STREAM_OPT");
        if on {
            tracing::info!("WINMAC_METAL_RT_STREAM_OPT=1: structures are looked up in a hash map, and a compacted size is written only where one is used");
        }
        on
    })
}

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether a full build of a bottom level needs its compacted size written: with `stream_opt`, where the build
/// allows compaction (`flags & 2`, `compact_on`) or this call asks for this structure's size; without it, where
/// it allows compaction or `WINMAC_METAL_RT=only` is on (every full build, as before). A refit never.
pub(super) fn needs_compacted_size(refit: bool, flags: u32, compact_on: bool, metal_rt_only: bool, stream_opt: bool, in_asks: bool) -> bool {
    if refit {
        return false;
    }
    let allow_compact = flags & 2 != 0 && compact_on;
    if stream_opt {
        allow_compact || in_asks
    } else {
        allow_compact || metal_rt_only
    }
}

/// A hasher for the structures' names, which are title addresses: multiples of 256, whose low bits a map chooses
/// its place by. The finish folds the upper half in, so such keys do not all begin at one place.
#[derive(Default)]
struct FxAddrHasher(u64);

impl Hasher for FxAddrHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut buf = [0u8; 8];
            buf[..chunk.len()].copy_from_slice(chunk);
            self.write_u64(u64::from_le_bytes(buf));
        }
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

type BuildFxAddrHasher = BuildHasherDefault<FxAddrHasher>;

/// The structures by name: the tree for ranges, and (with [`on`]) a hash map kept in step with it for lookups.
pub(super) struct RtMap<V: Clone> {
    ordered: BTreeMap<u64, V>,
    fast: Option<HashMap<u64, V, BuildFxAddrHasher>>,
}

impl<V: Clone> RtMap<V> {
    pub(super) const fn new() -> Self {
        Self { ordered: BTreeMap::new(), fast: None }
    }

    fn ensure_fast(&mut self) {
        if self.fast.is_none() {
            let mut m = HashMap::with_capacity_and_hasher(self.ordered.len(), BuildFxAddrHasher::default());
            for (&k, v) in &self.ordered {
                m.insert(k, v.clone());
            }
            self.fast = Some(m);
        }
    }

    #[inline]
    pub(super) fn len(&self) -> usize {
        self.ordered.len()
    }

    #[inline]
    pub(super) fn get(&self, key: &u64) -> Option<&V> {
        match &self.fast {
            Some(m) => m.get(key),
            None => self.ordered.get(key),
        }
    }

    pub(super) fn insert(&mut self, key: u64, value: V) -> Option<V> {
        if on() {
            self.ensure_fast();
            if let Some(m) = &mut self.fast {
                m.insert(key, value.clone());
            }
        }
        self.ordered.insert(key, value)
    }

    pub(super) fn remove(&mut self, key: &u64) -> Option<V> {
        if let Some(m) = &mut self.fast {
            m.remove(key);
        }
        self.ordered.remove(key)
    }

    /// The names in `[from, to)`, in order.
    pub(super) fn range_keys(&self, from: u64, to: u64) -> Vec<u64> {
        self.ordered.range(from..to).map(|(&a, _)| a).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::hash::Hasher as _;

    /// Without the switch the rule is the old one, word for word; with it, compaction flag or this call's ask.
    #[test]
    fn the_compacted_size_rule() {
        for refit in [false, true] {
            for flags in [0u32, 2, 6] {
                for compact_on in [false, true] {
                    for only in [false, true] {
                        for in_asks in [false, true] {
                            let old = !refit && ((flags & 2 != 0 && compact_on) || only);
                            assert_eq!(needs_compacted_size(refit, flags, compact_on, only, false, in_asks), old, "{refit} {flags} {compact_on} {only} {in_asks}");
                            let new = !refit && ((flags & 2 != 0 && compact_on) || in_asks);
                            assert_eq!(needs_compacted_size(refit, flags, compact_on, only, true, in_asks), new, "{refit} {flags} {compact_on} {only} {in_asks}");
                        }
                    }
                }
            }
        }
    }

    /// Addresses that are multiples of 256 do not hash to one place.
    #[test]
    fn the_hash_spreads_title_addresses() {
        let mut seen = BTreeSet::new();
        for k in 0..2000u64 {
            let mut h = FxAddrHasher::default();
            h.write_u64(0x10_0000 + k * 256);
            seen.insert(h.finish());
        }
        assert!(seen.len() > 1990, "only {} distinct finishes", seen.len());
    }

    /// The map with its mirror answers what the tree answers, through insertions, removals and ranges, both ways.
    #[test]
    fn the_mirrored_map_is_the_tree() {
        let mut seed = 5u64;
        let mut next = move || {
            seed = seed.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
            (seed >> 33) as u32
        };
        for opt in [false, true] {
            FORCED.set(Some(opt));
            let mut map: RtMap<u32> = RtMap::new();
            let mut model: BTreeMap<u64, u32> = BTreeMap::new();
            for round in 0..6000 {
                let at = 0x100_0000 + u64::from(next() % 400) * 256;
                if next() % 3 == 0 {
                    assert_eq!(map.remove(&at), model.remove(&at), "round {round} opt {opt}");
                } else {
                    let v = next();
                    assert_eq!(map.insert(at, v), model.insert(at, v), "round {round} opt {opt}");
                }
                assert_eq!(map.len(), model.len(), "round {round} opt {opt}");
                if round % 7 == 0 {
                    for k in 0..400u64 {
                        let at = 0x100_0000 + k * 256;
                        assert_eq!(map.get(&at), model.get(&at), "round {round} opt {opt} key {k}");
                    }
                    let from = 0x100_0000 + u64::from(next() % 200) * 256;
                    let to = from + u64::from(next() % 200) * 256;
                    let want: Vec<u64> = model.range(from..to).map(|(&a, _)| a).collect();
                    assert_eq!(map.range_keys(from, to), want, "round {round} opt {opt}");
                }
            }
            // With the switch on the mirror exists and holds the same; off it was never made.
            assert_eq!(map.fast.is_some(), opt);
            if opt {
                let fast = map.fast.as_ref().unwrap();
                assert_eq!(fast.len(), model.len());
                for (&k, v) in &model {
                    assert_eq!(fast.get(&k), Some(v));
                }
            }
        }
        FORCED.set(None);
    }
}
