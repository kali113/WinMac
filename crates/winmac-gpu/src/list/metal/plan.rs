//! mac: what binding one stage of a pipeline takes, worked out once ([`StagePlan`]): where each of its root arguments
//! comes from (a root constant, a root view, a table of ours, a replacement's own view) and which slots of the title's
//! tables it reads. All of that follows from the pipeline's layout and the program, which never change; a draw only has
//! to fetch the values ([`super::Recording::arguments_into`]).

use std::sync::atomic::{AtomicU32, Ordering};

use winmac_shader::emit::UserData;
use winmac_shader::emit::root::{ParamKind, Visibility};
use winmac_shader::native::RootType;

use crate::pipeline::metal::MetalPipeline;
use crate::shader_replace::{Positions, SLOT_RTAS, SLOT_SHIFTS, SLOT_TABLES};

/// Where a root parameter's address comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Address {
    /// The root view the title set at this parameter of its own, as this kind.
    View { slot: u8, kind: ParamKind },
    /// The view heap's view-stride table (root SRV `t255`).
    Strides,
    /// A replacement's table lists and shifts (root SRVs `t252` and `t253`, `crate::shader_replace`): the fixed
    /// buffers, dword i holding i, and zeros.
    Lists,
    Shifts,
    /// A replacement's structure `k` (root SRVs `t248` to `t251`), whose title view stands at a root parameter's table
    /// and dword: the header of the Metal top level built at the address that view names (`crate::metal::rt::traced`),
    /// or (`array`: root UAVs `u248` to `u251`) that top level's instance array.
    Structure { k: u8, slot: u8, dword: u32, array: bool },
    /// A replacement's positions' pool (`u254`) and ray counters (`u252`).
    Pool,
    Counts,
    /// Title memory's page table, the bitmap of written pages, the view addresses, and the view marks' pair
    /// (`crate::metal::pages`).
    PageTable,
    Bitmap,
    ViewAddresses,
    Marks,
    ViewWrites,
    /// Nothing of ours or the title's.
    Nothing,
}

/// One of the user data's dwords, or a run of root constants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum User {
    /// `count` dwords from `dword` on of the constants at the title's parameter `slot`, for dwords `index` on.
    Constants { slot: u8, dword: u32, index: u32, count: u32 },
    /// Any other.
    Entry(UserData),
}

/// A root parameter the stage sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Step {
    /// `dwords` root constants: the user data (`user`), else zeros.
    Constants { dwords: u32, user: Box<[User]> },
    Address(Address),
}

pub(crate) struct StagePlan {
    pub(super) steps: Box<[Step]>,
    /// The bytes of its arguments at most, padding included.
    pub(super) room: usize,
    /// Whether the address of its static samplers' table follows them.
    pub(super) samplers: bool,
    /// The slots it reads of the title's tables: the table's root parameter and the slot's byte offset in it, each once,
    /// in the program's order.
    pub(super) tables: Box<[(u8, u64)]>,
    /// `WINMAC_METAL_RT=only`: it walks the console's structures with no replacement taken: its dispatches are dropped.
    pub(super) walks: bool,
    /// A replaced program (`WINMAC_SHADER_REPLACE`) whose binds are counted for the log.
    replaced: bool,
    binds: AtomicU32,
}

impl StagePlan {
    /// The plan of stage `stage` of `p`; `None` where its program has no translation.
    pub(super) fn new(p: &MetalPipeline, stage: usize) -> Option<Self> {
        let (shader, visibility) = &p.stages[stage];
        let translated = shader.translated()?;
        let host = &translated.host;
        let binding = &p.layout.stages[stage];
        let seen = |v: Visibility| v == *visibility || v == Visibility::All;
        let mut steps = Vec::new();
        let mut room = 8;
        for (index, param) in p.layout.root.params.iter().enumerate() {
            // Each stage's container carries `layout.root.for_stage(*visibility)`, so its top-level argument buffer
            // holds only parameters visible to this stage (or all stages), in order from offset 0.
            if !seen(param.visibility) {
                continue;
            }
            let index = index as u32;
            if let ParamKind::Constants { dwords } = param.kind {
                let user = if binding.user_data.is_some_and(|(at, _)| at == index) { user_data(&host.user_data, dwords) } else { Box::default() };
                steps.push(Step::Constants { dwords, user });
                room += dwords as usize * 4;
                continue;
            }
            room += 16;
            let views = binding.root_cbvs.iter().chain(&binding.root_srvs).chain(&binding.root_uavs);
            let title_slot = views.clone().find(|(_, at)| *at == index).map(|(slot, _)| *slot);
            steps.push(Step::Address(match (title_slot, param.kind) {
                (Some(winmac_shader::emit::VIEW_STRIDES), ParamKind::Srv) => Address::Strides,
                (Some(SLOT_TABLES), ParamKind::Srv) => Address::Lists,
                (Some(SLOT_SHIFTS), ParamKind::Srv) => Address::Shifts,
                (Some(s), ParamKind::Srv) => match crate::shader_replace::structure_view(host, s) {
                    Some((slot, dword)) => Address::Structure { k: s - SLOT_RTAS, slot, dword, array: false },
                    None => Address::View { slot: s, kind: param.kind },
                },
                (Some(s), ParamKind::Uav) => match crate::shader_replace::positions_view(host, s) {
                    Some(Positions::Instances(slot, dword)) => Address::Structure { k: s - SLOT_RTAS, slot, dword, array: true },
                    Some(Positions::Pool) => Address::Pool,
                    Some(Positions::Counts) => Address::Counts,
                    None => Address::View { slot: s, kind: param.kind },
                },
                (Some(s), kind) => Address::View { slot: s, kind },
                (None, _) if binding.memory == Some(index) => Address::PageTable,
                (None, _) if binding.memory_dirty == Some(index) => Address::Bitmap,
                (None, _) if binding.view_addresses == Some(index) => Address::ViewAddresses,
                (None, _) if p.layout.marks.is_some_and(|(marks, _)| marks == index) => Address::Marks,
                (None, _) if p.layout.marks.is_some_and(|(_, writes)| writes == index) => Address::ViewWrites,
                (None, _) => Address::Nothing,
            }));
        }
        let mut tables: Vec<(u8, u64)> = Vec::new();
        for u in translated.used.iter().filter(|u| u.root == RootType::Table) {
            let slot = (u.slot, u64::from(u.table_offset_dwords) * 4);
            if !tables.contains(&slot) {
                tables.push(slot);
            }
        }
        Some(Self {
            steps: steps.into(),
            room,
            samplers: p.layout.root.samplers.iter().any(|s| seen(s.visibility)),
            tables: tables.into(),
            walks: super::drop_unreplaced_walk(
                p.compute,
                crate::mac_switches::metal_rt_only(),
                super::walks_cached(&shader.hash),
                host.root_srvs.iter().any(|s| crate::shader_replace::structure_view(host, *s).is_some()),
                p.heap_ray_queries,
            ),
            replaced: host.root_srvs.contains(&SLOT_TABLES),
            binds: AtomicU32::new(0),
        })
    }

    /// Whether this bind of a replaced program is one of its first 64, which `crate::shader_replace::logs_views` counts
    /// (those of a program in several pipelines together) to log the views its tables hold at the 64th.
    pub(super) fn counts_bind(&self) -> bool {
        self.replaced && self.binds.load(Ordering::Relaxed) < 64 && self.binds.fetch_add(1, Ordering::Relaxed) < 64
    }
}

/// The user data `list` fills `dwords` root constants with: constants that follow each other as one run.
fn user_data(list: &[UserData], dwords: u32) -> Box<[User]> {
    let mut out: Vec<User> = Vec::new();
    for &u in list {
        if u.root != RootType::Constants {
            out.push(User::Entry(u));
            continue;
        }
        if u.index >= dwords {
            continue;
        }
        if let Some(User::Constants { slot, dword, index, count }) = out.last_mut()
            && *slot == u.slot
            && *dword + *count == u.dword
            && *index + *count == u.index
        {
            *count += 1;
            continue;
        }
        out.push(User::Constants { slot: u.slot, dword: u.dword, index: u.index, count: 1 });
    }
    out.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_that_follow_each_other_are_one_run() {
        let c = |index, slot, dword| UserData { index, slot, root: RootType::Constants, dword };
        let table = UserData { index: 7, slot: 3, root: RootType::Table, dword: 0 };
        let list = [
            c(0, 2, 4),
            c(1, 2, 5),
            c(2, 2, 6),
            // Another parameter, a gap in the constants, a gap in the dwords.
            c(3, 1, 7),
            c(4, 1, 9),
            c(6, 1, 10),
            table,
            c(8, 1, 11),
            // Past the constants there are: nothing takes it.
            c(16, 1, 12),
        ];
        let run = |slot, dword, index, count| User::Constants { slot, dword, index, count };
        assert_eq!(
            user_data(&list, 16)[..],
            [run(2, 4, 0, 3), run(1, 7, 3, 1), run(1, 9, 4, 1), run(1, 10, 6, 1), User::Entry(table), run(1, 11, 8, 1)]
        );
    }
}
