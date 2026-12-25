//! mac: `WINMAC_RAY_TILE_SORT` in the recorder (`crate::ray_tiles`): before
//! the first of the title's programs that light the classes of tiles, the
//! pass that sorts their lists; for it and those right after it, a root
//! table whose list is the sorted one.

use super::{Recording, Root};
use crate::metal::ray_tiles::Held;
use crate::pipeline::metal::MetalPipeline;
use crate::ray_tiles as tiles;
use tiles::Ask;
use winmac_shader::emit::root::{ParamKind, Visibility};
use winmac_shader::native::{ResourceType, RootType};

/// The passes a segment records. Their buffers are given back when the
/// segment is dropped, after the GPU has run it.
#[derive(Default)]
pub(super) struct Passes {
    held: Vec<Held>,
    /// The last one's lists (the heap twin's address first), whether programs get them, the block with the
    /// table's copy, and the stream's end after the last program that did.
    last: Option<((usize, tiles::Place), bool, u32, usize)>,
}

impl Recording {
    /// The indirect dispatch about to be recorded, of pipeline `p` with one
    /// record at `records`: if it lights a class of tiles, their lists are
    /// sorted unless they are already, and its table in `arguments` becomes
    /// the copy that names them. Whether [`Recording::ray_tiles_lit`] has to
    /// follow the dispatch.
    pub(super) fn sort_ray_tiles(
        &mut self,
        p: &MetalPipeline,
        records: u64,
        single: bool,
        arguments: &mut [u8],
    ) -> bool {
        let Some(least) = tiles::least() else {
            return false;
        };
        let Some((shader, visibility)) = p.stages.first() else {
            return false;
        };
        let Some(class) = tiles::class(&shader.hash) else {
            return false;
        };
        let left = |why| tiles::left_alone(&shader.hash, why);
        let Some(translated) = shader.translated() else {
            return false;
        };
        if p.threads != tiles::GROUP || !single {
            return left("the program is not dispatched a tile a group");
        }
        let used = translated
            .used
            .iter()
            .filter(|u| u.root == RootType::Table && u.kind != ResourceType::Sampler);
        let used: Vec<(u8, u32, bool)> = used
            .map(|u| (u.slot, u.table_offset_dwords, u.kind == ResourceType::Srv))
            .collect();
        if let Err(why) = tiles::reads_as_expected(class, &used) {
            return left(why);
        }
        let (Some(&Root::Table(globals)), Some(&Root::Table(table))) =
            (self.roots[1].first(), self.roots[1].get(1))
        else {
            return left("the root tables are not set");
        };
        let Some((start, end, 32, twin)) = self.heap_spans[0] else {
            return left("no view heap is bound");
        };
        let at = match tiles::place(class, records, globals, table, (start, end), twin.count()) {
            Ok(at) => at,
            Err(why) => return left(why),
        };
        let lists = (std::ptr::from_ref(twin) as usize, at);
        let sorted = match self.current.ray_tiles.last {
            Some((last, show, block, mark))
                if last == lists && self.current.stream.only_barriers_since(mark) =>
            {
                Some((show, block))
            }
            _ => None,
        };
        let (show, block) = match sorted {
            Some(s) => s,
            None => {
                let Ask::Sort { show, check } = tiles::ask() else {
                    return false;
                };
                let Some((bytes, format)) = list_view(table + u64::from(tiles::LIST_DWORD) * 4)
                else {
                    return left("the list is not a buffer of 32-bit words");
                };
                let Some(tables) = twin.tables() else {
                    return left("the view heap has no tables");
                };
                let len = tiles::RECORD * tiles::CLASSES as u64;
                let Some(place) = self
                    .translate_cached(at.counts, len)
                    .filter(|p| p.left as u64 >= len)
                else {
                    return left("the counts are not where expected");
                };
                let check = check.then(|| {
                    let table = used.iter().filter(|u| u.0 == 1).map(|u| u.1 / 8);
                    table
                        .filter_map(|i| {
                            twin.peek((at.table + i) as usize)
                                .map(|(entry, stride)| (i, entry, stride))
                        })
                        .collect()
                });
                let list = tiles::LIST_DWORD / 8;
                let (held, plan) = match crate::metal::ray_tiles::hold(
                    twin, at.table, bytes, format, list, least, check,
                ) {
                    Ok(h) => h,
                    Err(why) => return left(why),
                };
                let two = |a: u32, b: u32| u64::from(a) | u64::from(b) << 32;
                let words = [
                    tables[0],
                    tables[1],
                    tables[2],
                    place.gpu,
                    plan.list,
                    plan.report,
                    plan.view,
                    bytes,
                    two(at.table + list, at.grid),
                    two(at.table, plan.block),
                    two(tiles::TABLE, least),
                    two(tiles::GRID_AT, 0),
                ];
                // What wrote the lists comes first.
                self.current.stream.barrier();
                self.current.stream.sort_ray_tiles(&words, (at.counts, len));
                let passes = &mut self.current.ray_tiles;
                passes.held.push(held);
                passes.last = Some((lists, show, plan.block, 0));
                (show, plan.block)
            }
        };
        if show && !name_table(p, visibility, arguments, block) {
            // Every program's arguments are laid out alike, so none gets a list.
            self.current.ray_tiles.last = None;
            return left("the program takes its table another way than expected");
        }
        true
    }

    /// The dispatch [`Recording::sort_ray_tiles`] was asked about is
    /// recorded, with all that follows it.
    pub(super) fn ray_tiles_lit(&mut self) {
        let mark = self.current.stream.mark();
        let passes = &mut self.current.ray_tiles;
        if let (Some(last), Some(held)) = (&mut passes.last, passes.held.last_mut()) {
            last.3 = mark;
            held.programs += 1;
        }
    }
}

/// The bytes and the Metal format of the buffer view at `handle`, if it is a
/// typed one of 32-bit words.
fn list_view(handle: u64) -> Option<(u64, u64)> {
    use crate::descriptor::View;
    let view = crate::descriptor::view(handle)?;
    let format = match &*view {
        View::Shader(_, Some(desc)) => desc[0],
        View::Placed(false, _, desc) => desc[0],
        _ => return None,
    };
    let format = crate::resource::pc_format(format);
    let (_, bytes) = crate::descriptor::host::buffer_range(&view)?;
    (matches!(format, 41..=43) && bytes % 4 == 0 && (4..=tiles::MOST).contains(&bytes))
        .then(|| (bytes, crate::metal::format::pixel(format)))
}

/// Puts the table at descriptor `block` in place of root table 1 in a compute
/// program's argument bytes. False, and nothing written, if it is not there
/// as one offset.
fn name_table(
    p: &MetalPipeline,
    visibility: &Visibility,
    arguments: &mut [u8],
    block: u32,
) -> bool {
    let Some((shader, _)) = p.stages.first() else {
        return false;
    };
    let Some(translated) = shader.translated() else {
        return false;
    };
    let Some((index, _)) = p.layout.stages.first().and_then(|b| b.user_data) else {
        return false;
    };
    let seen = |v: Visibility| v == *visibility || v == Visibility::All;
    let params = p
        .layout
        .root
        .params
        .iter()
        .enumerate()
        .filter(|(_, param)| seen(param.visibility))
        .map(|(i, param)| {
            let constants = match param.kind {
                ParamKind::Constants { dwords } => Some(dwords),
                _ => None,
            };
            (i as u32, constants)
        });
    let Some(base) = tiles::argument_at(params, index) else {
        return false;
    };
    let mut words = translated
        .host
        .user_data
        .iter()
        .filter(|u| u.slot == 1 && u.root == RootType::Table);
    let (Some(word), None) = (words.next(), words.next()) else {
        return false;
    };
    let at = base + word.index as usize * 4;
    let Some(bytes) = arguments.get_mut(at..at + 4) else {
        return false;
    };
    if word.dword != 0 {
        return false;
    }
    bytes.copy_from_slice(&(block * 32).to_le_bytes());
    true
}
