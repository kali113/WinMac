use super::*;
use iced_x86::{Decoder, DecoderOptions, Mnemonic};
use std::cell::Cell;

/// The title's descriptors lie on eight bytes.
#[repr(align(8))]
struct Aligned([u8; 32]);

/// Tables, states, a program and descriptors as the title has them, in memory of the test's own.
struct Title {
    /// Pointers to the states, 4 of each kind, each kind's table 4 long.
    tables: Box<[[usize; 4]; 3]>,
    states: Box<[[u64; 2]; 12]>,
    program: Box<[u64; 14]>,
    vertex: Box<[u8; 0x60]>,
    size: Box<u32>,
    table: Box<usize>,
    no_depth: Box<u16>,
}

impl Title {
    fn new() -> Self {
        let states = Box::new(std::array::from_fn(|i| [0, 0x1000 + i as u64]));
        let at = |i: usize| (&raw const states[i]) as usize;
        let tables = Box::new([0, 4, 8].map(|kind| std::array::from_fn(|i| at(kind + i))));
        let vertex = Box::new([0u8; 0x60]);
        let mut program = Box::new([0u64; 14]);
        program[1] = vertex.as_ptr() as u64;
        program[13] = 0xabcd; // +68h: its hash
        Self { tables, states, program, vertex, size: Box::new(8), table: Box::new(0x10), no_depth: Box::new(3) }
    }

    fn tables(&self) -> Tables {
        let of = |kind: usize| (self.tables[kind].as_ptr() as usize, 4);
        Tables {
            size: &raw const *self.size as usize,
            table: &raw const *self.table as usize,
            blend: of(0),
            depth: of(1),
            raster: of(2),
            no_depth: &raw const *self.no_depth as usize,
        }
    }

    /// Program, no layout, blend 1, depth 2, raster 0, then the bytes 15h to 1Fh.
    fn descriptor(&self) -> [u8; 32] {
        let mut d = [0u8; 32];
        d[..8].copy_from_slice(&(self.program.as_ptr() as u64).to_le_bytes());
        (d[0x10], d[0x12], d[0x14]) = (1, 2, 0);
        for (i, b) in d[0x15..].iter_mut().enumerate() {
            *b = i as u8 + 1;
        }
        d
    }

    fn key(&self, d: &[u8; 32]) -> Option<Key> {
        let d = Aligned(*d);
        // SAFETY: the test's own tables and descriptor.
        unsafe { self.tables().key(d.0.as_ptr() as usize) }
    }
}

#[test]
fn the_tables_are_those_the_lookup_reads() {
    let code: Vec<_> = Decoder::with_ip(64, &LOOKUP, LOOKUP_AT as u64, DecoderOptions::NONE).into_iter().collect();
    assert_eq!(code.iter().map(|i| i.len()).sum::<usize>(), LOOKUP.len());
    let mut named: Vec<usize> =
        code.iter().filter(|i| i.is_ip_rel_memory_operand()).map(|i| i.ip_rel_memory_address() as usize).collect();
    // The states' tables are read at +10h from what the code names; the last table goes by the byte 16h alone.
    assert_eq!(named.pop(), Some(0x75a_4870));
    assert_eq!(named, [NO_DEPTH, BLEND.0 - 0x10, RASTER.0 - 0x10, DEPTH.0 - 0x10]);
    assert!(code.iter().filter(|i| i.mnemonic() == Mnemonic::Push).take(3).map(|i| i.len()).sum::<usize>() == MOVED);
}

#[test]
fn every_input_of_the_lookup_is_in_the_key_and_nothing_else() {
    let mut title = Title::new();
    let d = title.descriptor();
    let key = title.key(&d).unwrap();
    assert_eq!((key.program, key.blend, key.depth, key.raster), (0xabcd, 0x1001, 0x1006, 0x1008));
    let changed = |at: usize, to: u8| {
        let mut other = d;
        other[at] = to;
        title.key(&other)
    };
    for at in [0x10, 0x12, 0x14] {
        assert!(changed(at, 3).is_some_and(|k| k != key), "state at {at:#x}");
        assert_eq!(changed(at, 4), None, "past the table at {at:#x}");
    }
    for (at, byte) in d.into_iter().enumerate().skip(0x15) {
        assert!(changed(at, byte ^ 0x40).is_some_and(|k| k != key), "byte {at:#x}");
    }
    assert_eq!(changed(0x15, d[0x15] | 0x80), Some(key), "the lookup leaves this bit out");
    // Without a depth format the depth state is the title's default, whatever the descriptor says.
    assert_eq!(changed(0x1f, 0).unwrap().depth, 0x1007);
    // A hash that changes in place changes the key.
    title.program[13] = 1;
    assert_eq!(title.key(&d).unwrap().program, 1);
    title.states[1][1] = 2;
    assert_eq!(title.key(&d).unwrap().blend, 2);
    title.tables[0][1] = 0;
    assert_eq!(title.key(&d), None, "no such state");
}

#[test]
fn a_layout_that_counts_is_the_title_s_to_look_up() {
    let mut title = Title::new();
    let mut d = title.descriptor();
    d[8] = 1;
    assert_eq!(title.key(&d), None);
    title.vertex[0x56] = 0x10;
    assert!(title.key(&d).is_some());
    assert_eq!(title.key(&[0; 32]), None, "no program");
}

/// A lookup through `state` whose title gives `object`; and how often the title was asked.
fn look(state: &State, title: &Title, d: &[u8; 32], at_once: bool, object: usize) -> (usize, u32) {
    let asked = Cell::new(0);
    let d = Aligned(*d);
    // SAFETY: the test's own tables and descriptor.
    let given = unsafe {
        state.look_up(&title.tables(), d.0.as_ptr() as usize, at_once, || {
            asked.set(asked.get() + 1);
            object
        })
    };
    (given, asked.get())
}

/// Each test's own thread has its own kept objects.
fn alone(test: impl FnOnce() + Send) {
    std::thread::scope(|s| s.spawn(test).join().unwrap());
}

#[test]
fn an_object_is_asked_for_once_until_the_teardown() {
    alone(|| {
        let (state, mut title) = (State::new(), Title::new());
        let d = title.descriptor();
        assert_eq!(look(&state, &title, &d, false, 7), (7, 1));
        assert_eq!(look(&state, &title, &d, false, 8), (7, 0), "kept");
        assert_eq!(look(&state, &title, &d, true, 8), (8, 1), "at once: the title's");
        state.next_epoch();
        assert_eq!(look(&state, &title, &d, false, 9), (9, 1), "another epoch");
        // The table goes and comes back without a teardown that we saw.
        *title.size = 0;
        assert_eq!(look(&state, &title, &d, false, 0), (0, 1));
        *title.size = 8;
        assert_eq!(look(&state, &title, &d, false, 10), (10, 1));
        assert_eq!(look(&state, &title, &d, false, 11), (10, 0));
    });
}

#[test]
fn what_changed_during_the_lookup_is_not_kept() {
    alone(|| {
        let (state, title) = (State::new(), Title::new());
        let d = title.descriptor();
        let aligned = Aligned(d);
        // SAFETY: the test's own tables and descriptor.
        let through = |during: &dyn Fn()| unsafe {
            state.look_up(&title.tables(), aligned.0.as_ptr() as usize, false, || {
                during();
                5
            })
        };
        assert_eq!(through(&|| state.next_epoch()), 5);
        assert_eq!(look(&state, &title, &d, false, 6), (6, 1), "a teardown began meanwhile");
        state.next_epoch();
        // No object yet: asked again.
        assert_eq!(look(&state, &title, &d, false, 0), (0, 1));
        assert_eq!(look(&state, &title, &d, false, 6), (6, 1));
    });
}

#[test]
fn verify_gives_the_title_s_answer_and_counts() {
    alone(|| {
        let (state, title) = (State::new(), Title::new());
        state.verify.store(true, Ordering::Relaxed);
        let d = title.descriptor();
        assert_eq!(look(&state, &title, &d, false, 7), (7, 1));
        assert_eq!(look(&state, &title, &d, false, 7), (7, 1));
        assert_eq!(look(&state, &title, &d, false, 8), (8, 1));
        assert_eq!((state.checked.load(Ordering::Relaxed), state.differed.load(Ordering::Relaxed)), (2, 1));
    });
}

#[test]
fn many_keys_never_give_another_key_s_object() {
    alone(|| {
        let (state, title) = (State::new(), Title::new());
        let (mut asked, mut wrong) = (0, 0);
        for round in 0..3u32 {
            for n in 0..2000u32 {
                let mut d = title.descriptor();
                d[0x18..0x1c].copy_from_slice(&n.to_le_bytes());
                let object = 1 + n as usize;
                for _ in 0..2 {
                    let (given, times) = look(&state, &title, &d, false, object);
                    wrong += u32::from(given != object);
                    asked += times;
                }
            }
            assert_eq!(wrong, 0, "round {round}");
        }
        // The second of each pair is always kept; with 2,000 keys for 256 places nearly every first is not.
        assert!((5000..=6000).contains(&asked), "{asked}");
    });
}

#[test]
fn keys_spread_over_the_sets() {
    let title = Title::new();
    let mut used = [0u32; SETS];
    for n in 0..1280u32 {
        let mut d = title.descriptor();
        d[0x17..0x1b].copy_from_slice(&n.to_le_bytes());
        used[Cache::set_of(&title.key(&d).unwrap())] += 1;
    }
    assert!(used.iter().all(|&n| n < 40), "{used:?}");
}

#[test]
fn the_switch_is_off_unless_asked() {
    assert_eq!([None, Some(""), Some("0"), Some("1"), Some(" verify ")].map(mode), [Mode::Off, Mode::Off, Mode::Off, Mode::On, Mode::Verify]);
}
