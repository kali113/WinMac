#!/bin/sh
# WINMAC_METAL_VIEW_POOL=1: the places of the texture view pools as plain C (anywhere), then, on a Mac with macOS 26's
# SDK, views from tools/metal/bridge/view-pool.h read by a compute program beside the same views as objects.
set -eu
root="$(cd "$(dirname "$0")/../../.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/winmac-view-pool.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

cat > "$tmp/slots.c" <<'C'
#include <stdio.h>
#include <stdlib.h>
#include "view-slots.h"
#define CHECK(x) do { if (!(x)) { fprintf(stderr, "view-pool: line %d: %s\n", __LINE__, #x); exit(1); } } while (0)
static struct view_slots s;
static unsigned char taken[VIEW_SLOTS_MAX];
int main(void)
{
    // A handle names its place and no object: an object's address is even, a tagged one has another top.
    for (uint32_t i = 0; i < VIEW_SLOTS_MAX; i++) CHECK(view_slot_of(view_slot_handle(i)) == i);
    CHECK(view_slot_of(0) == -1 && view_slot_of(0x600003a40180ull) == -1 && view_slot_of(0x8000000000000001ull) == -1);
    CHECK(view_slot_of(0xb400000000000003ull) == -1 && view_slot_of(view_slot_handle(0) - 1) == -1);
    CHECK(view_slot_of(view_slot_handle(VIEW_SLOTS_MAX)) == -1);
    // No place is handed out twice, and places given back go before fresh ones.
    uint32_t held[4096], n = 0, seed = 1;
    for (int round = 0; round < 2000000; round++) {
        seed = seed * 1664525u + 1013904223u;
        if (n < 4096 && (n == 0 || seed >> 31)) {
            int64_t p = view_slots_take(&s);
            CHECK(p >= 0 && p < VIEW_SLOTS_MAX && !taken[p]);
            taken[p] = 1;
            held[n++] = (uint32_t)p;
        } else {
            uint32_t k = (seed >> 8) % n, p = held[k];
            held[k] = held[--n];
            taken[p] = 0;
            view_slots_give(&s, p);
        }
        CHECK(s.fresh - s.given_n == n && s.fresh <= 4096);
    }
    // All taken: said as such; one given back is the next one.
    while (n--) view_slots_give(&s, held[n]);
    for (int i = 0; i < VIEW_SLOTS_MAX; i++) CHECK(view_slots_take(&s) >= 0);
    CHECK(view_slots_take(&s) == -1);
    view_slots_give(&s, 77);
    CHECK(view_slots_take(&s) == 77 && view_slots_take(&s) == -1);
    puts("view-pool: places passed");
    return 0;
}
C
"${CC:-cc}" -std=c11 -O1 -Wall -Wextra -Werror -I"$root/tools/metal/bridge" "$tmp/slots.c" -o "$tmp/slots"
"$tmp/slots"

[ "$(uname)" = Darwin ] || { echo "view-pool: SKIPPED on Metal (not a Mac)"; exit 0; }
case "$(xcrun --show-sdk-version)" in
    1[0-9]*|[0-9].*) echo "view-pool: SKIPPED on Metal (needs macOS 26's SDK)"; exit 0;;
esac
cat > "$tmp/check.m" <<'OBJC'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <os/lock.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
typedef uint64_t u64;
#define WINMAC_HAVE_MTL4 1
static id<MTLDevice> device;
static _Atomic u64 tex_heap_free_gen = 1;
#include "view-pool.h"
#define CHECK(x) do { if (!(x)) { fprintf(stderr, "view-pool: line %d: %s\n", __LINE__, #x); exit(1); } } while (0)

static NSString *const source = @"#include <metal_stdlib>\nusing namespace metal;\n"
    "struct Tex { texture2d<float> t; }; struct Buf { texture_buffer<uint> t; };\n"
    "kernel void tex(constant Tex *v [[buffer(0)]], device float4 *out [[buffer(1)]], uint i [[thread_position_in_grid]])\n"
    "{ out[i] = v[i / 4].t.read(uint2(i % 4, i / 4 % 2)); }\n"
    "kernel void buf(constant Buf *v [[buffer(0)]], device uint4 *out [[buffer(1)]], uint i [[thread_position_in_grid]])\n"
    "{ out[i] = v[i / 4].t.read(i % 4); }\n";
static id<MTLCommandQueue> queue;
static id<MTLLibrary> library;

// Four texels through each of `n` views, 16 bytes a texel.
static id<MTLBuffer> look(NSString *program, const u64 *ids, int n, id<MTLResource> of)
{
    NSError *err = nil;
    id<MTLComputePipelineState> p = [device newComputePipelineStateWithFunction:[library newFunctionWithName:program] error:&err];
    CHECK(p);
    id<MTLBuffer> out = [device newBufferWithLength:(NSUInteger)n * 64 options:MTLResourceStorageModeShared];
    id<MTLCommandBuffer> cb = [queue commandBuffer];
    id<MTLComputeCommandEncoder> e = [cb computeCommandEncoder];
    [e setComputePipelineState:p];
    [e setBytes:ids length:(NSUInteger)n * 8 atIndex:0];
    [e setBuffer:out offset:0 atIndex:1];
    [e useResource:of usage:MTLResourceUsageRead];
    [e dispatchThreads:MTLSizeMake((NSUInteger)n * 4, 1, 1) threadsPerThreadgroup:MTLSizeMake(4, 1, 1)];
    [e endEncoding];
    [cb commit];
    [cb waitUntilCompleted];
    CHECK(cb.status == MTLCommandBufferStatusCompleted);
    return out;
}

static double ms(void) { return clock_gettime_nsec_np(CLOCK_UPTIME_RAW) / 1e6; }

int main(void)
{
    @autoreleasepool {
        device = MTLCreateSystemDefaultDevice();
        if (!device) { puts("view-pool: SKIPPED on Metal (no device)"); return 0; }
        NSError *err = nil;
        queue = [device newCommandQueue];
        library = [device newLibraryWithSource:source options:nil error:&err];
        if (!library) { fprintf(stderr, "view-pool: %s\n", err.localizedDescription.UTF8String); return 1; }

        // An array of three slices with two levels, every texel its own value.
        MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:8 height:8 mipmapped:NO];
        d.textureType = MTLTextureType2DArray;
        d.arrayLength = 3;
        d.mipmapLevelCount = 2;
        d.usage = MTLTextureUsageShaderRead | MTLTextureUsagePixelFormatView;
        d.storageMode = MTLStorageModeShared;
        id<MTLTexture> t = [device newTextureWithDescriptor:d];
        CHECK(t);
        for (NSUInteger slice = 0; slice < 3; slice++)
            for (NSUInteger level = 0; level < 2; level++) {
                uint8_t texels[8 * 8 * 4];
                for (int i = 0; i < 8 * 8 * 4; i++) texels[i] = (uint8_t)(i * 7 + slice * 50 + level * 23);
                NSUInteger side = 8 >> level;
                [t replaceRegion:MTLRegionMake2D(0, 0, side, side) mipmapLevel:level slice:slice withBytes:texels bytesPerRow:side * 4 bytesPerImage:0];
            }

        enum { N = 12 };
        MTLTextureSwizzleChannels turned = MTLTextureSwizzleChannelsMake(MTLTextureSwizzleBlue, MTLTextureSwizzleOne, MTLTextureSwizzleRed, MTLTextureSwizzleZero);
        u64 ids[N], own[N], handles[N];
        id<MTLTexture> objects[N];
        for (int i = 0; i < N; i++) {
            NSRange level = NSMakeRange((NSUInteger)i % 2, 1), slice = NSMakeRange((NSUInteger)i / 2 % 3, 1);
            MTLPixelFormat format = i < 6 ? MTLPixelFormatRGBA8Unorm : MTLPixelFormatRGBA8Unorm_sRGB;
            MTLTextureSwizzleChannels s = i % 3 == 0 ? turned : MTLTextureSwizzleChannelsDefault;
            objects[i] = [t newTextureViewWithPixelFormat:format textureType:MTLTextureType2D levels:level slices:slice swizzle:s];
            CHECK(objects[i]);
            own[i] = objects[i].gpuResourceID._impl;
            handles[i] = view_pool_texture(t, format, MTLTextureType2D, level, slice, s, &ids[i]);
            if (!handles[i]) { puts("view-pool: SKIPPED on Metal (this Mac has no texture view pools)"); return 0; }
        }
        id<MTLBuffer> a = look(@"tex", own, N, t), b = look(@"tex", ids, N, t);
        CHECK(!memcmp(a.contents, b.contents, N * 64));
        CHECK(memcmp(a.contents, (char *)a.contents + 64, 64)); // the views do differ

        // A place taken again shows its new view.
        CHECK(view_pool_release(handles[3]) == 1);
        u64 again = view_pool_texture(t, MTLPixelFormatRGBA8Unorm, MTLTextureType2D, NSMakeRange(0, 1), NSMakeRange(2, 1), turned, &ids[3]);
        CHECK(again == handles[3]);
        objects[3] = [t newTextureViewWithPixelFormat:MTLPixelFormatRGBA8Unorm textureType:MTLTextureType2D levels:NSMakeRange(0, 1) slices:NSMakeRange(2, 1) swizzle:turned];
        own[3] = objects[3].gpuResourceID._impl;
        a = look(@"tex", own, N, t), b = look(@"tex", ids, N, t);
        CHECK(!memcmp(a.contents, b.contents, N * 64));

        // Typed views of a buffer, as make_buffer_view asks for them.
        id<MTLBuffer> bytes = [device newBufferWithLength:4096 options:MTLResourceStorageModeShared];
        for (int i = 0; i < 1024; i++) ((uint32_t *)bytes.contents)[i] = (uint32_t)i * 2654435761u;
        MTLTextureDescriptor *bd = [MTLTextureDescriptor textureBufferDescriptorWithPixelFormat:MTLPixelFormatR32Uint width:16
                                                                                resourceOptions:bytes.resourceOptions usage:MTLTextureUsageShaderRead];
        u64 bids[4], bown[4], bhandles[4];
        id<MTLTexture> bobjects[4];
        for (int i = 0; i < 4; i++) {
            bobjects[i] = [bytes newTextureWithDescriptor:bd offset:(NSUInteger)i * 256 bytesPerRow:64];
            CHECK(bobjects[i]);
            bown[i] = bobjects[i].gpuResourceID._impl;
            bhandles[i] = view_pool_buffer(bytes, bd, (NSUInteger)i * 256, 64, &bids[i]);
            CHECK(bhandles[i]);
        }
        a = look(@"buf", bown, 4, bytes), b = look(@"buf", bids, 4, bytes);
        CHECK(!memcmp(a.contents, b.contents, 4 * 64));
        CHECK(((uint32_t *)b.contents)[16] == 64u * 2654435761u); // view 1, texel 0

        // The pool holds what it shows until the view is given back, and an object's handle is not its own.
        __weak id<MTLBuffer> gone = nil;
        u64 lone = 0, lone_id = 0;
        @autoreleasepool {
            id<MTLBuffer> only = [device newBufferWithLength:4096 options:MTLResourceStorageModeShared];
            gone = only;
            lone = view_pool_buffer(only, bd, 0, 64, &lone_id);
            CHECK(lone);
        }
        @autoreleasepool { CHECK(gone != nil); }
        u64 before = atomic_load(&tex_heap_free_gen);
        @autoreleasepool { CHECK(view_pool_release(lone) == 1 && view_pool_release(lone) == 1); }
        CHECK(gone == nil && atomic_load(&tex_heap_free_gen) == before);
        MTLHeapDescriptor *hd = [MTLHeapDescriptor new];
        hd.size = 1 << 20;
        hd.storageMode = MTLStorageModePrivate;
        id<MTLBuffer> placed = [[device newHeapWithDescriptor:hd] newBufferWithLength:4096 options:MTLResourceStorageModePrivate];
        CHECK(placed);
        MTLTextureDescriptor *pd = [MTLTextureDescriptor textureBufferDescriptorWithPixelFormat:MTLPixelFormatR32Uint width:16
                                                                                resourceOptions:placed.resourceOptions usage:MTLTextureUsageShaderRead];
        lone = view_pool_buffer(placed, pd, 0, 64, &lone_id);
        CHECK(lone && view_pool_release(lone) == 1 && atomic_load(&tex_heap_free_gen) == before + 1);
        CHECK(view_pool_release((u64)(__bridge void *)t) == 0);
        for (int i = 0; i < N; i++) view_pool_release(handles[i]);
        for (int i = 0; i < 4; i++) view_pool_release(bhandles[i]);
        CHECK(view_pool_live == 0);

        // What a view costs here, made and given back: only the difference between the two ways means anything.
        enum { ROUNDS = 50, EACH = 200 };
        double pool = 0, object = 0;
        for (int r = 0; r < ROUNDS; r++) @autoreleasepool {
            u64 h[EACH], id_out;
            double t0 = ms();
            for (NSUInteger i = 0; i < EACH; i++)
                h[i] = view_pool_texture(t, MTLPixelFormatRGBA8Unorm, MTLTextureType2D, NSMakeRange(i % 2, 1), NSMakeRange(i % 3, 1), turned, &id_out);
            for (int i = 0; i < EACH; i++) view_pool_release(h[i]);
            double t1 = ms();
            void *o[EACH];
            for (NSUInteger i = 0; i < EACH; i++)
                o[i] = (__bridge_retained void *)[t newTextureViewWithPixelFormat:MTLPixelFormatRGBA8Unorm textureType:MTLTextureType2D
                                                                           levels:NSMakeRange(i % 2, 1) slices:NSMakeRange(i % 3, 1) swizzle:turned];
            for (int i = 0; i < EACH; i++) CFRelease(o[i]);
            pool += t1 - t0, object += ms() - t1;
        }
        printf("view-pool: a view made and given back: %.2f us in a pool, %.2f us as an object (%s)\n",
               pool * 1000 / (ROUNDS * EACH), object * 1000 / (ROUNDS * EACH), device.name.UTF8String);
        puts("view-pool: passed");
    }
    return 0;
}
OBJC
xcrun clang -fobjc-arc -O2 -Wall -Werror -Wno-unused-function -framework Foundation -framework Metal -I"$root/tools/metal/bridge" \
    "$tmp/check.m" -o "$tmp/check"
MTL_DEBUG_LAYER=1 "$tmp/check"
"$tmp/check"
