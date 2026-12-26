//! mac: what every thread touches at every call, kept apart by thread.
//!
//! A lock that many threads only share, or a count they all add to, is one cache line that goes from core to core. With
//! eight threads writing views at once, a record of 12 bytes took 1.85 us instead of 19 ns: all of it was two such
//! lines on their way. Here each thread uses a line of its own, and who wants the whole goes through them all.

use std::ops::Deref;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

#[cfg(any(windows, test))]
pub(crate) use shared::Shared;

/// How many threads that come at once each have a part of their own.
const PARTS: usize = 32;

/// The calling thread's part.
#[inline]
fn part() -> usize {
    static THREADS: AtomicUsize = AtomicUsize::new(0);
    thread_local! {
        static PART: usize = THREADS.fetch_add(1, Relaxed) % PARTS;
    }
    // A thread on its way out may have no storage left.
    PART.try_with(|&part| part).unwrap_or(0)
}

/// What it holds is alone on its cache line (128 bytes on Apple's processors).
#[repr(align(128))]
pub(crate) struct Line<T>(pub(crate) T);

impl<T> Deref for Line<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

/// The lock. (What it guards is Windows code's.)
#[cfg(any(windows, test))]
mod shared {
    use std::cell::UnsafeCell;
    use std::ops::{Deref, DerefMut};
    use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

    use super::{Line, PARTS, part};

    /// A [`RwLock`] for what many threads read at every call and few ever change. It is a lock for each part: who reads
    /// shares its thread's, who changes the value holds them all, taken in their order. (As with the one lock, a thread
    /// that reads must not ask again before it is done: a change may wait in between.)
    pub(crate) struct Shared<T> {
        parts: [Line<RwLock<()>>; PARTS],
        value: Line<UnsafeCell<T>>,
    }

    // SAFETY: the value is only reached through a `Reading`, which shares one part, or a `Writing`, which holds every part
    // alone: references for reading from any number of threads, or one for writing, as `RwLock<T>` gives them out.
    unsafe impl<T: Send + Sync> Sync for Shared<T> {}

    /// A [`Shared`]'s value, for reading.
    pub(crate) struct Reading<'a, T> {
        value: &'a T,
        _part: RwLockReadGuard<'a, ()>,
    }

    /// A [`Shared`]'s value, held alone.
    pub(crate) struct Writing<'a, T> {
        value: &'a mut T,
        _parts: [RwLockWriteGuard<'a, ()>; PARTS],
    }

    impl<T> Shared<T> {
        pub(crate) const fn new(value: T) -> Self {
            Shared { parts: [const { Line(RwLock::new(())) }; PARTS], value: Line(UnsafeCell::new(value)) }
        }

        #[inline]
        pub(crate) fn read(&self) -> Reading<'_, T> {
            let part = self.parts[part()].read().unwrap_or_else(|e| e.into_inner());
            // SAFETY: a writer needs this part alone too, so there is none as long as the guard lives.
            Reading { value: unsafe { &*self.value.get() }, _part: part }
        }

        pub(crate) fn write(&self) -> Writing<'_, T> {
            let parts = std::array::from_fn(|part| self.parts[part].write().unwrap_or_else(|e| e.into_inner()));
            // SAFETY: every reader shares a part, and every writer holds them all: with all of them held alone there is no
            // other as long as the guards live.
            Writing { value: unsafe { &mut *self.value.get() }, _parts: parts }
        }
    }

    impl<T> Deref for Reading<'_, T> {
        type Target = T;

        #[inline]
        fn deref(&self) -> &T {
            self.value
        }
    }

    impl<T> Deref for Writing<'_, T> {
        type Target = T;

        fn deref(&self) -> &T {
            self.value
        }
    }

    impl<T> DerefMut for Writing<'_, T> {
        fn deref_mut(&mut self) -> &mut T {
            self.value
        }
    }
}

/// Counts every thread adds to, each to its part's.
pub(crate) struct Counts<const N: usize>([Line<[AtomicU64; N]>; PARTS]);

impl<const N: usize> Counts<N> {
    pub(crate) const fn new() -> Self {
        Counts([const { Line([const { AtomicU64::new(0) }; N]) }; PARTS])
    }

    #[inline]
    pub(crate) fn add(&self, at: usize, n: u64) {
        self.0[part()][at].fetch_add(n, Relaxed);
    }

    /// What count `at` stands at.
    #[cfg(test)]
    pub(crate) fn now(&self, at: usize) -> u64 {
        self.0.iter().map(|part| part[at].load(Relaxed)).sum()
    }

    /// What was added to count `at` since it was last taken.
    #[cfg(any(windows, test))]
    pub(crate) fn take(&self, at: usize) -> u64 {
        self.0.iter().map(|part| part[at].swap(0, Relaxed)).sum()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::RwLock;

    use super::*;

    /// Threads that read see each change whole and in order, in whichever part they are; two that write are never in it
    /// together; what all threads counted adds up and is taken once.
    #[test]
    fn a_change_is_seen_whole_from_every_part() {
        static PAIR: Shared<(u64, Vec<u64>)> = Shared::new((0, Vec::new()));
        static COUNTS: Counts<2> = Counts::new();
        const THREADS: u64 = PARTS as u64 + 8;
        const CHANGES: u64 = 300;
        assert_eq!(size_of::<Line<RwLock<()>>>(), 128);
        std::thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(|| {
                    let mut last = 0;
                    while last < 2 * CHANGES {
                        let held = PAIR.read();
                        assert_eq!(held.0, held.1.len() as u64, "a change is seen whole");
                        assert!(held.0 >= last, "and never taken back");
                        last = held.0;
                        drop(held);
                        COUNTS.add(1, 1);
                    }
                    COUNTS.add(0, last);
                });
            }
            for _ in 0..2 {
                scope.spawn(|| {
                    for _ in 0..CHANGES {
                        let mut pair = PAIR.write();
                        let n = pair.0;
                        pair.1.push(n);
                        std::hint::black_box(&mut *pair);
                        pair.0 = n + 1;
                    }
                });
            }
        });
        assert!(PAIR.read().1.iter().copied().eq(0..2 * CHANGES), "one change after the other");
        assert_eq!((COUNTS.now(0), COUNTS.take(0), COUNTS.take(0)), (THREADS * 2 * CHANGES, THREADS * 2 * CHANGES, 0));
        assert!(COUNTS.take(1) >= THREADS);
    }

    /// A thread that panics with the value held leaves it as it is to the others, as every lock here is used.
    #[test]
    fn a_panic_does_not_lock_the_others_out() {
        static VALUE: Shared<u32> = Shared::new(1);
        let failed = std::thread::spawn(|| {
            let mut value = VALUE.write();
            *value = 2;
            panic!("with the value held");
        });
        assert!(failed.join().is_err());
        assert_eq!(*VALUE.read(), 2);
        *VALUE.write() += 1;
        assert_eq!(*VALUE.read(), 3);
    }
}
