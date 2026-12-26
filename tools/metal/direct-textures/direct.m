// The test of tools/macos/tests/direct-textures.sh.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <mach/mach.h>
#include <mach/mach_vm.h>
#include <stdatomic.h>
#include <stdio.h>
typedef uint64_t u64;
static id<MTLDevice> device;
static _Atomic long long placed_heaps, placed_heap_bytes;
#define OBJ(handle) ((__bridge id)(void *)(uintptr_t)(handle))
static u64 hand_out(id object) { return (u64)(uintptr_t)(__bridge_retained void *)object; }
static NSMutableArray<id<MTLHeap>> *resident;
static void make_resident(id<MTLHeap> h) { [resident addObject:h]; }
static void unresident(id<MTLHeap> h) { [resident removeObject:h]; }
#include "../bridge/direct-textures.h"
#include "places.h"

static int failed;
#define CHECK(ok, ...) do { if (!(ok)) { failed++; printf("FAIL "); printf(__VA_ARGS__); printf("\n"); } } while (0)

// As release_handle does.
static void let_go(u64 handle)
{
    id object = (__bridge_transfer id)(void *)(uintptr_t)handle;
    direct_released(object);
}

static uint8_t noise(void)
{
    static uint64_t x = 0x9e3779b97f4a7c15ull;
    x ^= x << 13; x ^= x >> 7; x ^= x << 17;
    return (uint8_t)x;
}

static size_t rows_of(const struct texture_case *c)
{
    size_t n = 0;
    for (unsigned m = 0; m < c->levels; m++)
        n += (size_t)((MAX(1u, c->width >> m) + 3) / 4) * ((MAX(1u, c->height >> m) + 3) / 4) * c->block;
    return n;
}

// Copies every block between plain rows, the console's order and Apple's: 0, 1, 2.
static void turn(const struct texture_case *c, const uint8_t *from, int in, uint8_t *to, int out)
{
    const unsigned *p = c->places;
    size_t row = 0;
    for (unsigned m = 0; m < c->levels; m++) {
        unsigned w = p[0], h = p[1];
        const unsigned *cx = p + 2, *cy = cx + w, *ax = cy + h, *ay = ax + w;
        for (unsigned y = 0; y < h; y++) for (unsigned x = 0; x < w; x++, row += c->block) {
            size_t at[3] = { row, cx[x] + cy[y], ax[x] + ay[y] };
            memcpy(to + at[out], from + at[in], c->block);
        }
        p = ay + h;
    }
}

static struct placed_args describe(const struct texture_case *c, u64 op)
{
    struct placed_args a = { .op = op, .type = MTLTextureType2D, .format = c->format, .width = c->width, .height = c->height,
        .depth = 1, .layers = 1, .levels = c->levels, .samples = 1, .usage = MTLTextureUsageShaderRead | MTLTextureUsagePixelFormatView };
    return a;
}

static id<MTLCommandQueue> queue;
static id<MTLComputePipelineState> compare;

// Every texel of every level, by read and by a nearest sample, of `t` against `reference`; the number that differ.
static unsigned differ(id<MTLTexture> t, id<MTLTexture> reference, unsigned *looked)
{
    id<MTLBuffer> out = [device newBufferWithLength:8 options:MTLResourceStorageModeShared];
    id<MTLCommandBuffer> c = [queue commandBuffer];
    id<MTLComputeCommandEncoder> e = [c computeCommandEncoder];
    [e setComputePipelineState:compare];
    if (t.heap) [e useHeap:t.heap];
    [e setTexture:t atIndex:0]; [e setTexture:reference atIndex:1]; [e setBuffer:out offset:0 atIndex:0];
    for (unsigned m = 0; m < t.mipmapLevelCount; m++) {
        [e setBytes:&m length:4 atIndex:1];
        [e dispatchThreads:MTLSizeMake(MAX(1, t.width >> m), MAX(1, t.height >> m), 1) threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
    }
    [e endEncoding]; [c commit]; [c waitUntilCompleted];
    if (c.status != MTLCommandBufferStatusCompleted) { printf("  %s\n", c.error.localizedDescription.UTF8String ?: "?"); return ~0u; }
    unsigned *n = out.contents;
    *looked = n[1];
    return n[0];
}

static id<MTLTexture> private_one(const struct texture_case *c, const uint8_t *rows, size_t len)
{
    struct placed_args a = describe(c, 0);
    MTLTextureDescriptor *d = direct_descriptor(&a);
    d.storageMode = MTLStorageModePrivate;
    id<MTLTexture> t = [device newTextureWithDescriptor:d];
    id<MTLBuffer> b = [device newBufferWithBytes:rows length:len options:MTLResourceStorageModeShared];
    return direct_blit(t, b, len, c->block, true) ? t : nil;
}

int main(void) { @autoreleasepool {
    device = MTLCreateSystemDefaultDevice();
    if (!device) { printf("skipped: no Metal device\n"); return 0; }
    if (!device.supportsBCTextureCompression) { printf("skipped: no block formats\n"); return 0; }
    printf("%s\n", device.name.UTF8String);
    resident = [NSMutableArray new];
    queue = [device newCommandQueue];
    NSError *error = nil;
    id<MTLLibrary> l = [device newLibraryWithSource:@"#include <metal_stdlib>\nusing namespace metal;\n"
        "kernel void compare(texture2d<float> a [[texture(0)]], texture2d<float> b [[texture(1)]], device atomic_uint *n [[buffer(0)]],\n"
        "                    constant uint &m [[buffer(1)]], uint2 p [[thread_position_in_grid]]) {\n"
        "    constexpr sampler s(coord::normalized, filter::nearest, mip_filter::nearest, address::clamp_to_edge);\n"
        "    float2 uv = (float2(p) + 0.5f) / float2(a.get_width(m), a.get_height(m));\n"
        "    float4 want = b.read(p, m);\n"
        "    bool same = all(a.read(p, m) == want) && all(a.sample(s, uv, level(float(m))) == want);\n"
        "    if (!same) atomic_fetch_add_explicit(n, 1, memory_order_relaxed);\n"
        "    atomic_fetch_add_explicit(n + 1, 1, memory_order_relaxed); }\n" options:nil error:&error];
    compare = [device newComputePipelineStateWithFunction:[l newFunctionWithName:@"compare"] error:&error];
    if (!compare) { printf("setup: %s\n", error.localizedDescription.UTF8String); return 1; }

    // One step of the arena, and its pages a second time at an address of the process, as the title sees them.
    const u64 step = 4 << 20;
    struct placed_args made = { .op = 3, .size = step };
    direct_textures(&made);
    if (!made.ok) { printf("FAIL no shared placement heap with a buffer over it\n"); return 1; }
    CHECK(resident.count == 1 && placed_heaps == 1 && placed_heap_bytes == (long long)step, "the heap is not resident or not counted");
    CHECK(((id<MTLBuffer>)OBJ(made.handle)).gpuAddress == made.resource_id, "another GPU address");
    mach_vm_address_t title = 0;
    vm_prot_t now = 0, most = 0;
    kern_return_t kr = mach_vm_remap(mach_task_self(), &title, step, 0, VM_FLAGS_ANYWHERE, mach_task_self(), made.offset, FALSE, &now, &most, VM_INHERIT_NONE);
    CHECK(kr == KERN_SUCCESS && (now & (VM_PROT_READ | VM_PROT_WRITE)) == (VM_PROT_READ | VM_PROT_WRITE), "mach_vm_remap: %d, protection %d", kr, now);
    if (kr != KERN_SUCCESS) return 1;
    uint8_t *bytes = (uint8_t *)title;
    uint8_t *before = malloc(step);
    for (u64 i = 0; i < step; i++) bytes[i] = before[i] = noise();
    CHECK(!memcmp((void *)(uintptr_t)made.offset, before, step), "the second mapping shows other bytes");

    enum { AT = 0x23000 };
    u64 last = 0;
    id<MTLTexture> last_reference = nil;
    for (size_t n = 0; n < sizeof cases / sizeof *cases; n++) @autoreleasepool {
        const struct texture_case *c = cases + n;
        char name[64];
        snprintf(name, sizeof name, "%s %ux%u, %u levels", c->block == 8 ? "BC1" : c->format == MTLPixelFormatBC5_RGUnorm ? "BC5" : "BC7", c->width, c->height, c->levels);
        int was = failed;
        size_t len = rows_of(c), region = c->own + 2 * DIRECT_GUARD;
        uint8_t *rows = malloc(len), *back = malloc(len), *own = malloc(region), *console = malloc(c->console);
        for (size_t i = 0; i < len; i++) rows[i] = noise();
        for (size_t i = 0; i < c->console; i++) console[i] = noise();
        struct placed_args a = describe(c, 5);
        direct_textures(&a);
        CHECK(a.ok && a.size == c->own && DIRECT_GUARD % a.align == 0, "%s: size %llu on %llu, reckoned %u", name, a.size, a.align, c->own);

        // The start-up check's two halves, against winmac-formats' places.
        a = describe(c, 6);
        a.heap = (u64)(uintptr_t)rows; a.offset = len; a.handle = (u64)(uintptr_t)own; a.resource_id = region; a.align = c->block;
        direct_textures(&a);
        CHECK(a.ok, "%s: the GPU's writes did not run", name);
        if (a.ok) {
            size_t bad = 0;
            memset(back, 0, len);
            turn(c, own + DIRECT_GUARD, 2, back, 0);
            for (size_t i = 0; i < len; i += c->block) bad += memcmp(back + i, rows + i, c->block) != 0;
            CHECK(!bad, "%s: %zu of %zu blocks elsewhere", name, bad, len / c->block);
            bad = 0;
            for (size_t i = 0; i < DIRECT_GUARD; i++) bad += own[i] != 0xee || own[region - 1 - i] != 0xee;
            CHECK(!bad, "%s: %zu bytes around the texture written", name, bad);
        }
        memset(own, 0, region);
        turn(c, rows, 0, own, 2);
        a = describe(c, 7);
        a.heap = (u64)(uintptr_t)own; a.offset = c->own; a.handle = (u64)(uintptr_t)back; a.resource_id = len; a.align = c->block;
        memset(back, 0, len);
        direct_textures(&a);
        CHECK(a.ok && !memcmp(back, rows, len), "%s: the GPU reads other blocks than the processor laid", name);

        // Turned where it lies, seen through the title's address, over what an earlier texture left there.
        if (c->own <= c->console) {
            turn(c, rows, 0, console, 1);
            memcpy(bytes + AT, console, c->console);
            memcpy(before + AT, console, c->console);
            memcpy(console, bytes + AT, c->console);
            turn(c, console, 1, bytes + AT, 2);
            a = describe(c, 4);
            a.heap = made.handle; a.offset = AT;
            direct_textures(&a);
            CHECK(a.ok && a.handle && a.resource_id, "%s: no texture over the bytes", name);
            id<MTLTexture> reference = private_one(c, rows, len);
            if (a.ok && reference) {
                unsigned looked = 0, bad = differ(OBJ(a.handle), reference, &looked);
                CHECK(!bad && looked, "%s: %u of %u texels differ", name, bad, looked);
                printf("%s: %u texels the same as a private texture's\n", name, looked - (bad == ~0u ? looked : bad));
                CHECK(!memcmp(bytes, before, AT) && !memcmp(bytes + AT + c->own, before + AT + c->own, step - AT - c->own), "%s: bytes beside it changed", name);
                memset(back, 0, len);
                turn(c, bytes + AT, 2, back, 0);
                CHECK(!memcmp(back, rows, len), "%s: its own bytes changed", name);
                // The texture before it still stands over bytes that are now another's: other texels, no fault.
                if (last) { bad = differ(OBJ(last), last_reference, &looked); CHECK(bad != ~0u, "%s: reading the texture before it failed", name); }
            }
            if (last) let_go(last);
            last = a.handle; last_reference = reference;
        }
        printf("%s: %s%s\n", name, failed == was ? "ok" : "not ok", c->own <= c->console ? "" : " (needs more bytes than the console's, order only)");
        free(rows); free(back); free(own); free(console);
    }

    // What must be refused.
    struct placed_args a = describe(cases, 4);
    a.heap = made.handle; a.offset = AT + 16;
    direct_textures(&a);
    CHECK(!a.ok, "a texture off its alignment was made");
    a = describe(cases, 4); a.heap = made.handle; a.offset = step - 0x1000;
    direct_textures(&a);
    CHECK(!a.ok, "a texture past the end was made");
    id<MTLBuffer> plain = [device newBufferWithLength:step options:MTLResourceStorageModeShared];
    a = describe(cases, 4); a.heap = (u64)(uintptr_t)(__bridge void *)plain;
    direct_textures(&a);
    CHECK(!a.ok, "a texture over a buffer of no such heap was made");

    // The step given back while a texture still stands on it: the texture keeps the memory.
    const struct texture_case *c = cases;
    size_t len = rows_of(c);
    uint8_t *rows = malloc(len);
    for (size_t i = 0; i < len; i++) rows[i] = noise();
    turn(c, rows, 0, bytes + 0x100000, 2);
    a = describe(c, 4); a.heap = made.handle; a.offset = 0x100000;
    direct_textures(&a);
    CHECK(a.ok, "no texture for the last test");
    if (last) let_go(last);
    mach_vm_deallocate(mach_task_self(), title, step);
    let_go(made.handle);
    CHECK(resident.count == 0 && placed_heaps == 0 && placed_heap_bytes == 0, "the heap was not taken out of the residency set");
    if (a.ok) {
        unsigned looked = 0, bad = differ(OBJ(a.handle), private_one(c, rows, len), &looked);
        CHECK(!bad && looked, "after the step was given back %u of %u texels differ", bad, looked);
        let_go(a.handle);
    }
    printf(failed ? "%d checks failed\n" : "direct textures: all checks passed\n", failed);
    return failed != 0;
} }
