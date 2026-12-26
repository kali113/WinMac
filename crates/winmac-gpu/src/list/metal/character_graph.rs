//! `WINMAC_CHARACTER_GRAPH`: what goes into the title's list
//! (`crate::metal::character_graph` calls these, `crate::character_graph` says why).

use std::sync::Arc;

use super::{Recording, with};
use crate::character_graph::{Job, Outcome, Range};
use crate::metal::character_graph::{Bound, Check, MARK, MARK_BYTES, Prepared, State, TableCopy};
use crate::metal::memory::Place;
use crate::object::This;

/// # Safety
/// `list` is null or a live command list object.
pub(crate) unsafe fn takes(list: This) -> bool {
    // SAFETY: the caller's promise.
    crate::metal::on() && !list.is_null() && unsafe { crate::list::is_direct_metal(list) }
}

/// A job and its title memory: the weights, what it reads and what it writes.
pub(crate) struct Work {
    bound: Arc<Bound>,
    ranges: [Range; 3],
}

impl Work {
    pub(crate) fn new((State(bound), job): &(State, Job)) -> Result<Self, Outcome> {
        Ok(Self { bound: bound.clone(), ranges: bound.cut(job)? })
    }
}

fn place(r: &mut Recording, range: Range) -> Option<Place> {
    r.translate_cached(range.address, range.bytes).filter(|place| place.left as u64 >= range.bytes)
}

/// Whether the GPU has all the memory the jobs name.
pub(crate) fn mapped(list: This, jobs: &[Work]) -> bool {
    let mut all = false;
    with(list, |r| all = jobs.iter().flat_map(|work| work.ranges).all(|range| place(r, range).is_some()));
    all
}

/// Both tables into `copy`'s memory, then the mark behind them.
pub(crate) fn copy_tables(list: This, copy: TableCopy, from: [(u64, u64); 2]) -> bool {
    let mut done = false;
    with(list, |r| {
        let places = from.map(|(address, bytes)| place(r, Range { address, bytes }));
        let [Some(table), Some(weights)] = places else { return };
        r.end_pass();
        let s = &mut r.current.stream;
        s.barrier();
        let mut to = 0;
        for (place, (address, bytes)) in [table, weights].into_iter().zip(from) {
            s.copy((place.handle, place.offset), (copy.memory.handle(), to), bytes);
            s.fix_place(0, 1, address, bytes);
            to += bytes;
        }
        s.barrier();
        s.fill(copy.memory.handle(), to, MARK_BYTES as u64, MARK);
        s.barrier();
        r.current.character_graph.copies.push(copy);
        done = true;
    });
    done
}

/// The jobs' operands, `results` in place of the title's outputs if there are any, and which of them are title addresses.
fn operands(r: &mut Recording, p: &Prepared, results: Option<&[u64]>) -> Option<(Vec<u64>, Vec<(usize, Range)>)> {
    let (mut words, mut titles) = (Vec::with_capacity(p.jobs.len() * 6), Vec::new());
    for (at, Work { bound, ranges: [weights, input, output] }) in p.jobs.iter().enumerate() {
        let mut title = |r: &mut Recording, word: usize, range: Range| {
            titles.push((at * 6 + word, range));
            place(r, range).map(|place| place.gpu)
        };
        let result = match results {
            Some(ours) => ours[at],
            None => title(r, 4, *output)?,
        };
        words.extend([
            bound.plan.gpu,
            title(r, 1, *weights)?,
            title(r, 2, *input)?,
            p.trunk.gpu(at),
            result,
            u64::from(bound.outputs),
        ]);
    }
    Some((words, titles))
}

fn keep(r: &mut Recording, p: Prepared) {
    let kept = &mut r.current.character_graph;
    kept.trunks.push(p.trunk);
    kept.models.extend(p.jobs.into_iter().map(|work| work.bound));
}

/// Our two programs for every job, after what the list has and before what follows.
pub(crate) fn record(list: This, p: Prepared) -> bool {
    let mut done = false;
    with(list, |r| {
        let Some((words, titles)) = operands(r, &p, None) else { return };
        r.end_pass();
        let s = &mut r.current.stream;
        s.barrier();
        s.character_graph(&words, &titles);
        s.barrier();
        keep(r, p);
        done = true;
    });
    done
}

/// The same into the checks' memory, and a copy of what the title's own steps wrote beside it.
pub(crate) fn record_check(list: This, p: Prepared, checks: Vec<Check>) -> bool {
    let mut done = false;
    with(list, |r| {
        let ours: Vec<u64> = checks.iter().map(|check| check.memory.gpu).collect();
        let Some((words, titles)) = operands(r, &p, Some(&ours)) else { return };
        let outputs: Option<Vec<_>> =
            p.jobs.iter().map(|work| place(r, work.ranges[2]).map(|place| (place, work.ranges[2]))).collect();
        let Some(outputs) = outputs else { return };
        r.end_pass();
        let s = &mut r.current.stream;
        s.barrier();
        for (check, (place, range)) in checks.iter().zip(outputs) {
            s.copy((place.handle, place.offset), (check.memory.handle(), check.bytes as u64), range.bytes);
            s.fix_place(0, 1, range.address, range.bytes);
        }
        s.barrier();
        s.character_graph(&words, &titles);
        s.barrier();
        for check in &checks {
            s.fill(check.memory.handle(), check.bytes as u64 * 2, MARK_BYTES as u64, MARK);
        }
        s.barrier();
        keep(r, p);
        r.current.character_graph.checks.extend(checks);
        done = true;
    });
    done
}

#[cfg(test)]
mod tests;
