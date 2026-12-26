//! Mac (`emit::Options::mesh_memory`): a mesh program that writes its vertices and primitives to memory, so that it can
//! run as a compute program before the pass that draws them (`emit::mesh_memory`).
//!
//! Lane `n` of a translated mesh program's group writes vertex `n` and primitive `n` and nothing else of the mesh
//! (`emit::lower::mesh`), so a group's record has a slot of each for every lane, and no lane needs to know of another.
//! Each output call becomes a store at the lane's own slot. A primitive is three indices of vertices of the whole
//! draw; one the program culls is three times the group's first vertex, which has no area, as in the mesh program.

use std::collections::HashMap;

use super::{Attr, Bin, Cast, Module, Op, Ty, V, pred};

/// Where a group's lanes write.
pub(crate) struct Slots {
    /// The raw buffers of vertices and of indices.
    pub vertices: V,
    pub indices: V,
    /// The group's number.
    pub group: V,
    /// The slots a group has of each, one a lane, and how many of the primitives' may be drawn.
    pub each: u32,
    pub primitives: u32,
    /// The bytes of a vertex and where each output element starts in it, by its number.
    pub vertex_bytes: u32,
    pub elements: HashMap<i64, u32>,
}

/// An output call of a mesh program.
enum Output {
    Counts,
    /// The lane and the three vertices.
    Primitive(V, [V; 3]),
    /// The lane, the element, its column and the value.
    Vertex(V, i64, i64, V),
}

impl Module {
    /// What output call `i` is; `None`: it is none; an error: one that has no place in a record.
    fn output_call(&self, i: u32, slots: &HashMap<i64, u32>) -> Result<Option<Output>, &'static str> {
        let Op::Call(f, args) = &self.insts[i as usize].op else { return Ok(None) };
        let Some(name) = self.funcs[*f as usize].name.strip_prefix("dx.op.") else { return Ok(None) };
        let lane = |v: V| match v {
            V::Inst(i) if matches!(&self.insts[i as usize].op, Op::Call(f, _)
                if self.funcs[*f as usize].name == "dx.op.flattenedThreadIdInGroup.i32") => Ok(v),
            _ => Err("a lane writes a vertex or primitive that is not its own"),
        };
        match name {
            "setMeshOutputCounts" => Ok(Some(Output::Counts)),
            "emitIndices" => Ok(Some(Output::Primitive(lane(args[1])?, [args[2], args[3], args[4]]))),
            "storeVertexOutput.f32" | "storeVertexOutput.i32" => {
                let (Some(id), Some(0), Some(col)) = (self.int_value(args[1]), self.int_value(args[2]), self.int_value(args[3])) else {
                    return Err("it chooses which output to write");
                };
                if !slots.contains_key(&id) {
                    return Err("it writes an output without a row");
                }
                Ok(Some(Output::Vertex(lane(args[5])?, id, col, args[4])))
            }
            _ if name.starts_with("storePrimitiveOutput.") => Err("its primitives have values of their own"),
            _ if name.starts_with("storeVertexOutput.") => Err("it writes an output of another type"),
            _ => Ok(None),
        }
    }

    /// Whether the change of the module notes can be made to a program whose outputs are `elements`; why not elsewhere.
    pub(crate) fn writes_own_slots(&self, elements: &HashMap<i64, u32>) -> Result<(), &'static str> {
        let reached = self.reached();
        let mut primitives = 0;
        for b in (0..self.blocks.len()).filter(|&b| reached[b]) {
            for &i in &self.blocks[b].body {
                if let Some(Output::Primitive(..)) = self.output_call(i, elements)? {
                    primitives += 1;
                }
            }
        }
        if primitives == 0 { Err("it writes no primitive") } else { Ok(()) }
    }

    /// Makes the change of the module notes to a program for which [`Module::writes_own_slots`] holds.
    pub(crate) fn mesh_to_memory(&mut self, slots: &Slots) {
        let reached = self.reached();
        let output = |m: &Self, i: u32| m.output_call(i, &slots.elements).ok().flatten();
        for b in (0..self.blocks.len()).filter(|&b| reached[b]) {
            let body = std::mem::take(&mut self.blocks[b].body);
            let mut at = 0;
            while at < body.len() {
                let i = body[at];
                at += 1;
                match output(self, i) {
                    None => self.blocks[b].body.push(i),
                    Some(Output::Counts) => {}
                    Some(Output::Primitive(lane, vertices)) => self.store_primitive(b, slots, lane, vertices),
                    Some(Output::Vertex(lane, id, first, value)) => {
                        // An element's columns side by side are one store.
                        let mut values = vec![value];
                        while let Some(&next) = body.get(at)
                            && let Some(Output::Vertex(l, e, col, value)) = output(self, next)
                            && (l, e, col) == (lane, id, first + values.len() as i64)
                        {
                            values.push(value);
                            at += 1;
                        }
                        let slot = self.slot(b, slots, lane);
                        let bytes = self.i32(slots.vertex_bytes);
                        let start = self.i32(slots.elements[&id] + 4 * first as u32);
                        let place = self.bin(b, Bin::Mul, slot, bytes);
                        let place = self.bin(b, Bin::Add, place, start);
                        self.store_words(b, slots.vertices, place, &values);
                    }
                }
            }
        }
    }

    /// Has every lane of the group cull its primitive first: for programs with more lanes than primitives, whose own
    /// beginning leaves the slots past the last primitive as they are. Goes at the end of block `b`.
    pub(crate) fn cull_every_slot(&mut self, b: usize, slots: &Slots) {
        let i32t = self.int(32);
        let lane = self.dx_call(b, "flattenedThreadIdInGroup.i32", Attr::ReadNone, i32t, 96, &[]);
        let zero = self.i32(0);
        self.store_primitive(b, slots, lane, [zero; 3]);
    }

    /// The number of the lane's slot among those of all groups.
    fn slot(&mut self, b: usize, slots: &Slots, lane: V) -> V {
        let each = self.i32(slots.each);
        let first = self.bin(b, Bin::Mul, slots.group, each);
        self.bin(b, Bin::Add, first, lane)
    }

    fn store_primitive(&mut self, b: usize, slots: &Slots, lane: V, vertices: [V; 3]) {
        let (each, zero) = (self.i32(slots.each), self.i32(0));
        let first = self.bin(b, Bin::Mul, slots.group, each);
        // No slot past the mesh's primitives is drawn, and no vertex past the lanes' exists.
        let drawn = (slots.each > slots.primitives).then(|| {
            let n = self.i32(slots.primitives);
            self.cmp(b, pred::IULT, lane, n)
        });
        let indices = vertices.map(|v| {
            if self.int_value(v) == Some(0) {
                return first;
            }
            let exists = self.cmp(b, pred::IULT, v, each);
            let mut v = self.select(b, exists, v, zero);
            if let Some(drawn) = drawn {
                v = self.select(b, drawn, v, zero);
            }
            self.bin(b, Bin::Add, first, v)
        });
        let slot = self.slot(b, slots, lane);
        let bytes = self.i32(12);
        let place = self.bin(b, Bin::Mul, slot, bytes);
        self.store_words(b, slots.indices, place, &indices);
    }

    /// Stores up to four dwords side by side.
    fn store_words(&mut self, b: usize, buffer: V, place: V, values: &[V]) {
        let (i32t, void) = (self.int(32), self.void());
        let none = self.undef(i32t);
        let mut args = vec![buffer, place, none];
        for &v in values {
            let v = if self.type_of(v) == i32t { v } else { self.cast(b, Cast::Bitcast, v, i32t) };
            args.push(v);
        }
        args.resize(3 + 4, none);
        args.push(self.i8((1u8 << values.len()) - 1));
        args.push(self.i32(4));
        self.dx_call(b, "rawBufferStore.i32", Attr::NoUnwind, void, 140, &args);
    }

    fn dx_call(&mut self, b: usize, name: &str, attr: Attr, ret: Ty, opcode: u32, args: &[V]) -> V {
        let mut all = vec![self.i32(opcode)];
        all.extend(args);
        let params = all.iter().map(|&a| self.type_of(a)).collect();
        let ty = self.func_ty(ret, params);
        self.ptr(ty);
        let f = self.function(&format!("dx.op.{name}"), ty, Some(attr), false);
        self.call(b, f, all)
    }

    /// How many instructions block `b` has.
    pub(crate) fn body_len(&self, b: usize) -> usize {
        self.blocks[b].body.len()
    }

    /// Moves the instructions of block `b` from the one at `from` on to its beginning.
    pub(crate) fn move_to_front(&mut self, b: usize, from: usize) {
        let n = self.blocks[b].body.len() - from;
        self.blocks[b].body.rotate_right(n);
    }
}
