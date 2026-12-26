use super::*;

const DEVICE_ALIGN: u64 = 256;
const BC1: u32 = 71;
const BC5: u32 = 83;
const BC7: u32 = 98;
const RGBA8: u32 = 28;
const STEP: usize = 32 << 20;

/// A 2D texture's description as the title gives it: `swizzle` 5 is the mode of its loaded textures (4 KiB).
fn words(format: u32, [width, height]: [u32; 2], mips: u32, swizzle: u32) -> [u32; 14] {
    let mut w = [0u32; 14];
    (w[0], w[4], w[6], w[7]) = (3, width, height, 1 | mips << 16);
    (w[8], w[9], w[11]) = (format, 1, 0x100 | swizzle);
    w
}

fn desc(w: &[u32; 14]) -> ResourceDesc {
    super::super::mipcard::resource_desc(w)
}

fn planned(format: u32, size: [u32; 2], mips: u32) -> Plan {
    plan(&desc(&words(format, size, mips, 5)), u64::MAX, [true; 2]).ok().expect("qualifies")
}

fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = 0x9e37_79b9_7f4a_7c15u64 ^ seed;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// A step's memory of the test's own, and the heap over it.
struct Memory {
    bytes: Vec<u8>,
    heap: Arc<MetalPhysicalHeap>,
}

impl Memory {
    fn new(len: usize) -> Memory {
        let mut bytes = noise(len, 7);
        let heap = Arc::new(MetalPhysicalHeap::for_test(bytes.as_mut_ptr() as usize, len));
        Memory { bytes, heap }
    }

    fn at(&self, offset: usize) -> usize {
        self.heap.cpu_address() + offset
    }

    fn place(&self, offset: usize) -> Place {
        Place { at: self.at(offset), heap: self.heap.clone(), offset }
    }

    fn all(&self) -> Vec<u8> {
        std::hint::black_box(&self.bytes).clone()
    }

    fn write(&mut self, offset: usize, bytes: &[u8]) {
        self.bytes[offset..offset + bytes.len()].copy_from_slice(bytes);
        std::hint::black_box(&mut self.bytes);
    }

    fn stand(&self, p: Plan, offset: usize) -> Result<(), Why> {
        let device = Some((p.order.size, DEVICE_ALIGN));
        let size = p.layout.size as usize;
        stand(p, self.place(offset), size, device)
    }
}

/// `bytes`, the console's, as they come back from Apple's order: its padding under Apple's bytes is zeros.
fn covered(p: &Plan, bytes: &[u8]) -> Vec<u8> {
    let mut own = vec![0; p.order.size as usize];
    p.order.from_console(&p.layout, bytes, &mut own).unwrap();
    let mut to = vec![0; p.layout.size as usize];
    to[own.len()..].copy_from_slice(&bytes[own.len()..p.layout.size as usize]);
    p.order.to_console(&p.layout, &own, &mut to).unwrap();
    to
}

#[test]
fn a_texture_is_turned_where_it_lies_and_no_neighbour_is_touched() {
    for (format, size, mips) in [(BC7, [256, 256], 9), (BC1, [256, 256], 9), (BC5, [1024, 512], 11), (BC1, [64, 64], 1), (BC7, [512, 512], 1)] {
        let m = Memory::new(2 << 20);
        let p = planned(format, size, mips);
        let (offset, own, console) = (0x1_1000, p.order.size as usize, p.layout.size as usize);
        let before = m.all();
        let mut expected = vec![0; own];
        expected.copy_from_slice(&before[offset..offset + own]);
        p.order.from_console(&p.layout, &before[offset..offset + console], &mut expected).unwrap();
        let back = covered(&p, &before[offset..]);
        let at = m.at(offset);
        assert!(!stands(at));
        m.stand(p, offset).unwrap();
        let after = m.all();
        assert_eq!(after[..offset], before[..offset]);
        assert_eq!(after[offset + own..], before[offset + own..], "bytes behind Apple's changed");
        assert_eq!(after[offset..offset + own], expected);

        // The title's readers: the levels as rows, and the memory's start.
        assert!(stands(at) && !stands(at + 4096));
        let p = planned(format, size, mips);
        for i in 0..mips {
            let (width, height, row, rows, bytes) = level(at, i).unwrap();
            assert_eq!((width, height), ((size[0] >> i).max(1), (size[1] >> i).max(1)));
            let mut linear = vec![0; (row * rows) as usize];
            p.layout.detile(&before[offset..offset + console], i, 0, &mut linear, row as usize, 0).unwrap();
            assert!(bytes == linear, "level {i}");
        }
        assert!(level(at, mips).is_none());
        assert_eq!(prefix(at, 100).unwrap(), back[..100]);
        assert_eq!(prefix(at, usize::MAX).unwrap(), back);
        // A reader of the pages, from the middle of the texture to behind it.
        let from = offset + console - 3000;
        let mut read = after[from..from + 9000].to_vec();
        patch(&mut read, m.at(from));
        assert_eq!(read[..3000], back[console - 3000..]);
        assert_eq!(read[3000..], before[from + 3000..from + 9000]);

        released(at, console);
        assert!(!stands(at) && level(at, 0).is_none() && prefix(at, 1).is_none());
        assert_eq!(m.all(), after, "a release writes nothing");
    }
}

#[test]
fn a_texture_that_does_not_qualify_says_why() {
    let why = |w: &[u32; 14], size: u64, on| plan(&desc(w), size, on).err();
    let both = [true; 2];
    let good = words(BC7, [256, 256], 9, 5);
    assert_eq!(why(&good, u64::MAX, both), None);
    assert_eq!(why(&good, u64::MAX, [true, false]), Some(Why::Class));
    assert_eq!(why(&good, planned(BC7, [256, 256], 9).layout.size - 1, both), Some(Why::Unknown), "bytes short");
    assert_eq!(why(&words(RGBA8, [256, 256], 9, 5), u64::MAX, both), Some(Why::Kind));
    assert_eq!(why(&words(BC7, [300, 200], 9, 5), u64::MAX, both), Some(Why::Size));
    let mut array = good;
    array[7] = 6 | 9 << 16;
    assert_eq!(why(&array, u64::MAX, both), Some(Why::Kind));
    let mut written = words(BC7, [256, 256], 9, 5);
    written[12] = 4; // Unordered access.
    assert!(why(&written, u64::MAX, both).is_some());
    let mut linear = good;
    linear[11] = 1;
    assert_eq!(why(&linear, u64::MAX, both), Some(Why::Unknown));

    let m = Memory::new(1 << 20);
    let before = m.all();
    let p = || planned(BC7, [256, 256], 9);
    assert_eq!(m.stand(p(), 128), Err(Why::Alignment));
    let (size, len) = (p().order.size, p().layout.size as usize);
    assert_eq!(stand(p(), m.place(4096), len, Some((size + 256, 256))), Err(Why::Device));
    assert_eq!(stand(p(), m.place(4096), len, Some((size, 512))), Err(Why::Device));
    assert_eq!(stand(p(), m.place(4096), len, None), Err(Why::Device));
    assert_eq!(m.all(), before);
    assert!(!stands(m.at(4096)));
}

#[test]
fn only_a_texture_of_the_same_shape_is_laid_over_it() {
    let m = Memory::new(1 << 20);
    m.stand(planned(BC7, [256, 256], 9), 0).unwrap();
    let r = find(m.at(0)).unwrap();
    let a = args(format::pixel(BC7), 256, 256, 9, READ | VIEWS);
    assert!(fits(&r, &a, 16));
    // BC5 has blocks of the same size, BC1 has not.
    assert!(fits(&r, &TextureArgs { format: format::pixel(BC5), ..a }, 16));
    assert!(!fits(&r, &TextureArgs { format: format::pixel(BC1), ..a }, 8));
    for other in [
        TextureArgs { width: 128, ..a },
        TextureArgs { levels: 8, ..a },
        TextureArgs { layers: 6, ..a },
        TextureArgs { format: format::mtl::RGBA8_UNORM, ..a },
        TextureArgs { usage: READ | 2, ..a },
        TextureArgs { usage: READ | 4, ..a },
        TextureArgs { kind: 5, ..a },
    ] {
        assert!(!fits(&r, &other, 16), "{other:?}");
    }
    released(m.at(0), 1);
    assert!(r.ended());
}

#[test]
fn a_chunk_used_again_holds_the_new_texture() {
    let mut m = Memory::new(1 << 20);
    let offset = 0x2_0000;
    let p = planned(BC7, [256, 256], 9);
    let len = p.layout.size as usize;
    m.stand(p, offset).unwrap();
    let old = find(m.at(offset)).unwrap();
    let turned = m.all();

    // Placed again with nothing read in between: found, not turned twice.
    m.stand(planned(BC7, [256, 256], 9), offset).unwrap();
    assert_eq!(m.all(), turned);
    assert!(Arc::ptr_eq(&old, &find(m.at(offset)).unwrap()));

    // Given back, filled anew, another shape.
    released(m.at(offset), len);
    assert!(old.ended() && take_ended());
    let p = planned(BC1, [128, 128], 8);
    let fresh = noise(len, 99);
    m.write(offset, &fresh);
    let expected = covered(&p, &fresh);
    m.stand(p, offset).unwrap();
    assert_eq!(prefix(m.at(offset), usize::MAX).unwrap(), expected);

    // Filled anew with the release not seen: the bytes are the new ones, not the old one's put back.
    let fresh = noise(len, 100);
    m.write(offset, &fresh);
    let p = planned(BC7, [256, 256], 9);
    let expected = covered(&p, &fresh);
    m.stand(p, offset).unwrap();
    assert_eq!(prefix(m.at(offset), usize::MAX).unwrap(), expected);
    released(m.at(offset), len);
}

#[test]
fn a_read_into_part_of_it_finds_the_rest_in_the_consoles_order() {
    let m = Memory::new(1 << 20);
    let before = m.all();
    let p = planned(BC7, [256, 256], 9);
    let (len, own) = (p.layout.size as usize, p.order.size as usize);
    let back = covered(&p, &before);
    m.stand(p, 0).unwrap();
    m.stand(planned(BC7, [256, 256], 9), 0x4_0000).unwrap();
    let turned = m.all();
    // Beside it: nothing happens.
    overwritten(m.at(len), 0x1_0000);
    assert!(stands(m.at(0)) && stands(m.at(0x4_0000)));
    // Into its middle.
    overwritten(m.at(0x8000), 0x100);
    assert!(!stands(m.at(0)) && stands(m.at(0x4_0000)));
    assert_eq!(m.all()[..len], back);
    // Over all of the other: put back too, as the read may never come.
    let back = covered(&planned(BC7, [256, 256], 9), &before[0x4_0000..]);
    overwritten(m.at(0x4_0000), len);
    assert!(!stands(m.at(0x4_0000)));
    assert_eq!(m.all()[0x4_0000..0x4_0000 + len], back);
    assert_ne!(turned[0x4_0000..0x4_0000 + own], back[..own]);
}

/// A texture copied back lands in the console's order over all of what stands there, not over Apple's.
#[test]
fn a_texture_copied_back_lands_in_the_consoles_order() {
    let m = Memory::new(1 << 20);
    let p = planned(BC7, [256, 256], 9);
    let (layout, len) = (p.layout.clone(), p.layout.size as usize);
    let mut expected = covered(&p, &m.all());
    m.stand(p, 0).unwrap();
    let rows = noise(64 * 64 * 16, 5);
    layout.tile(&mut expected, 0, 0, &rows, 64 * 16, rows.len()).unwrap();
    crate::texback::land_first_level(&layout, m.at(0), &rows, 64 * 16);
    assert!(!stands(m.at(0)));
    assert!(m.all()[..len] == expected[..], "the levels not copied back are the title's, in its order");
}

/// Bytes the title wrote over a texture that ended unseen are not taken for Apple's order and turned about.
#[test]
fn a_read_over_bytes_already_written_leaves_them() {
    let mut m = Memory::new(1 << 20);
    let p = planned(BC7, [256, 256], 9);
    let len = p.layout.size as usize;
    m.stand(p, 0).unwrap();
    let fresh = noise(len, 11);
    m.write(0, &fresh);
    overwritten(m.at(0x8000), 0x100);
    assert!(!stands(m.at(0)));
    assert!(m.all()[..len] == fresh[..]);
}

/// The GPU copied into the texture: what lies there is Apple's order still, whatever the checksum says.
#[test]
fn a_texture_the_gpu_wrote_is_not_turned_twice() {
    let mut m = Memory::new(1 << 20);
    let plan = || planned(BC7, [256, 256], 9);
    let (len, own) = (plan().layout.size as usize, plan().order.size as usize);
    m.stand(plan(), 0).unwrap();
    let made = Placed::new(find(m.at(0)).unwrap());
    // A reader before the copy, whose rows are not kept for the one after.
    prefix(m.at(0), usize::MAX).unwrap();
    let mut wrote = m.all()[..own].to_vec();
    wrote.iter_mut().for_each(|b| *b ^= 0x3C);
    made.gpu_wrote();
    m.write(0, &wrote);
    let mut back = m.all()[..len].to_vec();
    plan().order.to_console(&plan().layout, &wrote, &mut back).unwrap();
    let read = prefix(m.at(0), usize::MAX).unwrap();
    assert!(read[..own] == covered(&plan(), &back)[..own]);

    // Placed again: found as it lies.
    m.stand(plan(), 0).unwrap();
    assert!(m.all()[..own] == wrote[..]);
    assert!(!made.ended());
    // And put back once.
    forget(m.at(0), len);
    assert!(m.all()[..len] == read[..]);
    // Its release is no sign of bytes written behind our back.
    m.stand(plan(), 0).unwrap();
    let r = find(m.at(0)).unwrap();
    Placed::new(r.clone()).gpu_wrote();
    wrote.iter_mut().for_each(|b| *b ^= 1);
    m.write(0, &wrote);
    assert!(r.sum_now() != r.sum && r.intact(), "the GPU's writes are expected");
    released(m.at(0), len);
}

/// Slots of a texture that ended: made null once the GPU is done and the memory is the title's no longer, made
/// anew at once where it has it still or again. No slot, nothing to do.
#[test]
fn slots_that_show_an_ended_texture_are_named_once() {
    // A sync of another test takes what is due before one.
    let _sync = crate::descriptor::exclusive_sync();
    let m = Memory::new(4 << 20);
    let plan = || planned(BC7, [256, 256], 9);
    let len = plan().layout.size as usize;
    let place = |at: usize| {
        m.stand(plan(), at).unwrap();
        Placed::new(find(m.at(at)).unwrap())
    };
    let mine = |due: Vec<(Arc<Record>, Sweep)>, made: &Placed| -> Vec<Sweep> {
        due.into_iter().filter(|(r, _)| Arc::as_ptr(r) == made.record()).map(|(_, s)| s).collect()
    };
    // Given back while a slot shows it.
    let made = place(0);
    made.slot(true);
    made.slot(true);
    made.slot(false);
    released(m.at(0), len);
    assert!(mine(due(true, |_| Some(true)), &made).is_empty(), "a sync does not wait for the GPU, nor ask");
    assert!(mine(due(false, |_| None), &made).is_empty(), "asked again later");
    let at = m.at(0);
    assert_eq!(mine(due(false, |a| (a == at).then_some(false)), &made), [Sweep::Null]);
    assert!(mine(due(false, |_| Some(false)), &made).is_empty(), "once");
    made.slot(false);

    // The memory handed out again, to who knows what.
    let made = place(0x4_0000);
    made.slot(true);
    released(m.at(0x4_0000), len);
    assert_eq!(mine(due(false, |_| Some(true)), &made), [Sweep::Anew]);
    made.slot(false);

    // The same texture placed there again: before the next submission, whatever the GPU still runs.
    let made = place(0x8_0000);
    made.slot(true);
    released(m.at(0x8_0000), len);
    placed_plainly(m.at(0x8_0000), len);
    assert_eq!(mine(due(true, |_| None), &made), [Sweep::Anew]);
    made.slot(false);

    // Put back for a read: the title has the memory still.
    let made = place(0xC_0000);
    made.slot(true);
    overwritten(m.at(0xC_0000), 16);
    assert_eq!(mine(due(true, |_| None), &made), [Sweep::Anew]);
    made.slot(false);

    // No slot: none. A slot that comes to show it after the end: named.
    let made = place(0x10_0000);
    released(m.at(0x10_0000), len);
    assert!(mine(due(false, |_| Some(false)), &made).is_empty());
    made.slot(true);
    assert_eq!(mine(due(false, |_| Some(false)), &made), [Sweep::Null]);
    made.slot(false);
}

/// The title gave a texture back and left its slots as they were: they let go of it, and with it of the step.
#[test]
fn a_step_goes_back_though_slots_are_never_written_again() {
    use crate::descriptor::metal::{MetalHeap, sweep_ended};
    let _sync = crate::descriptor::exclusive_sync();
    let m = Memory::new(1 << 20);
    let holds = || Arc::strong_count(&m.heap) > 1;
    let len = planned(BC7, [256, 256], 9).layout.size as usize;
    let place = |at: usize| {
        m.stand(planned(BC7, [256, 256], 9), at).unwrap();
        crate::metal::texture::tests::synthetic_direct(Placed::new(find(m.at(at)).unwrap()))
    };
    let heap = MetalHeap::bare(1024);
    let (gone, stays) = (place(0), place(0x4_0000));
    heap.show(3, 77, &gone);
    heap.show(700, 78, &gone);
    heap.show(4, 79, &stays);
    released(m.at(0), len);
    assert_eq!(heap.slot(3), (Some(77), true, 77, false));
    let weak = Arc::downgrade(&gone);
    drop(gone);
    assert!(weak.upgrade().is_some(), "held by its slots alone");
    assert_eq!(sweep_ended(due(false, |_| Some(false))), 2);
    assert!(weak.upgrade().is_none(), "gone, and with it its hold of the step");
    for slot in [3, 700] {
        let (key, texture, view, again) = heap.slot(slot);
        assert!(key.is_none() && !texture && view != 77 && view != 78 && !again, "null until the title names it: {:?}", heap.slot(slot));
    }
    assert_eq!(heap.slot(4), (Some(79), true, 79, false), "another's slot is not touched");

    // Put back in the console's order while the title keeps the texture: made again at the next sync, from the
    // same record, and shown as it is until then.
    overwritten(m.at(0x4_0000), len);
    assert!(stays.is_evicted());
    assert_eq!(sweep_ended(due(true, |_| None)), 1);
    assert_eq!(heap.slot(4), (None, true, 79, true));
    drop(heap);
    drop(stays);
    assert!(!holds(), "nothing holds the step any more");
}

thread_local! {
    /// What a test does each time its thread is about to take the lock that keeps every reader out.
    static WRITING: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn before_writing() {
    WRITING.with(|w| w.borrow_mut().as_mut().map(|w| w()));
}

/// Memory with no such texture is freed and read into without the lock that keeps every reader out, and a
/// texture's bytes are turned before it is taken.
#[test]
fn readers_wait_for_no_turning_and_for_nothing_that_meets_no_texture() {
    let m = Memory::new(1 << 20);
    m.stand(planned(BC7, [256, 256], 9), 0).unwrap();
    WRITING.set(Some(Box::new(|| panic!("nothing stands there"))));
    released(m.at(0x8_0000), 0x1_0000);
    overwritten(m.at(0x8_0000), 0x1_0000);
    placed_plainly(m.at(0x8_0000), 0x1_0000);
    // Found as it lies: neither.
    m.stand(planned(BC7, [256, 256], 9), 0).unwrap();

    let p = planned(BC1, [256, 256], 9);
    let (offset, own) = (0x9_0000, p.order.size as usize);
    let mut turned = vec![0; own];
    turned.copy_from_slice(&m.all()[offset..offset + own]);
    p.order.from_console(&p.layout, &m.all()[offset..offset + p.layout.size as usize], &mut turned).unwrap();
    let (at, times) = (m.at(offset), std::rc::Rc::new(std::cell::Cell::new(0)));
    let seen = times.clone();
    WRITING.set(Some(Box::new(move || {
        // SAFETY: the test's own memory, which nothing writes now.
        assert!(unsafe { std::slice::from_raw_parts(at as *const u8, own) } == turned, "turned before the lock");
        seen.set(seen.get() + 1);
    })));
    m.stand(p, offset).unwrap();
    assert_eq!(times.get(), 1);
    WRITING.set(None);
    assert!(stands(m.at(offset)));
    released(m.at(0), 1 << 20);
}

#[test]
fn a_refused_texture_over_one_that_stood_gets_its_bytes_as_the_title_has_them() {
    let mut m = Memory::new(1 << 20);
    let p = planned(BC7, [256, 256], 9);
    let (len, back) = (p.layout.size as usize, covered(&p, &m.all()));
    m.stand(p, 0).unwrap();
    forget(m.at(0), len);
    assert_eq!(m.all()[..len], back, "as they lay: put back");
    m.stand(planned(BC7, [256, 256], 9), 0).unwrap();
    let fresh = noise(len, 3);
    m.write(0, &fresh);
    forget(m.at(0), len);
    assert_eq!(m.all()[..len], fresh, "written anew: left");
    assert!(!stands(m.at(0)));
}

#[test]
fn a_step_is_held_while_a_texture_lies_in_it() {
    let m = Memory::new(1 << 20);
    let held = || Arc::strong_count(&m.heap) > 1;
    assert!(!held());
    m.stand(planned(BC7, [256, 256], 9), 0).unwrap();
    let made = Placed::new(find(m.at(0)).unwrap());
    released(m.at(0), 1 << 20);
    assert!(made.ended() && held());
    drop(made);
    assert!(!held());
}

#[test]
fn off_nothing_is_handed_out_or_changed() {
    assert!(!on() && line(1.0).is_none());
    let m = Memory::new(1 << 20);
    let before = m.all();
    let w = words(BC7, [256, 256], 9, 5);
    let l = crate::mips::Loaded { texture: 0, desc: w, memory: m.at(0), size: 1 << 20, row_prefix_len: 32 };
    assert_eq!(crate::mips::hand_out_loaded(&l), m.at(0) as u64);
    assert!(!crate::mips::is_loaded(m.at(0) as u64));
    assert!(crate::mips::level_image(m.at(0) as u64, 0).is_none());
    assert_eq!(m.all(), before);
    assert!(crate::pager::placing(m.at(0), STEP).is_none());
}

/// The start-up check against a device that keeps the order, and ones that do not.
#[test]
fn the_check_tells_a_device_of_another_order() {
    let order = Order::new(300, 200, 9, 16).unwrap();
    // The GPU as a table of places; `wrong` changes one.
    let places = |wrong: Option<usize>| {
        let mut all = Vec::new();
        for (i, l) in order.levels.iter().enumerate() {
            for y in 0..l.height {
                for x in 0..l.width {
                    all.push(order.offset(i as u32, x, y).unwrap() as usize);
                }
            }
        }
        if let Some(i) = wrong {
            all.swap(i, i + 1);
        }
        all
    };
    let run = |write: Option<usize>, read: Option<usize>, beside: bool| {
        checked(
            &order,
            |rows, region| {
                region.fill(EMPTY);
                for (row, at) in rows.chunks(16).zip(places(write)) {
                    region[GUARD + at..GUARD + at + 16].copy_from_slice(row);
                }
                if beside {
                    *region.last_mut().unwrap() = 0;
                }
                true
            },
            |own, rows| {
                for (row, at) in rows.chunks_mut(16).zip(places(read)) {
                    row.copy_from_slice(&own[at..at + 16]);
                }
                true
            },
        )
    };
    assert_eq!(run(None, None, false), Ok(()));
    assert!(run(Some(100), None, false).unwrap_err().contains("block 100"));
    assert!(run(None, Some(4000), false).is_err());
    assert!(run(None, None, true).is_err());
    assert!(checked(&order, |_, _| false, |_, _| true).is_err());
}

#[test]
fn the_line_says_what_stands_and_why_others_do_not() {
    REFUSED[Why::Size as usize].fetch_add(2, Relaxed);
    let line = said(10.0, 3, 5 << 20);
    assert!(line.starts_with("textures in the game's memory: 3 (5.0 MB)"), "{line}");
    assert!(line.contains("size "), "{line}");
    assert!(line.contains("empty steps they hold 0"), "{line}");
}
