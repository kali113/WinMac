#!/bin/sh
# WINMAC_METAL_AMBIENT_SMOOTH (tools/metal/bridge/ambient-source.h): a box 0.3 m above a road, as a car stands on it. The shade in
# front of it has far less grain with the smoothing in a single frame, is as dark on the whole, and the open road stays as it was.
set -eu
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
TMP=$(mktemp -d "${TMPDIR:-/tmp}/ambient-smooth.XXXXXX")
trap 'rm -rf "$TMP"' EXIT
cat > "$TMP/test.m" <<'OBJC'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <assert.h>
#include <math.h>
#include "ambient-source.h"
enum { W = 864, H = 540, CELLS = 2304, FLOOR_AT = 2 * CELLS + 1 };
static float z[H][W], shown[2][H][W]; static uint32_t px[H][W];
static float level(uint32_t v) { return ((v >> 9) & 511) * exp2f((float)(v >> 27) - 24); }
// The grain: how far a point lies from the mean of the 3x3 around it, over the shaded part of the road.
static void grain(float (*v)[W], double *g, double *mean, int *n)
{
    *g = *mean = 0; *n = 0;
    for (int y = 320; y < 420; y++) for (int x = 300; x < 560; x++) {
        if (z[y][x] < 6.5f && fabsf(z[y][x] - 6) < 1e-4f) continue;
        float m = 0; for (int b = -1; b < 2; b++) for (int a = -1; a < 2; a++) m += v[y + b][x + a] / 9;
        if (m > 0.97f) continue;
        *g += fabsf(v[y][x] - m); *mean += m; ++*n;
    }
    *g /= *n; *mean /= *n;
}
int main(void) { @autoreleasepool {
    id<MTLDevice> d = MTLCreateSystemDefaultDevice(); id<MTLCommandQueue> q = [d newCommandQueue]; NSError *e = nil;
    id<MTLComputePipelineState> raise[2], open = nil, small = nil;
    for (int k = 0; k < 2; k++) {
        MTLCompileOptions *co = [MTLCompileOptions new]; co.mathMode = MTLMathModeSafe;
        co.preprocessorMacros = @{ @"AMBIENT_SHADE": @1, @"AMBIENT_RECIP": @1, @"AMBIENT_SMOOTH": @(k), @"AMBIENT_DEPTH_CACHE": @0, @"AMBIENT_UNROLL": @0, @"AMBIENT_UNROLL_AO": @0, @"AMBIENT_OCCLUSION_UNROLL": @0 };
        id<MTLLibrary> l = [d newLibraryWithSource:@(AMBIENT_SOURCE) options:co error:&e];
        if (!l) { NSLog(@"%@", e); return 1; }
        raise[k] = [d newComputePipelineStateWithFunction:[l newFunctionWithName:@"ambient_raise"] error:&e];
        if (k) { open = [d newComputePipelineStateWithFunction:[l newFunctionWithName:@"ambient_open"] error:&e]; small = [d newComputePipelineStateWithFunction:[l newFunctionWithName:@"ambient_small"] error:&e]; }
    }
    assert(raise[0] && raise[1] && open && small);
    const float near = 0.1f, tan_y = 0.45f;
    for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) {
        float dx = ((x + 0.5f) / W * 2 - 1) * tan_y * W / H, dy = -((y + 0.5f) / H * 2 - 1) * tan_y, far = dy < 0 ? 1.5f / -dy : 1000;
        if (fabsf(dx * 6) < 1 && dy * 6 > -1.2f && dy * 6 < 0.3f && far > 6) far = 6;
        z[y][x] = far;
    }
    static float raw[H][W]; for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) raw[y][x] = near / z[y][x];
    id<MTLTexture> (^tex)(MTLPixelFormat) = ^(MTLPixelFormat f) { MTLTextureDescriptor *t = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:f width:W height:H mipmapped:NO]; t.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite; t.storageMode = MTLStorageModeShared; return [d newTextureWithDescriptor:t]; };
    id<MTLTexture> depth = tex(MTLPixelFormatR32Float), light = tex(MTLPixelFormatR32Uint), opened = tex(MTLPixelFormatRG16Float), every2;
    { MTLTextureDescriptor *t = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatR16Float width:(W + 1) / 2 height:(H + 1) / 2 mipmapped:NO]; t.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite; t.storageMode = MTLStorageModePrivate; every2 = [d newTextureWithDescriptor:t]; }
    [depth replaceRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0 withBytes:raw bytesPerRow:W * 4];
    id<MTLBuffer> cells = [d newBufferWithLength:(2 * CELLS + 2 + 288) * 16 options:0], points = [d newBufferWithLength:160 * 90 * 48 options:0];
    float *c = cells.contents; for (int i = 0; i < 3; i++) c[FLOOR_AT * 4 + i] = 1;
    float s[30] = { 0, 1, 0.6f, near, tan_y }; s[6] = 1000; uint32_t *u = (uint32_t *)s; u[7] = W; u[8] = H; u[29] = 5;
    double ms[2] = { 1e9, 1e9 };
    for (int r = 0; r < 24; r++) for (int k = 0; k < 2; k++) {
        memset(px, 0, sizeof px); [light replaceRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0 withBytes:px bytesPerRow:W * 4];
        id<MTLCommandBuffer> cb = [q commandBuffer];
        for (int pass = k ? -1 : 1; pass < 2; pass++) {
            id<MTLComputeCommandEncoder> en = [cb computeCommandEncoder]; [en setComputePipelineState:pass < 0 ? small : pass ? raise[k] : open];
            [en setBuffer:cells offset:0 atIndex:0]; [en setBuffer:points offset:0 atIndex:1]; [en setBytes:s length:sizeof s atIndex:2];
            [en setTexture:light atIndex:0]; [en setTexture:depth atIndex:1]; [en setTexture:opened atIndex:3]; [en setTexture:every2 atIndex:4];
            [en dispatchThreadgroups:MTLSizeMake((W + 7) / 8, (H + 7) / 8, 1) threadsPerThreadgroup:MTLSizeMake(8, 8, 1)]; [en endEncoding];
        }
        [cb commit]; [cb waitUntilCompleted]; assert(cb.status == MTLCommandBufferStatusCompleted); ms[k] = fmin(ms[k], 1000 * (cb.GPUEndTime - cb.GPUStartTime));
        [light getBytes:px bytesPerRow:W * 4 fromRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0];
        for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) shown[k][y][x] = level(px[y][x]);
    }
    double g[2], m[2]; int n[2]; for (int k = 0; k < 2; k++) grain(shown[k], &g[k], &m[k], &n[k]);
    float off = 0; for (int y = 500; y < H; y++) for (int x = 0; x < W; x++) off = fmaxf(off, fabsf(shown[1][y][x] - shown[0][y][x]));
    printf("grain in the shade %.4f, smoothed %.4f (%d and %d points); mean %.3f and %.3f; open road off by %.4f; %.3f and %.3f ms\n", g[0], g[1], n[0], n[1], m[0], m[1], off, ms[0], ms[1]);
    assert(g[1] < 0.35 * g[0] && fabs(m[1] - m[0]) < 0.03 && off < 0.01);
    if (getenv("OUT")) for (int k = 0; k < 2; k++) { NSString *f = [NSString stringWithFormat:@"%s-%d.pgm", getenv("OUT"), k]; FILE *o = fopen(f.UTF8String, "wb"); fprintf(o, "P5 %d %d 255\n", W, H); for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) fputc((int)(255 * fminf(shown[k][y][x], 1)), o); fclose(o); }
    puts("ambient-smooth: PASS"); return 0;
} }
OBJC
/usr/bin/clang -mmacosx-version-min=15.0 -O1 -fobjc-arc -iquote "$ROOT/tools/metal/bridge" "$TMP/test.m" -framework Foundation -framework Metal -o "$TMP/test"
"$TMP/test"
