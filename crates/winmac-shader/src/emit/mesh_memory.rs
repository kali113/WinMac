//! The console's mesh programs as compute work, for Apple GPUs without mesh hardware (families 7 and 8, M1 and M2). Mac.
//!
//! Metal runs a mesh program on those GPUs too, behind a stage of its own that it puts into the pass. The alternative
//! is in two programs:
//!
//! * the mesh program itself, translated with [`Options::mesh_memory`](super::Options::mesh_memory): a compute program
//!   with the same groups, which writes what the mesh program would hand the rasterizer to two buffers
//!   (`bitcode::mesh_memory`), and
//! * [`mesh_memory_vs`]: a vertex program that reads one vertex of those back and has the mesh program's outputs, so
//!   that the pixel program stays as it is.
//!
//! A draw of `groups` is then a dispatch of as many before the pass, bound to `u`[`MESH_VERTICES`] and
//! `u`[`MESH_INDICES`] in [`MEMORY_SPACE`], and in the pass an indexed triangle list of [`MeshMemory::indices`] 32-bit
//! indices from the second, with the first at `t`[`MESH_VERTICES`]. Triangles keep the order the groups have in the
//! dispatch. [`MeshMemory`] has the sizes.
//!
//! No draw goes this way yet: only the translation is here, with the tests of it, and a test that measures both ways
//! on a Metal device (winmac-gpu, `meshes_draw_the_same_from_memory`).

use super::container::SigElement;
use super::shader::{MESH_VERTICES, Shader};
use super::bitcode::{Attr, Bin, Cast, Term};
use crate::ShaderError;
use crate::dxbc::{Container, FourCC, u32_at};

/// The record of a mesh program's groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeshMemory {
    /// The bytes of a vertex.
    pub vertex_bytes: u32,
    /// The vertices, and the primitives, a group has room for: one a lane.
    pub slots: u32,
}

impl MeshMemory {
    /// The record of `mesh`, a translated mesh program's container; `None` where it has none.
    pub fn of(mesh: &[u8]) -> Option<MeshMemory> {
        let (outputs, threads) = outputs(mesh).ok()?;
        Some(MeshMemory { vertex_bytes: places(&outputs).1, slots: threads })
    }

    /// The bytes the vertices, and the indices, of `groups` take.
    pub fn bytes(&self, groups: u32) -> [u64; 2] {
        let slots = u64::from(groups) * u64::from(self.slots);
        [slots * u64::from(self.vertex_bytes), slots * 12]
    }

    /// The indices drawn for `groups`.
    pub fn indices(&self, groups: u32) -> u64 {
        u64::from(groups) * u64::from(self.slots) * 3
    }
}

/// Where each element (by its number in `outputs`) starts in a vertex's record, and the record's bytes. By register,
/// so that the program and its container, which order them differently, agree.
pub(super) fn places(outputs: &[SigElement]) -> (Vec<(usize, u32)>, u32) {
    let mut order: Vec<usize> = (0..outputs.len()).filter(|&i| outputs[i].row.is_some()).collect();
    order.sort_by_key(|&i| (outputs[i].row, outputs[i].col));
    let mut at = 0;
    let places = order.into_iter().map(|i| {
        let start = at;
        at += 4 * u32::from(outputs[i].cols);
        (i, start)
    });
    (places.collect(), at)
}

/// The vertex outputs of mesh program `mesh` and its lanes.
fn outputs(mesh: &[u8]) -> Result<(Vec<SigElement>, u32), ShaderError> {
    let c = Container::parse(mesh)?;
    let psv = c.part(FourCC::PSV0).ok_or(ShaderError::Malformed("no PSV0 part"))?.data;
    // The runtime info follows its size: the program's kind at byte 24, its group's lanes at 36.
    let kind = psv.get(4 + 24).copied();
    if kind != Some(13) || u32_at(psv, 0)? < 48 {
        return Err(ShaderError::Malformed("no mesh program"));
    }
    let lanes = u32_at(psv, 4 + 36)? * u32_at(psv, 4 + 40)? * u32_at(psv, 4 + 44)?;
    if let Some(part) = c.part(FourCC::PSG1)
        && !super::signature(part.data)?.is_empty()
    {
        return Err(ShaderError::Unsupported { offset: 0, what: "a mesh program whose primitives have values of their own" });
    }
    let part = c.part(FourCC::OSG1).ok_or(ShaderError::Malformed("a mesh program without outputs"))?;
    let mut outputs = super::signature(part.data)?;
    outputs.retain(|e| e.row.is_some());
    Ok((outputs, lanes))
}

/// The vertex program that reads the vertices of mesh program `mesh` (its container, as translated without
/// [`Options::mesh_memory`](super::Options::mesh_memory)) from memory.
pub fn mesh_memory_vs(mesh: &[u8]) -> Result<Vec<u8>, ShaderError> {
    Ok(reader(outputs(mesh)?.0).finish())
}

/// [`mesh_memory_vs`] for `outputs`, not yet written.
pub(super) fn reader(mut outputs: Vec<SigElement>) -> Shader {
    let (places, bytes) = places(&outputs);
    for e in &mut outputs {
        e.usage = (1 << e.cols) - 1;
    }
    let mut s = Shader::new(false);
    s.inputs = vec![SigElement {
        name: "SV_VertexID".into(),
        index: 0,
        kind: 1,
        comp: 5,
        interp: 0,
        row: Some(0),
        col: 0,
        cols: 1,
        usage: 1,
        half: false,
    }];
    let b = s.entry;
    let (i32t, f32t, void) = (s.t.i32, s.t.f32, s.t.void);
    let none = s.m.undef(i32t);
    let memory = s.mesh_memory_handle(MESH_VERTICES, false);
    let args = [s.m.i32(0), s.m.i32(0), s.m.i8(0), none];
    let vertex = s.op(b, "loadInput.i32", Attr::ReadNone, i32t, 4, &args);
    let stride = s.m.i32(bytes);
    let vertex = s.m.bin(b, Bin::Mul, vertex, stride);
    // Every read first, then the outputs.
    let mut values = Vec::new();
    for (id, start) in places {
        let cols = outputs[id].cols;
        let start = s.m.i32(start);
        let at = s.m.bin(b, Bin::Add, vertex, start);
        let args = [memory, at, none, s.m.i8((1 << cols) - 1), s.m.i32(4)];
        let ret = s.t.res_ret_i32;
        let words = s.op(b, "rawBufferLoad.i32", Attr::ReadOnly, ret, 139, &args);
        for col in 0..cols {
            let mut v = s.m.extract(b, words, col.into());
            let float = outputs[id].comp == 9;
            if float {
                v = s.m.cast(b, Cast::Bitcast, v, f32t);
            }
            values.push((id, col, float, v));
        }
    }
    values.sort_by_key(|&(id, col, ..)| (id, col));
    for (id, col, float, v) in values {
        let args = [s.m.i32(id as u32), s.m.i32(0), s.m.i8(col), v];
        s.op(b, if float { "storeOutput.f32" } else { "storeOutput.i32" }, Attr::NoUnwind, void, 5, &args);
    }
    s.m.terminate(b, Term::Ret);
    s.outputs = outputs;
    s
}
