// WINMAC_RAY_TILE_SORT (K_SORT_RAY_TILES): with hardware rays the title sorts the screen's 8 x 4 tiles into 32 classes and
// lights each class with a program of its own (its "Gather"), an indirect dispatch of one thread group a tile. A class lists
// its tiles in the order an atomic counter took them, which is close to random, and that costs the GPU much of its caches.
// Right before the first of these programs the lists are copied column by column into a buffer of ours, and a copy of the
// programs' descriptor table names that buffer. The title's own lists, counts and descriptors are only read.
//
// Whatever is not as expected leaves the title's own list in the table: the state word says why
// (crates/winmac-gpu/src/ray_tiles.rs, which reads the words back). tools/macos/tests/ray-tiles.sh runs these kernels.
#pragma once
static NSString *const RAY_TILES_SOURCE =
    @"#include <metal_stdlib>\n"
    @"using namespace metal;\n"
    @"struct Entry { device uint *at; ulong view; ulong size; };\n"
    @"struct Args {\n"
    @"    device Entry *heap; device uint *strides; device uint4 *words; device const uint *counts;\n"
    @"    device uint *out; device uint *report; ulong view; ulong bytes;\n"
    @"    uint list, grid, first, block, copied, least, grid_at, unused;\n"
    @"};\n"
    @"// The report: state, width, height, entries copied, longest list; from COUNTS on, 32 words each.\n"
    @"constant uint COUNTS = 8, RESULTS = 40, SUMS = 72, MIXES = 104;\n"
    @"constant uint SORTED = 1, RUNNING = 2, LEFT = 16;\n"
    @"\n"
    @"// One thread: whether everything is as expected.\n"
    @"kernel void ray_tiles_look(constant Args &a [[buffer(0)]])\n"
    @"{\n"
    @"    device uint *report = a.report;\n"
    @"    device uint *list = a.heap[a.list].at, *grid = a.heap[a.grid].at;\n"
    @"    const uint have = uint(a.heap[a.list].size) / 4, room = uint(a.heap[a.grid].size);\n"
    @"    uint why = 0, w = 0, h = 0, longest = 0;\n"
    @"    if (!list || have == 0) why = 1;\n"
    @"    else if (!grid || room < a.grid_at + 8) why = 2;\n"
    @"    else {\n"
    @"        w = grid[a.grid_at / 4]; h = grid[a.grid_at / 4 + 1];\n"
    @"        if (w == 0 || h == 0 || w > 256 || h > 256) why = 3;\n"
    @"        else if (w * h * 32 > have) why = 4;\n"
    @"        else if (w * h * 32 > uint(a.bytes) / 4) why = 5;\n"
    @"    }\n"
    @"    for (uint c = 0; c < 32; ++c) {\n"
    @"        const uint n = why ? 0 : a.counts[8 * c];\n"
    @"        report[COUNTS + c] = n; report[RESULTS + c] = 0;\n"
    @"        longest = max(longest, n);\n"
    @"        if (n > w * h || (n && (a.counts[8 * c + 1] != 1 || a.counts[8 * c + 2] != 1))) why = 6;\n"
    @"    }\n"
    @"    if (!why && longest < a.least) why = 7;\n"
    @"    report[1] = w; report[2] = h; report[3] = 0; report[4] = longest;\n"
    @"    report[0] = why ? LEFT + why : RUNNING;\n"
    @"}\n"
    @"\n"
    @"// A thread group of 256 a class. A bit a tile, column by column: a tile's place is the tiles before it.\n"
    @"kernel void ray_tiles_sort(constant Args &a [[buffer(0)]], uint c [[threadgroup_position_in_grid]], uint i [[thread_index_in_threadgroup]])\n"
    @"{\n"
    @"    threadgroup atomic_uint bits[2048];\n"
    @"    threadgroup atomic_uint bad, sum, mixed;\n"
    @"    threadgroup uint before[2048];\n"
    @"    threadgroup uint total[256];\n"
    @"    device uint *report = a.report;\n"
    @"    const uint n = report[COUNTS + c], w = report[1], h = report[2];\n"
    @"    if (report[0] != RUNNING || n == 0) return;\n"
    @"    const uint used = (w * h + 31) / 32, share = (used + 255) / 256;\n"
    @"    device const uint *from = a.heap[a.list].at + w * h * c;\n"
    @"    device uint *to = a.out + w * h * c;\n"
    @"    for (uint k = i; k < used; k += 256) atomic_store_explicit(&bits[k], 0u, memory_order_relaxed);\n"
    @"    if (i == 0) {\n"
    @"        atomic_store_explicit(&bad, 0u, memory_order_relaxed);\n"
    @"        atomic_store_explicit(&sum, 0u, memory_order_relaxed);\n"
    @"        atomic_store_explicit(&mixed, 0u, memory_order_relaxed);\n"
    @"    }\n"
    @"    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    @"    uint own_sum = 0, own_mixed = 0;\n"
    @"    for (uint k = i; k < n; k += 256) {\n"
    @"        const uint key = from[k], x = key & 255, y = (key >> 8) & 255, at = x * h + y;\n"
    @"        own_sum += key; own_mixed += (key ^ (key >> 15)) * 2654435761u;\n"
    @"        if (x >= w || y >= h) { atomic_store_explicit(&bad, 1u, memory_order_relaxed); continue; }\n"
    @"        const uint bit = 1u << (at & 31);\n"
    @"        if (atomic_fetch_or_explicit(&bits[at / 32], bit, memory_order_relaxed) & bit) atomic_store_explicit(&bad, 1u, memory_order_relaxed);\n"
    @"    }\n"
    @"    atomic_fetch_add_explicit(&sum, own_sum, memory_order_relaxed);\n"
    @"    atomic_fetch_add_explicit(&mixed, own_mixed, memory_order_relaxed);\n"
    @"    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    @"    const bool wrong = atomic_load_explicit(&bad, memory_order_relaxed) != 0, sorts = n >= a.least;\n"
    @"    uint mine = 0;\n"
    @"    for (uint k = i * share; k < min((i + 1) * share, used); ++k) mine += popcount(atomic_load_explicit(&bits[k], memory_order_relaxed));\n"
    @"    total[i] = mine;\n"
    @"    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    @"    uint start = 0;\n"
    @"    for (uint t = 0; t < i; ++t) start += total[t];\n"
    @"    for (uint k = i * share; k < min((i + 1) * share, used); ++k) {\n"
    @"        before[k] = start;\n"
    @"        start += popcount(atomic_load_explicit(&bits[k], memory_order_relaxed));\n"
    @"    }\n"
    @"    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    @"    for (uint k = i; k < n && !wrong; k += 256) {\n"
    @"        const uint key = from[k], at = (key & 255) * h + ((key >> 8) & 255);\n"
    @"        const uint left = atomic_load_explicit(&bits[at / 32], memory_order_relaxed) & ((1u << (at & 31)) - 1);\n"
    @"        to[sorts ? before[at / 32] + popcount(left) : k] = key;\n"
    @"    }\n"
    @"    if (i == 0) {\n"
    @"        report[SUMS + c] = atomic_load_explicit(&sum, memory_order_relaxed);\n"
    @"        report[MIXES + c] = atomic_load_explicit(&mixed, memory_order_relaxed);\n"
    @"        report[RESULTS + c] = wrong ? 3 : sorts ? 2 : 1;\n"
    @"    }\n"
    @"}\n"
    @"\n"
    @"// A thread a descriptor of the table: all as the title has them, but for the list where every class came out right.\n"
    @"kernel void ray_tiles_table(constant Args &a [[buffer(0)]], uint i [[thread_index_in_threadgroup]])\n"
    @"{\n"
    @"    if (i >= a.copied) return;\n"
    @"    device uint *report = a.report;\n"
    @"    const uint from = a.first + i, to = a.block + i;\n"
    @"    device uint *at = a.heap[from].at;\n"
    @"    ulong view = a.heap[from].view, size = a.heap[from].size;\n"
    @"    a.strides[to] = a.strides[from];\n"
    @"    a.words[to] = a.words[from];\n"
    @"    if (from == a.list) {\n"
    @"        uint state = report[0];\n"
    @"        if (state == RUNNING) {\n"
    @"            state = SORTED;\n"
    @"            for (uint c = 0; c < 32; ++c) {\n"
    @"                const uint result = report[RESULTS + c];\n"
    @"                if (result == 3) state = LEFT + 8;\n"
    @"                else if (report[COUNTS + c] && result == 0) state = LEFT + 9;\n"
    @"            }\n"
    @"        }\n"
    @"        if (state == SORTED) { at = a.out; view = a.view; size = a.bytes; }\n"
    @"        report[3] = a.copied;\n"
    @"        report[0] = state;\n"
    @"    }\n"
    @"    a.heap[to].at = at;\n"
    @"    a.heap[to].view = view;\n"
    @"    a.heap[to].size = size;\n"
    @"}\n";

// The three kernels, their groups and the threads of a group. All of them or none.
#define RAY_TILES_WORDS 12
static const MTLSize ray_tiles_groups[3] = { { 1, 1, 1 }, { 32, 1, 1 }, { 1, 1, 1 } };
static const MTLSize ray_tiles_threads[3] = { { 1, 1, 1 }, { 256, 1, 1 }, { 32, 1, 1 } };
static id<MTLComputePipelineState> ray_tiles_pipeline(int which)
{
    static id<MTLComputePipelineState> made[3];
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        NSError *e = nil;
        id<MTLLibrary> lib = [device newLibraryWithSource:RAY_TILES_SOURCE options:nil error:&e];
        id<MTLComputePipelineState> p[3] = { nil, nil, nil };
        NSArray<NSString *> *names = @[ @"ray_tiles_look", @"ray_tiles_sort", @"ray_tiles_table" ];
        int ok = lib != nil;
        for (int i = 0; ok && i < 3; i++) {
            id<MTLFunction> f = [lib newFunctionWithName:names[i]];
            p[i] = f ? [device newComputePipelineStateWithFunction:f error:&e] : nil;
            ok = p[i] && p[i].maxTotalThreadsPerThreadgroup >= ray_tiles_threads[i].width;
        }
        for (int i = 0; ok && i < 3; i++) made[i] = p[i];
        if (!ok) fprintf(stderr, "winmac_metal: ray tiles are not sorted: %s\n", e.localizedDescription.UTF8String ?: "a kernel was not made");
    });
    return made[which];
}

// Operands: the words of `Args`. Without the kernels nothing runs and the report stays 0, which the caller takes for a no.
static int ray_tiles_sort(id<MTLComputeCommandEncoder> compute, const u64 *o)
{
    if (!ray_tiles_pipeline(0)) return 0;
    for (int i = 0; i < 3; i++) {
        [compute setComputePipelineState:ray_tiles_pipeline(i)];
        [compute setBytes:o length:RAY_TILES_WORDS * sizeof(u64) atIndex:0];
        [compute dispatchThreadgroups:ray_tiles_groups[i] threadsPerThreadgroup:ray_tiles_threads[i]];
        [compute memoryBarrierWithScope:MTLBarrierScopeBuffers | MTLBarrierScopeTextures];
    }
    return 1;
}
