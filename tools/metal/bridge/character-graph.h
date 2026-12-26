// WINMAC_CHARACTER_GRAPH (K_CHARACTER_GRAPH): for each main character the title runs a small network every frame, half
// floats in and out, as one tiny dispatch a step: over 130 of them, with a wait after each level. Here the same sums are two
// dispatches. The first, one thread group, keeps everything between the steps in its own memory; the second makes the wide
// outputs. The order of every sum is the title's, and halves round where its own do, so the results are the same.
//
// What to add up is a plan made on the CPU from the title's own steps (crates/winmac-gpu/src/character_graph/plan.rs).
// tools/macos/tests/character-graph.sh runs these kernels. Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
#pragma once
static NSString *const CHARACTER_GRAPH_SOURCE =
    @"#include <metal_stdlib>\n"
    @"using namespace metal;\n"
    @"#pragma METAL fp contract(off)\n"
    @"// Matrix: where a product lies in the weights, its size, by rows or by columns, the cells it reads and writes, the cells\n"
    @"// added to it, and the first output of its level that is its own.\n"
    @"struct Matrix { uint weights, inputs, outputs, by_row, source, target, addend, first; };\n"
    @"// Part: an eighth of the outputs, the sum of two products over halves the first kernel left in `trunk`.\n"
    @"struct Part { uint skip_weights, skip_inputs, skip_source, width, expand_weights, expand_inputs, expand_source, first; };\n"
    @"struct Shape {\n"
    @"    uint passes, levels, outputs, part_width, operations_at, scatter_at; uint2 unused;\n"
    @"    uint4 pass_ranges[16]; uint4 level_ranges[8]; Matrix matrices[40]; Part parts[8];\n"
    @"};\n"
    @"struct Job { constant Shape *shape; device const uchar *weights; device const half *input; device half *trunk; device half *result; ulong outputs; };\n"
    @"constant uint TO_TRUNK = 0x8000, NO_ADDEND = 0xffff;\n"
    @"\n"
    @"static half positive_zero(half v) { return as_type<ushort>(v) == 0x8000 ? half(0) : v; }\n"
    @"static half add(half a, half b) { return a + b; }\n"
    @"// Four products: the first and third rounded once, together with the second and fourth.\n"
    @"static half four(half4 v, half4 m)\n"
    @"{\n"
    @"    const half low = v.y * m.y, high = v.w * m.w;\n"
    @"    return add(fma(v.x, m.x, low), fma(v.z, m.z, high));\n"
    @"}\n"
    @"static half4 by_row(device const half *w, uint inputs, uint output, uint at) { return half4(*(device const packed_half4 *)(w + output * inputs + at)); }\n"
    @"static half4 by_column(device const half *w, uint inputs, uint width, uint output, uint at)\n"
    @"{\n"
    @"    half4 m = half4(0);\n"
    @"    for (uint i = 0; i < 4 && at + i < inputs; ++i) m[i] = w[(at + i) * width + output];\n"
    @"    return m;\n"
    @"}\n"
    @"\n"
    @"// The first kernel: the input step and all products but the last, one group a character.\n"
    @"static half cell(threadgroup const ushort *cells, uint at) { return as_type<half>(cells[at]); }\n"
    @"static half product(constant Matrix &m, device const uchar *weights, threadgroup const ushort *cells, uint output, uint q)\n"
    @"{\n"
    @"    const uint at = q * 4;\n"
    @"    if (at >= m.inputs) return half(0);\n"
    @"    half4 v = half4(0);\n"
    @"    for (uint i = 0; i < 4 && at + i < m.inputs; ++i) v[i] = cell(cells, m.source + at + i);\n"
    @"    device const half *w = (device const half *)(weights + m.weights);\n"
    @"    return four(v, m.by_row != 0 ? by_row(w, m.inputs, output, at) : by_column(w, m.inputs, m.outputs, output, at));\n"
    @"}\n"
    @"// Eight values, added in pairs.\n"
    @"struct Carry { half one, two, four, all; };\n"
    @"static void carry(thread Carry &held, uint at, half value)\n"
    @"{\n"
    @"    if ((at & 1) == 0) { held.one = value; return; }\n"
    @"    value = add(held.one, value);\n"
    @"    if ((at & 2) == 0) { held.two = value; return; }\n"
    @"    value = add(held.two, value);\n"
    @"    if ((at & 4) == 0) { held.four = value; return; }\n"
    @"    held.all = add(held.four, value);\n"
    @"}\n"
    @"// The title adds a product's quads in one of two orders: the far ones of 64 to the near ones, halving each time ...\n"
    @"static half far_column(constant Matrix &m, device const uchar *weights, threadgroup const ushort *cells, uint output, uint quads, uint c)\n"
    @"{\n"
    @"    half near = product(m, weights, cells, output, c);\n"
    @"    for (uint above = 32; above != 0; above -= 16)\n"
    @"        if (c + above < quads) near = add(near, product(m, weights, cells, output, c + above));\n"
    @"    if (c + 8 >= quads) return near;\n"
    @"    half far = product(m, weights, cells, output, c + 8);\n"
    @"    if (c + 24 < quads) far = add(far, product(m, weights, cells, output, c + 24));\n"
    @"    return add(near, far);\n"
    @"}\n"
    @"static half far_pairs(constant Matrix &m, device const uchar *weights, threadgroup const ushort *cells, uint output, uint quads)\n"
    @"{\n"
    @"    Carry held = { 0, 0, 0, 0 };\n"
    @"    for (uint i = 0; i < 8; ++i) carry(held, i, far_column(m, weights, cells, output, quads, (i & 1) << 2 | (i & 2) | i >> 2));\n"
    @"    return held.all;\n"
    @"}\n"
    @"// ... or neighbours first.\n"
    @"static half near_pairs(constant Matrix &m, device const uchar *weights, threadgroup const ushort *cells, uint output, uint quads)\n"
    @"{\n"
    @"    half block[4] = { 0, 0, 0, 0 };\n"
    @"    for (uint b = 0; b * 8 < quads; ++b) {\n"
    @"        Carry held = { 0, 0, 0, 0 };\n"
    @"        for (uint i = 0; i < 8; ++i) carry(held, i, product(m, weights, cells, output, b * 8 + i));\n"
    @"        block[b & 3] = held.all;\n"
    @"    }\n"
    @"    return add(add(block[0], block[1]), add(block[2], block[3]));\n"
    @"}\n"
    @"\n"
    @"static half larger(half a, half b) { return a == b ? as_type<half>(ushort(as_type<ushort>(a) & as_type<ushort>(b))) : fmax(a, b); }\n"
    @"static half smaller(half a, half b) { return a == b ? as_type<half>(ushort(as_type<ushort>(a) | as_type<ushort>(b))) : fmin(a, b); }\n"
    @"static half sine_of_turns(half value)\n"
    @"{\n"
    @"    const float scale = float(as_type<half>(ushort(12568)));\n"
    @"    const float x = float(value), turns = scale * x;\n"
    @"    // Cut by its bits: Metal's compiler leaves out the rounding to a half in front of trunc(), fast math or not.\n"
    @"    const ushort rounded = as_type<ushort>(half(turns));\n"
    @"    const uint exponent = rounded >> 10 & 31;\n"
    @"    const float whole = exponent < 15 ? 0.0f : float(as_type<half>(ushort(exponent > 24 ? rounded : rounded & 0xffffu << (25 - exponent))));\n"
    @"    const float less = turns - whole;\n"
    @"    const float fraction = float(half(less));\n"
    @"    const float centred = fraction == 0.0f ? fraction : fraction - rint(fraction);\n"
    @"    const float angle = centred * as_type<float>(0x40c90fdbu);\n"
    @"    return fabs(centred) == 0.5f ? half(0) : half(precise::sin(angle));\n"
    @"}\n"
    @"static half evaluate(uint operation, half a, half b)\n"
    @"{\n"
    @"    switch (operation) {\n"
    @"        case 3: return a + b;\n"
    @"        case 4: return a - b;\n"
    @"        case 5: return a * b;\n"
    @"        case 6: { const half over = half(1.0f / float(b)); return a * over; }\n"
    @"        case 8: return as_type<half>(ushort(as_type<ushort>(a) ^ 0x8000));\n"
    @"        case 9: return smaller(a, b);\n"
    @"        case 10: return larger(a, b);\n"
    @"        case 11: return sine_of_turns(a);\n"
    @"    }\n"
    @"    return half(0);\n"
    @"}\n"
    @"static void operate(constant Job &j, threadgroup ushort *cells, uint at)\n"
    @"{\n"
    @"    // Kind and target, then two sources, 16 bits each.\n"
    @"    constant uint *plan = (constant uint *)((constant uchar *)j.shape + j.shape->operations_at + at * 8);\n"
    @"    const uint what = plan[0], from = plan[1], kind = what & 0xffff, a = from & 0xffff, b = from >> 16;\n"
    @"    ushort value;\n"
    @"    if (kind == 0) value = as_type<ushort>(j.input[a]);\n"
    @"    else if (kind == 1) value = ushort(a);\n"
    @"    else if (kind == 2) {\n"
    @"        value = as_type<ushort>(smaller(larger(cell(cells, a), half(0)), half(1)));\n"
    @"        j.trunk[b] = as_type<half>(value);\n"
    @"    } else value = as_type<ushort>(evaluate(kind, cell(cells, a), cell(cells, b)));\n"
    @"    cells[what >> 16] = value;\n"
    @"}\n"
    @"static void multiply(constant Job &j, threadgroup ushort *cells, uint output, uint first, uint count)\n"
    @"{\n"
    @"    constant Matrix *all = j.shape->matrices;\n"
    @"    uint which = first;\n"
    @"    for (uint i = first + 1; i < first + count; ++i) which = output >= all[i].first ? i : which;\n"
    @"    constant Matrix &m = all[which];\n"
    @"    const uint local = output - m.first, quads = (m.inputs + 3) / 4;\n"
    @"    half value = positive_zero(m.by_row != 0 ? near_pairs(m, j.weights, cells, local, quads) : far_pairs(m, j.weights, cells, local, quads));\n"
    @"    if (m.addend != NO_ADDEND) value = add(value, cell(cells, m.addend + local));\n"
    @"    if (m.target >= TO_TRUNK) j.trunk[m.target - TO_TRUNK + local] = value;\n"
    @"    else cells[m.target + local] = as_type<ushort>(value);\n"
    @"}\n"
    @"kernel void character_graph_trunk(constant Job &j [[buffer(0)]], threadgroup ushort *cells [[threadgroup(0)]], uint t [[thread_index_in_threadgroup]])\n"
    @"{\n"
    @"    constant Shape &s = *j.shape;\n"
    @"    for (uint p = 0; p < s.passes; ++p) {\n"
    @"        for (uint i = t; i < s.pass_ranges[p].y; i += 256) operate(j, cells, s.pass_ranges[p].x + i);\n"
    @"        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    @"    }\n"
    @"    for (uint l = 0; l < s.levels; ++l) {\n"
    @"        for (uint i = t; i < s.level_ranges[l].z; i += 256) multiply(j, cells, i, s.level_ranges[l].x, s.level_ranges[l].y);\n"
    @"        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    @"    }\n"
    @"}\n"
    @"\n"
    @"// The second kernel: every output is the sum of its part's two products, written where the title wants it.\n"
    @"static half4 kept(device const half *trunk, uint source, uint inputs, uint at)\n"
    @"{\n"
    @"    half4 v = half4(0);\n"
    @"    for (uint i = 0; i < 4 && at + i < inputs; ++i) v[i] = trunk[source + at + i];\n"
    @"    return v;\n"
    @"}\n"
    @"static half skip_quad(constant Job &j, constant Part &p, uint output, uint q)\n"
    @"{\n"
    @"    const uint at = q * 4;\n"
    @"    if (at >= p.skip_inputs) return half(0);\n"
    @"    return four(kept(j.trunk, p.skip_source, p.skip_inputs, at), by_column((device const half *)(j.weights + p.skip_weights), p.skip_inputs, p.width, output, at));\n"
    @"}\n"
    @"static half expand_quad(constant Job &j, constant Part &p, uint output, uint q)\n"
    @"{\n"
    @"    const uint at = q * 4;\n"
    @"    if (at >= p.expand_inputs) return half(0);\n"
    @"    return four(kept(j.trunk, p.expand_source, p.expand_inputs, at), by_row((device const half *)(j.weights + p.expand_weights), p.expand_inputs, output, at));\n"
    @"}\n"
    @"kernel void character_graph_wide(constant Job &j [[buffer(0)]], uint at [[thread_position_in_grid]])\n"
    @"{\n"
    @"    constant Shape &s = *j.shape;\n"
    @"    if (at >= s.outputs) return;\n"
    @"    constant Part &p = s.parts[min(at / s.part_width, 7u)];\n"
    @"    const uint output = at - p.first;\n"
    @"    half t[8], block[4];\n"
    @"    for (uint c = 0; c < 8; ++c) t[c] = add(skip_quad(j, p, output, c), skip_quad(j, p, output, c + 8));\n"
    @"    const half skip = positive_zero(add(add(add(t[0], t[4]), add(t[2], t[6])), add(add(t[1], t[5]), add(t[3], t[7]))));\n"
    @"    for (uint b = 0; b < 4; ++b) {\n"
    @"        block[b] = 0;\n"
    @"        if (b * 32 >= p.expand_inputs) continue;\n"
    @"        for (uint i = 0; i < 4; ++i) t[i] = add(expand_quad(j, p, output, b * 8 + i * 2), expand_quad(j, p, output, b * 8 + i * 2 + 1));\n"
    @"        block[b] = add(add(t[0], t[1]), add(t[2], t[3]));\n"
    @"    }\n"
    @"    const half expand = positive_zero(add(add(block[0], block[1]), add(block[2], block[3])));\n"
    @"    constant ushort *scatter = (constant ushort *)((constant uchar *)j.shape + s.scatter_at);\n"
    @"    j.result[scatter[at]] = add(expand, skip);\n"
    @"}\n";

// Operands of a character: plan, weights, input, trunk and result (GPU addresses), outputs. The kernels read them as `Job`.
#define CHARACTER_GRAPH_WORDS 6
#define CHARACTER_GRAPH_JOBS 32
#define CHARACTER_GRAPH_CELLS 2048
static const MTLSize character_graph_threads[2] = { { 256, 1, 1 }, { 64, 1, 1 } };
static MTLSize character_graph_groups(const u64 *o, int which)
{
    return MTLSizeMake(which ? (o[5] + character_graph_threads[1].width - 1) / character_graph_threads[1].width : 1, 1, 1);
}
// Whether a command of `len` words, header included, is one: 0 characters or a part of one is not.
static int character_graph_jobs(u64 len)
{
    const u64 words = len - 1;
    return len < 2 || words % CHARACTER_GRAPH_WORDS || words / CHARACTER_GRAPH_WORDS > CHARACTER_GRAPH_JOBS ? 0 : (int)(words / CHARACTER_GRAPH_WORDS);
}

// The two kernels, both or none.
static id<MTLComputePipelineState> character_graph_pipeline(int which)
{
    static id<MTLComputePipelineState> made[2];
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        NSError *e = nil;
        MTLCompileOptions *options = [MTLCompileOptions new];
        // Every half rounds once and nothing is reordered.
        if (@available(macOS 15.0, *)) options.mathMode = MTLMathModeSafe;
        else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
            options.fastMathEnabled = NO;
#pragma clang diagnostic pop
        }
        id<MTLLibrary> lib = [device newLibraryWithSource:CHARACTER_GRAPH_SOURCE options:options error:&e];
        NSArray<NSString *> *names = @[ @"character_graph_trunk", @"character_graph_wide" ];
        id<MTLComputePipelineState> p[2] = { nil, nil };
        int ok = lib != nil;
        for (int i = 0; ok && i < 2; i++) {
            id<MTLFunction> f = [lib newFunctionWithName:names[i]];
            p[i] = f ? [device newComputePipelineStateWithFunction:f error:&e] : nil;
            ok = p[i] && p[i].maxTotalThreadsPerThreadgroup >= character_graph_threads[i].width;
        }
        for (int i = 0; ok && i < 2; i++) made[i] = p[i];
        if (!ok) fprintf(stderr, "winmac_metal: character graph: %s\n", e.localizedDescription.UTF8String ?: "a kernel was not made, or runs too few threads");
    });
    return made[which];
}

// Runs `jobs` characters. 0 without the kernels: nothing ran, and the results are not written.
static int character_graph_run(id<MTLComputeCommandEncoder> compute, const u64 *o, int jobs)
{
    if (!character_graph_pipeline(0)) return 0;
    for (int which = 0; which < 2; which++) {
        [compute setComputePipelineState:character_graph_pipeline(which)];
        if (which == 0) [compute setThreadgroupMemoryLength:CHARACTER_GRAPH_CELLS * sizeof(uint16_t) atIndex:0];
        for (int i = 0; i < jobs; i++) {
            const u64 *job = o + i * CHARACTER_GRAPH_WORDS;
            [compute setBytes:job length:CHARACTER_GRAPH_WORDS * sizeof(u64) atIndex:0];
            [compute dispatchThreadgroups:character_graph_groups(job, which) threadsPerThreadgroup:character_graph_threads[which]];
        }
        [compute memoryBarrierWithScope:MTLBarrierScopeBuffers];
    }
    return 1;
}
