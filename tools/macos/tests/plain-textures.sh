#!/bin/sh
# WINMAC_METAL_TEX_PLAIN: which textures it names, as plain C (anywhere), then, on a Mac, what a descriptor becomes and
# that a texture made that way holds the same texels.
set -eu
root="$(cd "$(dirname "$0")/../../.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/winmac-plain.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

cat > "$tmp/rule.c" <<'C'
#include <stdio.h>
#include <stdlib.h>
#include "plain-textures.h"
#define CHECK(x) do { if (!(x)) { fprintf(stderr, "plain-textures: line %d: %s\n", __LINE__, #x); exit(1); } } while (0)
int main(void)
{
    enum { READ = 1, WRITE = 2, TARGET = 4, VIEWS = 0x10, ATOMIC = 0x20 };
    // Off, and on any chip before the M5, it names nothing.
    for (int family = 1007; family <= 1010; family++)
        for (unsigned kinds = 0; kinds < 8; kinds++)
            for (int volume = 0; volume < 2; volume++)
                for (unsigned long usage = 0; usage < 64; usage++)
                    for (unsigned long samples = 1; samples <= 4; samples *= 2) {
                        int plain = tex_plain(kinds, family, volume, usage, samples);
                        if (!kinds || family < 1010 || (usage & TARGET) || samples > 1) CHECK(!plain);
                        // Each kind alone decides for its own textures: a sum is all of its parts.
                        int parts = 0;
                        for (unsigned one = 1; one < 8; one *= 2) parts |= tex_plain(kinds & one, family, volume, usage, samples);
                        CHECK(plain == parts);
                    }
    CHECK(tex_plain(1, 1010, 1, READ | WRITE | VIEWS, 1) && !tex_plain(1, 1010, 1, READ | VIEWS, 1) && !tex_plain(1, 1010, 0, READ | WRITE, 1));
    CHECK(tex_plain(2, 1010, 1, READ | VIEWS, 1) && !tex_plain(2, 1010, 1, READ | WRITE, 1) && !tex_plain(2, 1010, 0, READ, 1));
    CHECK(tex_plain(4, 1010, 0, READ | WRITE | ATOMIC, 1) && !tex_plain(4, 1010, 0, READ, 1) && !tex_plain(4, 1010, 1, READ | WRITE, 1));
    puts("plain-textures: rule passed");
    return 0;
}
C
"${CC:-cc}" -std=c11 -Wall -Wextra -Werror -I"$root/tools/metal/bridge" "$tmp/rule.c" -o "$tmp/rule"
"$tmp/rule"
# Both ways a texture is made ask the switch, the alias pool's size query with them.
test "$(grep -c '^        tex_plain_apply(d);$' "$root/tools/macos/metal-bridge.sh")" = 2

[ "$(uname)" = Darwin ] || { echo "plain-textures: SKIPPED on Metal (not a Mac)"; exit 0; }
cat > "$tmp/check.m" <<'OBJC'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static id<MTLDevice> device;
static int winmac_family(id<MTLDevice> d) { return 1010; } // the rule as on an M5, whatever this Mac has
#include "plain-textures.h"
#define CHECK(x) do { if (!(x)) { fprintf(stderr, "plain-textures: line %d: %s\n", __LINE__, #x); exit(1); } } while (0)
static MTLTextureDescriptor *volume(MTLTextureUsage usage)
{
    MTLTextureDescriptor *d = [MTLTextureDescriptor new];
    d.textureType = MTLTextureType3D;
    d.pixelFormat = MTLPixelFormatRGBA16Float;
    d.width = 40, d.height = 24, d.depth = 16;
    d.usage = usage;
    d.storageMode = MTLStorageModePrivate;
    return d;
}
int main(void)
{
    @autoreleasepool {
        setenv("WINMAC_METAL_TEX_PLAIN", "1", 1);
        device = MTLCreateSystemDefaultDevice();
        MTLTextureDescriptor *written = volume(MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite), *read = volume(MTLTextureUsageShaderRead);
        CHECK(written.allowGPUOptimizedContents);
        tex_plain_apply(written);
        tex_plain_apply(read);
        CHECK(!written.allowGPUOptimizedContents && read.allowGPUOptimizedContents);
        if (!device) { puts("plain-textures: SKIPPED on Metal (no device)"); return 0; }

        // A compute program fills the volume and reads it back in another order.
        NSError *err = nil;
        id<MTLLibrary> lib = [device newLibraryWithSource:@"#include <metal_stdlib>\nusing namespace metal;\n"
            "kernel void fill(texture3d<float, access::write> t [[texture(0)]], uint3 p [[thread_position_in_grid]])\n"
            "{ t.write(float4(p.x, p.y, p.z, p.x * 3 + p.y * 5 + p.z * 7), p); }\n"
            "kernel void check(texture3d<float> t [[texture(0)]], device atomic_uint *wrong [[buffer(0)]], uint3 p [[thread_position_in_grid]])\n"
            "{ uint3 q = (p * uint3(17, 11, 5)) % uint3(40, 24, 16);\n"
            "  if (any(t.read(q) != float4(q.x, q.y, q.z, q.x * 3 + q.y * 5 + q.z * 7))) atomic_fetch_add_explicit(wrong, 1, memory_order_relaxed); }\n"
                                                  options:nil error:&err];
        CHECK(lib);
        id<MTLHeap> h = nil;
        MTLSizeAndAlign sa = [device heapTextureSizeAndAlignWithDescriptor:written];
        MTLHeapDescriptor *hd = [MTLHeapDescriptor new];
        hd.type = MTLHeapTypePlacement;
        hd.storageMode = MTLStorageModePrivate;
        hd.hazardTrackingMode = MTLHazardTrackingModeTracked;
        hd.size = sa.size;
        h = [device newHeapWithDescriptor:hd];
        CHECK(h);
        id<MTLTexture> t = [h newTextureWithDescriptor:written offset:0]; // the size asked with the same descriptor is enough
        CHECK(t && !t.allowGPUOptimizedContents);
        id<MTLBuffer> wrong = [device newBufferWithLength:4 options:MTLResourceStorageModeShared];
        id<MTLCommandBuffer> cb = [[device newCommandQueue] commandBuffer];
        for (int i = 0; i < 2; i++) {
            id<MTLComputeCommandEncoder> e = [cb computeCommandEncoder];
            [e setComputePipelineState:[device newComputePipelineStateWithFunction:[lib newFunctionWithName:i ? @"check" : @"fill"] error:&err]];
            [e setTexture:t atIndex:0];
            [e setBuffer:wrong offset:0 atIndex:0];
            [e dispatchThreads:MTLSizeMake(40, 24, 16) threadsPerThreadgroup:MTLSizeMake(4, 4, 4)];
            [e endEncoding];
        }
        [cb commit];
        [cb waitUntilCompleted];
        CHECK(cb.status == MTLCommandBufferStatusCompleted && *(uint32_t *)wrong.contents == 0);
        puts("plain-textures: passed");
    }
    return 0;
}
OBJC
xcrun clang -fobjc-arc -Wall -Werror -framework Foundation -framework Metal -I"$root/tools/metal/bridge" "$tmp/check.m" -o "$tmp/check"
"$tmp/check"
