//! mac: a quick hasher for maps keyed by numbers of our own (handles, wrap ids, slots): the standard one, made to stand
//! up to keys an attacker picks, was about 15 % of a recording thread's time.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default)]
pub(crate) struct QuickHasher(u64);

impl QuickHasher {
    #[inline]
    fn mix(&mut self, n: u64) {
        let n = self.0.rotate_left(23) ^ n;
        let h = (n ^ (n >> 29)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        // The table takes its bucket from the low bits, which a product alone leaves to the key's low bits: handles and
        // addresses share those.
        self.0 = h ^ (h >> 32);
    }
}

impl Hasher for QuickHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for part in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..part.len()].copy_from_slice(part);
            self.mix(u64::from_le_bytes(word));
        }
    }

    #[inline]
    fn write_u32(&mut self, n: u32) {
        self.mix(u64::from(n));
    }

    #[inline]
    fn write_u64(&mut self, n: u64) {
        self.mix(n);
    }

    #[inline]
    fn write_usize(&mut self, n: usize) {
        self.mix(n as u64);
    }
}

/// The hasher of these, for one in a `static`.
pub(crate) const QUICK: BuildHasherDefault<QuickHasher> = BuildHasherDefault::new();

pub(crate) type QuickMap<K, V> = HashMap<K, V, BuildHasherDefault<QuickHasher>>;
pub(crate) type QuickSet<K> = HashSet<K, BuildHasherDefault<QuickHasher>>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::BuildHasher;

    #[test]
    fn handles_slots_and_ids_spread_over_the_buckets() {
        let hasher = QuickSet::<u64>::default();
        for (name, step) in [("ids", 1u64), ("handles", 0x90), ("pages", 0x1_0000), ("heaps", 1 << 21)] {
            let (mut buckets, mut tags) = ([0u32; 1024], [0u32; 128]);
            for k in 0..1024 {
                let h = hasher.hasher().hash_one(0x6000_0000_0000 + k * step);
                buckets[h as usize & 1023] += 1;
                tags[(h >> 57) as usize] += 1;
            }
            // 1024 keys drawn at random fill 647 of 1024 buckets.
            assert!(buckets.iter().filter(|&&n| n != 0).count() > 560, "{name}: buckets");
            assert!(buckets.iter().all(|&n| n < 9), "{name}: one bucket");
            assert!(tags.iter().filter(|&&n| n != 0).count() > 100, "{name}: tags");
        }
    }

    #[test]
    fn a_pair_is_not_its_mirror() {
        let hasher = QuickSet::<(u64, u32)>::default();
        assert_ne!(hasher.hasher().hash_one((1u64, 2u32)), hasher.hasher().hash_one((2u64, 1u32)));
        assert_ne!(hasher.hasher().hash_one((0u64, 1u32)), hasher.hasher().hash_one((0u64, 2u32)));
    }
}
