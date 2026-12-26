// SPDX-License-Identifier: GPL-3.0-or-later
//! mac: maps whose keys are the title's own (`WINMAC_MAP_FOLD=1`, off unless set).
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! std's maps hash with SipHash, which keeps a stranger who picks the keys from filling one place of the map. The keys here
//! are shader hashes, addresses of our objects and shapes of the title's resources: nobody picks them against us. Under
//! Rosetta a lookup in such a map took 11 to 14 ns with SipHash and 3 to 4 ns with one multiply for each word of the key.
//! Only the places in the map change; nothing depends on their order (std's own order differs from run to run).

use std::hash::{BuildHasher, DefaultHasher, Hasher, RandomState};

/// A map that hashes as std's does, or by folding: read once a map, when it is made.
pub(crate) type FoldMap<K, V> = std::collections::HashMap<K, V, Fold>;

#[derive(Clone)]
pub(crate) enum Fold {
    Std(RandomState),
    Folded,
}

impl Fold {
    pub(crate) fn new(folded: bool) -> Fold {
        if folded { Fold::Folded } else { Fold::Std(RandomState::new()) }
    }
}

impl Default for Fold {
    fn default() -> Fold {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        Fold::new(*ON.get_or_init(|| crate::switch::on("WINMAC_MAP_FOLD")))
    }
}

impl BuildHasher for Fold {
    type Hasher = Folder;
    #[inline]
    fn build_hasher(&self) -> Folder {
        match self {
            Fold::Std(state) => Folder::Std(state.build_hasher()),
            Fold::Folded => Folder::Folded(0),
        }
    }
}

pub(crate) enum Folder {
    Std(DefaultHasher),
    Folded(u64),
}

/// Each word is multiplied in; [`Hasher::finish`] folds the upper half, which every bit of the key has a say in, into the
/// lower one, from which a map takes the place.
#[inline]
fn mix(hash: u64, word: u64) -> u64 {
    (hash.rotate_left(26) ^ word).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

macro_rules! words {
    ($($name:ident: $t:ty),*) => {
        $(#[inline]
        fn $name(&mut self, n: $t) {
            match self {
                Folder::Std(h) => h.$name(n),
                Folder::Folded(h) => *h = mix(*h, n as u64),
            }
        })*
    };
}

impl Hasher for Folder {
    #[inline]
    fn finish(&self) -> u64 {
        match self {
            Folder::Std(h) => h.finish(),
            Folder::Folded(h) => h ^ (h >> 32),
        }
    }

    fn write(&mut self, bytes: &[u8]) {
        match self {
            Folder::Std(h) => h.write(bytes),
            Folder::Folded(h) => {
                for part in bytes.chunks(8) {
                    let mut word = [0; 8];
                    word[..part.len()].copy_from_slice(part);
                    *h = mix(*h, u64::from_le_bytes(word));
                }
            }
        }
    }

    words!(write_u8: u8, write_u16: u16, write_u32: u32, write_u64: u64, write_usize: usize);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever comes and goes, a folding map answers as std's.
    #[test]
    fn a_folding_map_answers_as_stds_does() {
        let mut plain = std::collections::HashMap::new();
        let mut maps = [FoldMap::with_hasher(Fold::new(false)), FoldMap::with_hasher(Fold::new(true))];
        let mut x = 0x1234_5678_9abc_def1u64;
        for i in 0..20_000u64 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            // Few keys, in the shapes the maps have: an address, a hash and a name, a run of fields.
            let key = (0x7_0000_0000 + (x % 512) * 0x1_0000, ["compute", "pixel", "vertex"][(x >> 20) as usize % 3], (x >> 30) as u32 % 4);
            if x >> 60 < 5 {
                let was = plain.remove(&key);
                assert!(maps.iter_mut().all(|m| m.remove(&key) == was));
            } else {
                let was = plain.insert(key, i);
                assert!(maps.iter_mut().all(|m| m.insert(key, i) == was));
            }
        }
        assert!(plain.len() > 1000);
        for m in &maps {
            assert_eq!(m.len(), plain.len());
            assert!(plain.iter().all(|(k, v)| m.get(k) == Some(v)));
        }
    }

    /// Keys as the maps have them (addresses in steps of a page or a large page, hashes, small numbers) spread over the
    /// places: no more keys share the lowest bits than chance would have.
    #[test]
    fn keys_of_the_title_spread_over_the_places() {
        let place = |k: &dyn Fn(&mut Folder)| {
            let mut h = Fold::new(true).build_hasher();
            k(&mut h);
            h.finish()
        };
        for step in [1u64, 8, 0x40, 0x1000, 0x4000, 0x1_0000, 0x20_0000, 0x1_0000_0000] {
            let (mut low, mut tag) = ([0u32; 1024], [0u32; 128]);
            for i in 0..4096u64 {
                let h = place(&|h: &mut Folder| {
                    h.write_u64(0x6_1000_0000 + i * step);
                    h.write_u32(7);
                });
                low[h as usize % 1024] += 1;
                tag[(h >> 57) as usize] += 1;
            }
            assert!(low.iter().all(|&n| n <= 20), "step {step:#x}: {:?}", low.iter().max());
            assert!(tag.iter().all(|&n| n <= 100), "step {step:#x}: {:?}", tag.iter().max());
        }
    }
}
