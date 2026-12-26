// The graphics programs that are new in this fork's branches and that no script gives to a real Metal device: they compile,
// and the ray tile sort (WINMAC_RAY_TILE_SORT) gives the right lists on the GPU, called as the bridge calls it.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <algorithm>
#include <random>
#include <vector>
typedef uint32_t u32; typedef uint64_t u64;
static id<MTLDevice> device;
#include "ray-tiles.h"
#include "cut.inc" // hdr_hud_pipeline and FG_SCENE_SOURCE, cut out of the bridge
static std::mt19937 rng(20261226);
static u32 below(u32 n) { return n ? u32(rng() % n) : 0; }
struct Entry { u64 at, view, size; };
static int bad;
#define CHECK(what) do { if (!(what)) { printf("  line %d: %s\n", __LINE__, #what); bad++; return; } } while (0)

static void sort(id<MTLCommandQueue> queue, u32 w, u32 h, u32 least, int wrong)
{
    const u32 cells = w * h; enum { HEAP = 256, FIRST = 40, BLOCK = 200, COPIED = 32, LIST = 41, GRID = 7, AT = 2416 };
    auto buffer = [&](u64 n) { return [device newBufferWithLength:n options:MTLResourceStorageModeShared]; };
    id<MTLBuffer> list = buffer(cells * 128), grid = buffer(AT + 32), counts = buffer(1024), out = buffer(cells * 128 + 256), report = buffer(576),
                  heap = buffer(HEAP * sizeof(Entry)), strides = buffer(HEAP * 4), words = buffer(HEAP * 16);
    u32 *l = (u32 *)list.contents, *c = (u32 *)counts.contents, *o = (u32 *)out.contents, *r = (u32 *)report.contents, n[32];
    memset(o, 0xa3, out.length); memset(r, 0, report.length);
    std::vector<u32> all(cells);
    for (u32 k = 0; k < 32; k++) {
        n[k] = k == 3 ? cells : k == 4 ? 0 : k == 5 ? std::min(least, cells) : below(cells + 1);
        for (u32 i = 0; i < cells; i++) all[i] = (i % w) | (i / w) << 8 | below(65536) << 16;
        std::shuffle(all.begin(), all.end(), rng);
        std::copy(all.begin(), all.end(), l + cells * k);
        c[8 * k] = n[k]; c[8 * k + 1] = c[8 * k + 2] = 1;
    }
    if (wrong == 8) l[cells * 3 + 5] = l[cells * 3 + 1];  // a tile twice
    if (wrong == 6) c[8 * 9] = cells + 1;                 // a count past its class
    if (wrong == 7) least = cells + 1;                    // short lists only
    ((u32 *)grid.contents)[AT / 4] = w; ((u32 *)grid.contents)[AT / 4 + 1] = h;
    Entry *e = (Entry *)heap.contents;
    for (u32 i = 0; i < HEAP; i++) { e[i] = { 0x1000 * (i + 1), 0x10000 + i, 0x20000 + i }; ((u32 *)strides.contents)[i] = 0x300 + i; for (u32 k = 0; k < 4; k++) ((u32 *)words.contents)[4 * i + k] = i + k; }
    e[LIST] = { list.gpuAddress, 77, cells * 128 }; e[GRID] = { grid.gpuAddress, 0, grid.length };
    const u64 args[RAY_TILES_WORDS] = { heap.gpuAddress, strides.gpuAddress, words.gpuAddress, counts.gpuAddress, out.gpuAddress, report.gpuAddress, 99, cells * 128,
        LIST | (u64)GRID << 32, FIRST | (u64)BLOCK << 32, COPIED | (u64)least << 32, AT };
    id<MTLCommandBuffer> commands = [queue commandBuffer];
    id<MTLComputeCommandEncoder> compute = [commands computeCommandEncoder];
    for (id<MTLBuffer> b in @[ list, grid, counts, out, report, heap, strides, words ]) [compute useResource:b usage:MTLResourceUsageRead | MTLResourceUsageWrite];
    CHECK(ray_tiles_sort(compute, args));
    [compute endEncoding]; [commands commit]; [commands waitUntilCompleted];
    if (commands.error) printf("  %s\n", commands.error.localizedDescription.UTF8String);
    CHECK(!commands.error);
    const u32 want = wrong ? 16 + wrong : 1;
    if (r[0] != want) printf("  state %u, expected %u (%u x %u)\n", r[0], want, w, h);
    CHECK(r[0] == want);
    for (u32 i = 0; i < COPIED; i++) {
        const Entry &from = e[FIRST + i], &to = e[BLOCK + i]; const bool ours = FIRST + i == LIST && !wrong;
        CHECK(to.at == (ours ? out.gpuAddress : from.at) && to.view == (ours ? 99 : from.view) && to.size == (ours ? cells * 128 : from.size));
        CHECK(((u32 *)strides.contents)[BLOCK + i] == 0x300 + FIRST + i && ((u32 *)words.contents)[4 * (BLOCK + i) + 3] == FIRST + i + 3);
    }
    for (u32 i = 0; i < 64; i++) CHECK(o[cells * 32 + i] == 0xa3a3a3a3u);
    if (wrong) return;
    for (u32 k = 0; k < 32; k++) {
        std::vector<u32> had(l + cells * k, l + cells * k + n[k]);
        auto place = [&](u32 key) { return (key & 255) * h + (key >> 8 & 255); };
        if (n[k] >= least) std::sort(had.begin(), had.end(), [&](u32 p, u32 q) { return place(p) < place(q); });
        CHECK(std::equal(had.begin(), had.end(), o + cells * k));
    }
}

int main()
{
    @autoreleasepool {
        device = MTLCreateSystemDefaultDevice();
        printf("%s, %s\n", device.name.UTF8String, NSProcessInfo.processInfo.operatingSystemVersionString.UTF8String);
        NSError *e = nil;
        const bool scene = [[device newLibraryWithSource:FG_SCENE_SOURCE options:nil error:&e] newFunctionWithName:@"wmScene"] != nil;
        printf("frame generation's scene program: %s\n", scene ? "compiles" : e.localizedDescription.UTF8String);
        const bool hud = hdr_hud_pipeline(MTLPixelFormatRGBA8Unorm_sRGB) && hdr_hud_pipeline(MTLPixelFormatRGBA8Unorm);
        printf("the HDR HUD's pipelines: %s\n", hud ? "made" : "NOT made");
        const bool kernels = ray_tiles_pipeline(0) && ray_tiles_pipeline(1) && ray_tiles_pipeline(2);
        printf("the ray tile kernels: %s\n", kernels ? "made" : "NOT made");
        id<MTLCommandQueue> queue = [device newCommandQueue];
        const u32 grids[][2] = { {1, 1}, {31, 17}, {33, 31}, {80, 68}, {120, 135}, {140, 156}, {255, 256}, {256, 256} };
        int runs = 0;
        if (kernels) for (auto &g : grids) for (u32 least : { 1u, 300u, 512u }) @autoreleasepool { sort(queue, g[0], g[1], std::min(least, g[0] * g[1]), 0); runs++; }
        if (kernels) for (int wrong : { 6, 7, 8 }) for (int i = 0; i < 4; i++) @autoreleasepool { sort(queue, 40 + below(30), 30 + below(30), 300, wrong); runs++; }
        printf("ray tile lists sorted on this GPU: %d runs, %d wrong\n", runs, bad);
        return bad || !scene || !hud || !kernels;
    }
}
