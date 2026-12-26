//! The order Apple's GPUs keep the bytes of a 2D texture of a block format
//! (BC1 to BC7) in, and copies between it, the console's order
//! ([`crate::texture`]) and plain rows (`WINMAC_DIRECT_TEXTURES`).
//!
//! Apple documents no such order, so it is a claim to be checked on each
//! device before any use (`winmac_gpu::metal::direct` does, at the start):
//! what stands here was read off textures placed over a shared buffer in a
//! placement heap, for the element sizes of the block formats, on one device
//! only so far: the virtual GPU of a hosted Mac under macOS 26.
//!
//! A level is cut into tiles of 16 KiB (64x32 blocks of 8 bytes, 32x32 of
//! 16), kept row by row; inside a tile the blocks lie in Z order, x first,
//! and once one axis has no bits left the other's follow each other. An axis
//! shorter than a tile is padded to a power of two. The levels follow each
//! other from the finest on, each on 128 bytes. A texture of more than one
//! level takes the space of its whole chain, of one level that level's; the
//! size is rounded to 256 bytes.

use crate::texture::{Dimension, Error, Layout};

/// The bytes of a tile.
const TILE: u32 = 16 << 10;
/// What each level starts on.
const LEVEL_ALIGN: u64 = 128;
/// What the whole texture's size is rounded to, and its place in a heap.
pub const ALIGN: u64 = 256;

/// One level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Level {
    /// Blocks.
    pub width: u32,
    pub height: u32,
    /// Bytes from the texture's start.
    pub offset: u64,
    /// Its bytes, padding included.
    pub size: u64,
    /// The tile's extent for this level (a power of two each), in blocks, and the tiles in a row.
    tile: (u32, u32),
    across: u32,
}

/// The order of one 2D texture of a block format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Order {
    pub element: u32,
    pub levels: Vec<Level>,
    pub size: u64,
}

/// `v`'s bits spread to the places a tile of `w` by `h` blocks gives one axis: `x` or y.
fn weave(v: u32, w: u32, h: u32, x: bool) -> u32 {
    let (wb, hb) = (w.trailing_zeros(), h.trailing_zeros());
    let (mine, other) = if x { (wb, hb) } else { (hb, wb) };
    (0..mine)
        .map(|b| {
            // Bits of the other axis below this one: x goes first at each step.
            let below = if x { b.min(other) } else { (b + 1).min(other) };
            (v >> b & 1) << (b + below)
        })
        .sum()
}

impl Order {
    /// The order of a texture of `width` by `height` texels with `levels`
    /// levels, in 4x4 blocks of `element` bytes (8 or 16); none for another
    /// shape.
    pub fn new(width: u32, height: u32, levels: u32, element: u32) -> Option<Order> {
        let most = 32 - width.max(height).leading_zeros();
        if width == 0 || height == 0 || width.max(height) > 1 << 14 || levels == 0 || levels > most || !matches!(element, 8 | 16) {
            return None;
        }
        let full = if element == 8 { (64, 32) } else { (32, 32) };
        debug_assert_eq!(full.0 * full.1 * element, TILE);
        let mut at = 0u64;
        let mut all = Vec::with_capacity(levels as usize);
        // The space is the whole chain's where there is more than one level.
        for i in 0..if levels > 1 { most } else { 1 } {
            let (w, h) = ((width >> i).max(1).div_ceil(4), (height >> i).max(1).div_ceil(4));
            let tile = (w.next_power_of_two().min(full.0), h.next_power_of_two().min(full.1));
            let (across, down) = (w.div_ceil(tile.0), h.div_ceil(tile.1));
            let size = u64::from(across) * u64::from(down) * u64::from(tile.0 * tile.1 * element);
            if i < levels {
                all.push(Level { width: w, height: h, offset: at, size, tile, across });
            }
            at += size.next_multiple_of(LEVEL_ALIGN);
        }
        Some(Order { element, levels: all, size: at.next_multiple_of(ALIGN) })
    }

    /// For each column of `level`, and for each row, what it adds to a
    /// block's byte offset in the texture (the rows' hold the level's own).
    fn axes(&self, level: &Level) -> (Vec<usize>, Vec<usize>) {
        let (tw, th) = level.tile;
        let tile = (tw * th) as usize;
        let e = self.element as usize;
        let x = (0..level.width).map(|x| ((x / tw) as usize * tile + weave(x % tw, tw, th, true) as usize) * e).collect();
        let y = (0..level.height)
            .map(|y| {
                level.offset as usize + ((y / th) as usize * level.across as usize * tile + weave(y % th, tw, th, false) as usize) * e
            })
            .collect();
        (x, y)
    }

    /// The byte offset of block (`x`, `y`) of `level`.
    pub fn offset(&self, level: u32, x: u32, y: u32) -> Option<u64> {
        let l = self.levels.get(level as usize)?;
        if x >= l.width || y >= l.height {
            return None;
        }
        let (tw, th) = l.tile;
        let tile = u64::from(y / th) * u64::from(l.across) + u64::from(x / tw);
        let inside = weave(x % tw, tw, th, true) + weave(y % th, tw, th, false);
        Some(l.offset + (tile * u64::from(tw * th) + u64::from(inside)) * u64::from(self.element))
    }

    /// Whether `layout` is this texture in the console's order: the same
    /// blocks, one slice, an order whose addresses are known.
    fn matches(&self, layout: &Layout) -> bool {
        layout.desc.dimension == Dimension::Tex2d
            && layout.desc.depth == 1
            && layout.desc.block == 4
            && layout.desc.element_bytes == self.element
            && layout.addressable()
            && layout.mips.len() >= self.levels.len()
            && self.levels.iter().zip(&layout.mips).all(|(l, m)| (l.width, l.height) == (m.width, m.height))
    }

    /// The console's bytes `from` (all of `layout`) into this order in `to`.
    /// Bytes of `to` that belong to no block keep what they held.
    pub fn from_console(&self, layout: &Layout, from: &[u8], to: &mut [u8]) -> Result<(), Error> {
        self.both(layout, from.len(), to.len())?;
        self.each(layout, |console, own, n| {
            // SAFETY: `both` checked both lengths; every place lies inside its layout's size.
            unsafe { std::ptr::copy_nonoverlapping(from.as_ptr().add(console), to.as_mut_ptr().add(own), n) }
        });
        Ok(())
    }

    /// This order's bytes `from` into the console's order in `to`. The
    /// console layout's padding keeps what `to` held.
    pub fn to_console(&self, layout: &Layout, from: &[u8], to: &mut [u8]) -> Result<(), Error> {
        self.both(layout, to.len(), from.len())?;
        self.each(layout, |console, own, n| {
            // SAFETY: as in `from_console`.
            unsafe { std::ptr::copy_nonoverlapping(from.as_ptr().add(own), to.as_mut_ptr().add(console), n) }
        });
        Ok(())
    }

    fn both(&self, layout: &Layout, console: usize, own: usize) -> Result<(), Error> {
        if !self.matches(layout) {
            return Err(Error::Unsupported);
        }
        if (console as u64) < layout.size || (own as u64) < self.size {
            return Err(Error::TooSmall);
        }
        Ok(())
    }

    /// Calls `copy(console offset, own offset, bytes)` for every block, two
    /// by two where both orders keep a 2x2 square of blocks together the
    /// same way, else one by one.
    #[inline(always)]
    fn each(&self, layout: &Layout, mut copy: impl FnMut(usize, usize, usize)) {
        let e = self.element as usize;
        for (i, l) in self.levels.iter().enumerate() {
            let (ox, oy) = self.axes(l);
            let (cx, cy) = layout.axis_offsets(i as u32);
            let (w, h) = (l.width as usize, l.height as usize);
            // Two by two squares of blocks that both keep together, in one order.
            let pairs = |a: &[usize], step: usize| a.chunks_exact(2).all(|p| p[1] == p[0] + step);
            let square = w.is_multiple_of(2)
                && h.is_multiple_of(2)
                && pairs(&ox, e)
                && pairs(&cx, e)
                && pairs(&oy, 2 * e)
                && pairs(&cy, 2 * e);
            if square {
                for y in (0..h).step_by(2) {
                    let (o, c) = (oy[y], cy[y]);
                    for x in (0..w).step_by(2) {
                        // A constant length each, for plain loads and stores.
                        if e == 8 { copy(c + cx[x], o + ox[x], 32) } else { copy(c + cx[x], o + ox[x], 64) }
                    }
                }
            } else {
                for y in 0..h {
                    let (o, c) = (oy[y], cy[y]);
                    for x in 0..w {
                        if e == 8 { copy(c + cx[x], o + ox[x], 8) } else { copy(c + cx[x], o + ox[x], 16) }
                    }
                }
            }
        }
    }

    /// Level `level` of the texture `from` (this order) as plain rows of
    /// blocks, tightly packed.
    pub fn level_rows(&self, from: &[u8], level: u32) -> Option<Vec<u8>> {
        let l = self.levels.get(level as usize)?;
        if (from.len() as u64) < self.size {
            return None;
        }
        let e = self.element as usize;
        let (ox, oy) = self.axes(l);
        let mut out = Vec::with_capacity(l.width as usize * l.height as usize * e);
        for o in &oy {
            for x in &ox {
                out.extend_from_slice(&from[o + x..o + x + e]);
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::texture::{Desc, Swizzle};

    /// Sizes the device gave for such textures: bytes of a block, texels,
    /// levels, `heapTextureSizeAndAlign`'s size (its alignment was 256 for
    /// all; shared and private storage alike).
    #[rustfmt::skip]
    const SIZES: &[(u32, u32, u32, u32, u64)] = &[
        (8, 16, 16, 1, 256),
        (8, 16, 16, 3, 768),
        (8, 16, 16, 5, 768),
        (8, 32, 32, 1, 512),
        (8, 32, 32, 4, 1280),
        (8, 32, 32, 6, 1280),
        (8, 64, 64, 1, 2048),
        (8, 64, 64, 5, 3328),
        (8, 64, 64, 7, 3328),
        (8, 64, 256, 1, 8192),
        (8, 64, 256, 7, 11520),
        (8, 64, 256, 9, 11520),
        (8, 96, 96, 1, 8192),
        (8, 96, 96, 5, 11264),
        (8, 96, 96, 7, 11264),
        (8, 128, 64, 1, 4096),
        (8, 128, 64, 6, 6144),
        (8, 128, 64, 8, 6144),
        (8, 128, 128, 1, 8192),
        (8, 128, 128, 6, 11520),
        (8, 128, 128, 8, 11520),
        (8, 256, 256, 1, 32768),
        (8, 256, 256, 7, 44288),
        (8, 256, 256, 9, 44288),
        (8, 300, 200, 1, 65536),
        (8, 300, 200, 7, 87808),
        (8, 300, 200, 9, 87808),
        (8, 512, 128, 1, 32768),
        (8, 512, 128, 8, 44288),
        (8, 512, 128, 10, 44288),
        (8, 512, 512, 1, 131072),
        (8, 512, 512, 8, 175360),
        (8, 512, 512, 10, 175360),
        (8, 512, 2048, 1, 524288),
        (8, 512, 2048, 10, 699648),
        (8, 512, 2048, 12, 699648),
        (8, 1024, 512, 1, 262144),
        (8, 1024, 512, 9, 350208),
        (8, 1024, 512, 11, 350208),
        (8, 1024, 1024, 1, 524288),
        (8, 1024, 1024, 9, 699648),
        (8, 1024, 1024, 11, 699648),
        (8, 2048, 2048, 1, 2097152),
        (8, 2048, 2048, 10, 2796800),
        (8, 2048, 2048, 12, 2796800),
        (8, 4096, 4096, 1, 8388608),
        (8, 4096, 4096, 11, 11185408),
        (8, 4096, 4096, 13, 11185408),
        (16, 16, 16, 1, 256),
        (16, 16, 16, 3, 768),
        (16, 16, 16, 5, 768),
        (16, 32, 32, 1, 1024),
        (16, 32, 32, 4, 1792),
        (16, 32, 32, 6, 1792),
        (16, 64, 64, 1, 4096),
        (16, 64, 64, 5, 5888),
        (16, 64, 64, 7, 5888),
        (16, 64, 256, 1, 16384),
        (16, 64, 256, 7, 22528),
        (16, 64, 256, 9, 22528),
        (16, 96, 96, 1, 16384),
        (16, 96, 96, 5, 22272),
        (16, 96, 96, 7, 22272),
        (16, 128, 64, 1, 8192),
        (16, 128, 64, 6, 11520),
        (16, 128, 64, 8, 11520),
        (16, 128, 128, 1, 16384),
        (16, 128, 128, 6, 22272),
        (16, 128, 128, 8, 22272),
        (16, 256, 256, 1, 65536),
        (16, 256, 256, 7, 87808),
        (16, 256, 256, 9, 87808),
        (16, 300, 200, 1, 98304),
        (16, 300, 200, 7, 142336),
        (16, 300, 200, 9, 142336),
        (16, 512, 128, 1, 65536),
        (16, 512, 128, 8, 88064),
        (16, 512, 128, 10, 88064),
        (16, 512, 512, 1, 262144),
        (16, 512, 512, 8, 349952),
        (16, 512, 512, 10, 349952),
        (16, 512, 2048, 1, 1048576),
        (16, 512, 2048, 10, 1398784),
        (16, 512, 2048, 12, 1398784),
        (16, 1024, 512, 1, 524288),
        (16, 1024, 512, 9, 699648),
        (16, 1024, 512, 11, 699648),
        (16, 1024, 1024, 1, 1048576),
        (16, 1024, 1024, 9, 1398528),
        (16, 1024, 1024, 11, 1398528),
        (16, 2048, 2048, 1, 4194304),
        (16, 2048, 2048, 10, 5592832),
        (16, 2048, 2048, 12, 5592832),
        (16, 4096, 4096, 1, 16777216),
        (16, 4096, 4096, 11, 22370048),
        (16, 4096, 4096, 13, 22370048),
    ];

    fn console(width: u32, height: u32, mips: u32, element_bytes: u32, swizzle: Swizzle) -> Layout {
        Layout::new(&Desc {
            dimension: Dimension::Tex2d, width, height, depth: 1, mips, element_bytes, block: 4, samples: 1, swizzle,
        })
        .unwrap()
    }

    fn noise(len: u64) -> Vec<u8> {
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    }

    #[test]
    fn sizes_are_the_devices() {
        for &(e, w, h, m, size) in SIZES {
            assert_eq!(Order::new(w, h, m, e).unwrap().size, size, "{w}x{h}, {m} levels, {e} bytes a block");
        }
    }

    /// Places read off the device: BC7 1024x1024 (32x32 blocks a tile) and BC1 (64x32).
    #[test]
    fn places_are_z_order_in_tiles() {
        let o = Order::new(1024, 1024, 1, 16).unwrap();
        let at = |x, y| o.offset(0, x, y).unwrap() / 16;
        assert_eq!([at(1, 0), at(2, 0), at(4, 0), at(8, 0), at(16, 0), at(32, 0)], [1, 4, 16, 64, 256, 1024]);
        assert_eq!([at(0, 1), at(0, 2), at(0, 4), at(0, 8), at(0, 16), at(0, 32)], [2, 8, 32, 128, 512, 8192]);
        let o = Order::new(1024, 1024, 1, 8).unwrap();
        let at = |x, y| o.offset(0, x, y).unwrap() / 8;
        assert_eq!([at(1, 0), at(2, 0), at(4, 0), at(8, 0), at(16, 0), at(32, 0), at(64, 0)], [1, 4, 16, 64, 256, 1024, 2048]);
        assert_eq!([at(0, 1), at(0, 2), at(0, 4), at(0, 8), at(0, 16), at(0, 32)], [2, 8, 32, 128, 512, 8192]);
    }

    #[test]
    fn every_block_has_its_own_place_inside() {
        for (w, h, m, e) in [(300, 200, 9, 16), (96, 96, 7, 8), (64, 1024, 11, 16), (1024, 64, 11, 8), (24, 4, 2, 8), (5, 5, 3, 16)] {
            let o = Order::new(w, h, m, e).unwrap();
            let mut seen = std::collections::HashSet::new();
            for (i, l) in o.levels.iter().enumerate() {
                let (ax, ay) = o.axes(l);
                for y in 0..l.height {
                    for x in 0..l.width {
                        let at = o.offset(i as u32, x, y).unwrap();
                        assert_eq!(at, (ax[x as usize] + ay[y as usize]) as u64);
                        assert!(at >= l.offset && at + u64::from(e) <= l.offset + l.size && at % u64::from(e) == 0);
                        assert!(at + u64::from(e) <= o.size && seen.insert(at));
                    }
                }
            }
            assert_eq!(o.offset(m, 0, 0), None);
            assert_eq!(o.offset(0, w.div_ceil(4), 0), None);
        }
    }

    #[test]
    fn copies_agree_with_the_places_and_go_back() {
        for swizzle in [Swizzle::SW_4KB_S, Swizzle::SW_64KB_S, Swizzle::SW_64KB_D, Swizzle::LINEAR] {
            for (w, h, m, e) in [(256, 256, 9, 16), (256, 256, 9, 8), (300, 200, 9, 16), (300, 200, 1, 8), (128, 512, 4, 8), (4, 4, 1, 16), (20, 12, 5, 8)] {
                let layout = console(w, h, m, e, swizzle);
                let o = Order::new(w, h, m, e).unwrap();
                let from = noise(layout.size);
                let mut own = vec![0xee; o.size as usize];
                o.from_console(&layout, &from, &mut own).unwrap();
                let n = e as usize;
                let mut touched = vec![false; own.len()];
                for (i, l) in o.levels.iter().enumerate() {
                    let rows = o.level_rows(&own, i as u32).unwrap();
                    assert_eq!(rows.len(), (l.width * l.height * e) as usize);
                    for y in 0..l.height {
                        for x in 0..l.width {
                            let c = layout.offset(i as u32, x, y, 0).unwrap() as usize;
                            let a = o.offset(i as u32, x, y).unwrap() as usize;
                            assert_eq!(own[a..a + n], from[c..c + n]);
                            let r = (y * l.width + x) as usize * n;
                            assert_eq!(rows[r..r + n], from[c..c + n]);
                            touched[a..a + n].fill(true);
                        }
                    }
                }
                assert!(own.iter().zip(&touched).all(|(&b, &t)| t || b == 0xee), "padding was written");
                // Back into the bytes it came from: nothing changes. Into empty ones: every block returns.
                let mut back = from.clone();
                o.to_console(&layout, &own, &mut back).unwrap();
                assert_eq!(back, from);
                let mut back = vec![0; from.len()];
                o.to_console(&layout, &own, &mut back).unwrap();
                let mut again = vec![0xee; own.len()];
                o.from_console(&layout, &back, &mut again).unwrap();
                assert_eq!(again, own);
            }
        }
    }

    #[test]
    fn other_shapes_and_short_buffers_are_refused() {
        assert_eq!(Order::new(0, 4, 1, 8), None);
        assert_eq!(Order::new(64, 64, 8, 8), None);
        assert_eq!(Order::new(64, 64, 1, 4), None);
        let o = Order::new(64, 64, 1, 8).unwrap();
        let layout = console(64, 64, 1, 8, Swizzle::SW_4KB_S);
        let from = vec![0; layout.size as usize];
        let mut own = vec![0; o.size as usize];
        assert!(o.from_console(&layout, &from[1..], &mut own).is_err());
        assert!(o.from_console(&layout, &from, &mut own[1..]).is_err());
        assert!(o.from_console(&console(64, 128, 1, 8, Swizzle::SW_4KB_S), &noise(1 << 16), &mut own).is_err());
        assert!(o.from_console(&layout, &from, &mut own).is_ok());
    }

    /// Whether a power-of-two texture's own console bytes have room for this order.
    #[test]
    fn console_bytes_have_room() {
        for e in [8, 16] {
            for log in 6..12 {
                let layout = console(1 << log, 1 << log, log + 1, e, Swizzle::SW_4KB_S);
                assert!(Order::new(1 << log, 1 << log, log + 1, e).unwrap().size <= layout.size);
            }
        }
        // 300x200 pads to whole tiles: more than the console's.
        assert!(Order::new(300, 200, 1, 16).unwrap().size > console(300, 200, 1, 16, Swizzle::SW_4KB_S).size);
    }

    /// `cargo test --release -p winmac-formats apple -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn conversion_against_detile() {
        for (w, e) in [(1024, 16), (1024, 8), (256, 16), (256, 8)] {
            let m = 11 - (w == 256) as u32 * 2;
            let layout = console(w, w, m, e, Swizzle::SW_4KB_S);
            let o = Order::new(w, w, m, e).unwrap();
            let from = noise(layout.size);
            let mut scratch = from.clone();
            let mut own = vec![0; o.size as usize];
            let mut rows: Vec<Vec<u8>> = o.levels.iter().map(|l| vec![0; (l.width * l.height * e) as usize]).collect();
            let time = |f: &mut dyn FnMut()| {
                let mut all: Vec<f64> = (0..41).map(|_| { let t = std::time::Instant::now(); f(); t.elapsed().as_secs_f64() * 1e6 }).collect();
                all.sort_by(f64::total_cmp);
                all[20]
            };
            let copy = time(&mut || scratch.copy_from_slice(std::hint::black_box(&from)));
            let to = time(&mut || o.from_console(&layout, std::hint::black_box(&scratch), &mut own).unwrap());
            let detile = time(&mut || {
                for (i, (l, r)) in o.levels.iter().zip(&mut rows).enumerate() {
                    layout.detile(std::hint::black_box(&from), i as u32, 0, r, (l.width * e) as usize, 0).unwrap();
                }
            });
            eprintln!("{w}x{w}, {e} bytes a block, {} KiB: scratch copy {copy:.0} us, to Apple's {to:.0} us, detile to rows {detile:.0} us", layout.size >> 10);
        }
    }
}
