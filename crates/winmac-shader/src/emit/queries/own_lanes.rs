//! What each lane of a ray query reads for itself (`Options::ray_own_lanes`,
//! `WINMAC_RAY_OWN_LANES=1`; mac). Adapted from earlier GPL-3.0-or-later
//! projects (see NOTICE).
//!
//! The title's walk of two node tests keeps its whole wave in one instance
//! and in the title's own structure. A ray query does neither: its lanes have
//! candidates and hits of different instances, and no console structure is in
//! memory. Three reads of such a program still counted on the walk:
//!
//! - A candidate's code reads what it needs of the instance (its texture, its
//!   UV transform) once for the wave, from the first lane. A leaf or a fence
//!   was tested against another object's texture ([`candidates`]).
//! - A load of a hit's field behind a write of the lanes that missed was not
//!   taken for the query's field, and read memory at an address made of the
//!   query's number ([`Query::behind`]).
//! - The structure's root pointer, where each lane loads it, was read from
//!   the title's memory; a root not above 0 skips the walk ([`roots`]).

use std::collections::{BTreeSet, HashMap};

use crate::RootType;
use crate::gfx10::{Fields, Operand};
use crate::ir::sites::Query;
use crate::ir::{Inst, Program, Reg, Value};
use crate::native::RootParam;
use crate::resource::Resources;

/// Makes the first-lane reads and descriptor loads of the candidates' code
/// each lane's own (`Candidates::own`), as a waterfall loop's accesses are.
pub(super) fn candidates(p: &Program, queries: &[Query], res: &mut Resources) {
    let own: BTreeSet<usize> =
        queries.iter().filter_map(|q| q.candidates.as_ref()).flat_map(|c| c.own.iter().copied()).collect();
    for (b, block) in p.blocks.iter().enumerate() {
        for (i, inst) in block.insts.iter().enumerate() {
            if !own.contains(&inst.machine.offset) {
                continue;
            }
            if inst.name() == "v_readfirstlane_b32" {
                res.waterfall.reads.extend(inst.writes.iter().map(|w| w.1));
            } else if res.scalar.iter().any(|(site, a)| *site == (b, i) && a.dynamic.is_some())
                && !res.waterfall.loads.contains(&(b, i))
            {
                res.waterfall.loads.push((b, i));
            }
        }
    }
}

/// Names the loads behind a write of other lanes the query's fields.
pub(super) fn fields(queries: &mut [Query]) {
    for query in queries {
        query.fields.append(&mut query.behind);
        if let Some(c) = &mut query.candidates {
            c.fields.append(&mut c.behind);
        }
    }
}

/// The loads by each lane of a traced structure's root pointer, by code
/// offset: the dword at 48 of its header, as the walks by 64-bit node
/// addresses load it (`Query::root` is the scalar load of the others).
/// `views` are the traced views: a table's root parameter slot and the dword
/// in it where the view stands.
pub(super) fn roots(p: &Program, layout: &[RootParam], res: &Resources, views: &[(u8, u32)]) -> Vec<usize> {
    // The first dwords of the views, as the program has them.
    let mut bases: BTreeSet<Value> = BTreeSet::new();
    for &((b, i), a) in &res.scalar {
        let Some(rp) = layout.get(a.param).filter(|rp| rp.root == RootType::Table && a.dynamic.is_none()) else {
            continue;
        };
        for view in views.iter().filter(|v| v.0 == rp.slot && v.1 >= a.offset / 4) {
            if let Some(w) = p.blocks[b].insts[i].writes.get((view.1 - a.offset / 4) as usize) {
                bases.insert(w.1);
            }
        }
    }
    let insts = || p.blocks.iter().flat_map(|b| &b.insts);
    let made: HashMap<Value, &Inst> = insts().flat_map(|i| i.writes.iter().map(move |w| (w.1, i))).collect();
    // The scalar that instruction `name` makes `x` of, with the constant
    // beside it.
    let step = |x: Value, name: &str, constant: Option<Operand>| {
        let inst = made.get(&x).filter(|i| i.name() == name)?;
        let src = match &inst.fields {
            Fields::Valu(v) => &v.src[..],
            Fields::Sop { src, .. } => &src[..],
            _ => return None,
        };
        if constant.is_some_and(|c| !src.contains(&c)) {
            return None;
        }
        src.iter().find_map(|o| match *o {
            Operand::Scalar { code, .. } => inst.read(Reg::S(code)),
            _ => None,
        })
    };
    let base = |inst: &Inst| {
        let Fields::Flat { addr: Some(Operand::Vector { reg, .. }), offset: 0, .. } = inst.fields else {
            return None;
        };
        let at_48 = step(inst.read(Reg::V(reg))?, "v_mov_b32", None)?;
        let header = step(at_48, "s_or_b32", Some(Operand::Const(128 + 48)))?;
        step(header, "s_and_b32", Some(Operand::Literal(!0xFF)))
    };
    insts()
        .filter(|i| i.name() == "global_load_dword" && base(i).is_some_and(|v| bases.contains(&v)))
        .map(|i| i.machine.offset)
        .collect()
}
