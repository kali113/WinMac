#!/bin/sh
# The steps after MetalFX's temporal scaler (tools/metal/bridge/mfx-calm.h) on the GPU, with made-up pictures:
# - a spot that blinks is held, one that grows brighter step by step is not;
# - strong blinking at a strong edge is held only with WINMAC_METALFX_CALM_EDGES;
# - the slanted outline of what moves loses its steps (WINMAC_METALFX_RIM), one that stands still stays as it was;
# - a wall that comes free behind a head trembles less (WINMAC_METALFX_UNCOVERED), and the head leaves no trail on it.
set -eu
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
TMP=$(mktemp -d "${TMPDIR:-/tmp}/mfx-calm.XXXXXX")
trap 'rm -rf "$TMP"' EXIT
cat > "$TMP/test.m" <<'OBJC'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <assert.h>
#include <math.h>
typedef uint64_t u64;
static id<MTLDevice> device;
static int mfx_ensure_private_tex(__strong id<MTLTexture> *t, u64 *w, u64 *h, u64 *f, u64 *u, NSUInteger tw, NSUInteger th,
                                  MTLPixelFormat pf, MTLTextureUsage us, NSMutableArray *r)
{
    (void)w; (void)h; (void)f; (void)u; (void)r;
    if (*t) return 1;
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:pf width:tw height:th mipmapped:NO];
    d.usage = us; d.storageMode = MTLStorageModePrivate;
    return (*t = [device newTextureWithDescriptor:d]) != nil;
}
#include "mfx-calm.h"
enum { IW = 96, IH = 60, W = 256, H = 160 }; // 2.67 times, as 864x540 to 2304x1440
static id<MTLCommandQueue> q;
static id<MTLTexture> tex(MTLPixelFormat f, int w, int h)
{
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:f width:w height:h mipmapped:NO];
    d.usage = MTLTextureUsageShaderRead | (f == MTLPixelFormatDepth32Float ? 0 : MTLTextureUsageShaderWrite);
    d.storageMode = MTLStorageModePrivate;
    return [device newTextureWithDescriptor:d];
}
static void put(id<MTLCommandBuffer> cb, id<MTLTexture> t, const void *p, size_t px)
{
    id<MTLBuffer> b = [device newBufferWithBytes:p length:t.width * t.height * px options:MTLResourceStorageModeShared];
    id<MTLBlitCommandEncoder> e = [cb blitCommandEncoder];
    [e copyFromBuffer:b sourceOffset:0 sourceBytesPerRow:t.width * px sourceBytesPerImage:t.width * t.height * px
           sourceSize:MTLSizeMake(t.width, t.height, 1) toTexture:t destinationSlice:0 destinationLevel:0 destinationOrigin:MTLOriginMake(0, 0, 0)];
    [e endEncoding];
}
static __fp16 pic[H][W][4], shown[H][W][4], mv[IH][IW][2];
static float z[IH][IW];
// One frame: search, hold and, for `rim` >= 0, the finish. `shown` is what comes out.
static float soft, uncovered;
static void frame(int fresh, uint32_t edges, float rim, float sharp)
{
    @autoreleasepool {
        static id<MTLTexture> cur, dep, mot, out;
        if (!cur) { cur = tex(MTLPixelFormatRGBA16Float, W, H); dep = tex(MTLPixelFormatDepth32Float, IW, IH);
                    mot = tex(MTLPixelFormatRG16Float, IW, IH); out = tex(MTLPixelFormatRGBA16Float, W, H); }
        struct mfx_calm_tex t; int f = fresh;
        assert(mfx_calm_textures(W, H, nil, &t, &f));
        struct mfx_calm_args a = { { W, H }, { IW, IH }, { 1, 1 }, 0.8f, 0.85f, (uint32_t)f, edges, uncovered };
        id<MTLCommandBuffer> cb = [q commandBuffer];
        put(cb, cur, pic, 8); put(cb, dep, z, 4); put(cb, mot, mv, 4);
        id<MTLTexture> use[3][9] = { { cur, dep, mot, t.state, t.state_dst, t.guide, t.rim, t.guide_was, t.rim_was }, { cur, t.guide, t.hist, t.dst }, { t.dst, out, t.rim } };
        struct { uint32_t w, h; float sharpness, rim, soft, uncovered; } fa = { W, H, sharp, rim, soft, uncovered };
        for (int k = 0; k < 3; k++) {
            id<MTLComputeCommandEncoder> e = [cb computeCommandEncoder];
            id<MTLComputePipelineState> p = mfx_calm_pipeline(k == 2 ? 3 : k);
            assert(p);
            [e setComputePipelineState:p];
            for (int i = 0; i < 9; i++) if (use[k][i]) [e setTexture:use[k][i] atIndex:(NSUInteger)i];
            if (k == 2) [e setBytes:&fa length:sizeof fa atIndex:0]; else [e setBytes:&a length:sizeof a atIndex:0];
            [e dispatchThreadgroups:MTLSizeMake((k ? W : t.guide.width) / 8 + 1, (k ? H : t.guide.height) / 8 + 1, 1) threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
            [e endEncoding];
        }
        id<MTLBuffer> back = [device newBufferWithLength:sizeof shown options:MTLResourceStorageModeShared];
        id<MTLBlitCommandEncoder> e = [cb blitCommandEncoder];
        [e copyFromTexture:out sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0, 0, 0) sourceSize:MTLSizeMake(W, H, 1)
                  toBuffer:back destinationOffset:0 destinationBytesPerRow:W * 8 destinationBytesPerImage:sizeof shown];
        [e endEncoding]; [cb commit]; [cb waitUntilCompleted];
        assert(cb.status == MTLCommandBufferStatusCompleted);
        memcpy(shown, back.contents, sizeof shown);
    }
}
static void fill(int x0, int x1, float v) { for (int y = 0; y < H; y++) for (int x = x0; x < x1; x++) for (int c = 0; c < 4; c++) pic[y][x][c] = c == 3 ? 1 : v; }
// How far the middle of the picture swings from frame to frame once the sums have settled, for a bar three pixels wide that
// is `a` and `b` in turn before `ground`.
static float swing(float ground, float a, float b, uint32_t edges)
{
    float last = 0, sum = 0;
    for (int f = 0; f < 60; f++) {
        fill(0, W, ground); fill(127, 130, f & 1 ? a : b);
        frame(f == 0, edges, 0, 0);
        float v = shown[80][128][0];
        if (f >= 40) sum += fabsf(v - last);
        last = v;
    }
    return sum / 20;
}
// Pixels between dark and bright along a slanted edge that is drawn in steps of a rendered pixel, `apart` pixels a frame
// against its background; and the largest change away from the edge.
static int between(float apart, float rim, float *away)
{
    for (int y = 0; y < IH; y++) for (int x = 0; x < IW; x++) { int on = x < 30 + y / 2; z[y][x] = on ? 0.05f : 0.002f; mv[y][x][0] = on ? -apart : 0; mv[y][x][1] = 0; }
    for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) for (int c = 0; c < 4; c++) pic[y][x][c] = c == 3 ? 1 : (x * IW / W < 30 + (y * IH / H) / 2) ? 0.05f : 0.6f;
    frame(1, 0, rim, 0);
    int n = 0; *away = 0;
    for (int y = 16; y < H - 16; y++) for (int x = 0; x < W; x++) {
        float v = shown[y][x][0], d = x * IW / (float)W - (30 + (y * IH / H) / 2);
        if (v > 0.1f && v < 0.5f) n++;
        if (fabsf(d) > 6) *away = fmaxf(*away, fabsf(v - (float)pic[y][x][0]));
    }
    return n;
}
// A head passes a wall, 8 pixels a frame; with `turns` it stands and the wall goes by. What it leaves free is noisy, less so from
// frame to frame, as the scaler and the title's filters give it (`noise` at first). The wall has a pattern of its own.
struct seen { float trembles, mean, off; }; // the wall 2 to 12 frames after it came free: change from frame to frame, brightness, distance from the wall as it is
static float wall(int x, int y) { return 0.3f + 0.06f * (((x >> 1) + (y >> 1)) & 1) - 0.03f; }
static struct seen behind(float on, float noise, int turns, float *far)
{
    enum { HEAD = 40, SPEED = 8, FRAMES = 24 };
    static float last[H][W];
    static __fp16 plain[2][H][W];
    struct seen r = { 0, 0, 0 };
    int n = 0;
    uncovered = on; soft = 1; *far = 0;
    for (int f = 0; f < FRAMES; f++) {
        int left = turns ? 120 : 8 + f * SPEED, went = turns ? -f * SPEED : 0; // it goes to the left, so it comes free on the left there too
        for (int y = 0; y < IH; y++) for (int x = 0; x < IW; x++) {
            int in = (x + 0.5f) * W / IW >= left && (x + 0.5f) * W / IW < left + HEAD && y > 12;
            z[y][x] = in ? 0.05f : 0.002f; mv[y][x][0] = (turns ? !in : in) ? (turns ? 1 : -1) * SPEED * (float)IW / W : 0; mv[y][x][1] = 0;
        }
        int from = turns ? 0 : 8;
        for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) {
            int in = x >= left && x < left + HEAD && y > 34, age = y > 34 && x < left && x >= from ? (left - x - 1) / SPEED : 99;
            uint32_t h = (uint32_t)((x * 3 / 8) * 73856093 ^ (y * 3 / 8) * 19349663 ^ f * 83492791); h = (h ^ (h >> 13)) * 1274126177u;
            float v = in ? 0.05f : wall(x - went + 512, y) + ((h >> 16 & 255) / 255.0f - 0.5f) * noise * expf(-age / 6.0f);
            for (int c = 0; c < 4; c++) pic[y][x][c] = c == 3 ? 1 : v;
        }
        frame(f == 0, 1, 1, 1);
        for (int y = 48; y < H - 8; y++) for (int x = from + 8; x < left; x++) {
            int age = (left - x - 1) / SPEED;
            if (f < 14 && turns) continue; // long enough for every age
            if (age >= 2 && age <= 12) {
                int from_x = turns ? x + SPEED : x;
                r.trembles += fabsf(shown[y][x][0] - last[y][from_x]); r.mean += shown[y][x][0]; r.off += fabsf(shown[y][x][0] - wall(x - went + 512, y)); n++;
            }
        }
        for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) last[y][x] = shown[y][x][0];
    }
    // Not where the wall comes in at the screen's edge: that is new as well.
    for (int y = 0; y < 24; y++) for (int x = 0; x < W - (turns ? 14 * SPEED : 0); x++) { if (on > 0) *far = fmaxf(*far, fabsf(shown[y][x][0] - (float)plain[turns][y][x])); else plain[turns][y][x] = shown[y][x][0]; }
    uncovered = soft = 0;
    r.trembles /= n; r.mean /= n; r.off /= n;
    return r;
}
int main(void)
{
    device = MTLCreateSystemDefaultDevice(); q = [device newCommandQueue];
    for (int y = 0; y < IH; y++) for (int x = 0; x < IW; x++) z[y][x] = 0.01f;
    float weak = swing(0.5f, 0.45f, 0.55f, 0);
    printf("blinks by 0.10: shown %.3f\n", weak); assert(weak < 0.06f);
    float strong = swing(6.0f, 1.0f, 4.0f, 0), held = swing(6.0f, 1.0f, 4.0f, 1);
    printf("blinks by 3 before a bright ground: shown %.2f, with CALM_EDGES %.2f\n", strong, held); assert(strong > 2.7f && held < 2.1f);
    float worst = 0;
    for (int f = 0; f < 60; f++) { float v = 0.2f * powf(1.03f, f); fill(0, W, v); frame(f == 0, 1, 0, 0); worst = fmaxf(worst, fabsf(shown[80][128][0] / v - 1)); }
    printf("grows brighter by 3 %% a frame: off by %.1f %% at most\n", 100 * worst); assert(worst < 0.01f);
    float away, a2, a3;
    int off = between(4, 0, &away), on = between(4, 1, &a2), still = between(0, 1, &a3);
    printf("slanted outline: %d pixels between dark and bright before, %d smoothed, %d where it stands still; elsewhere off by %.4f\n", off, on, still, fmaxf(away, fmaxf(a2, a3)));
    assert(off == 0 && on > 150 && still == 0 && away < 0.01f && a2 < 0.01f && a3 < 0.01f);
    // Light that wanders over a wall that stands still, in the noise of single frames: rough as it is, softer with SOFT_LIGHT; a
    // still pattern of the same strength keeps every pixel.
    float rough[2] = { 0, 0 }, kept = 0;
    for (int y = 0; y < IH; y++) for (int x = 0; x < IW; x++) { z[y][x] = 0.01f; mv[y][x][0] = 0; }
    for (int k = 0; k < 4; k++) {
        soft = k & 1;
        for (int f = 0; f < 24; f++) {
            for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) {
                uint32_t h = (uint32_t)((x * 3 / 8) * 73856093 ^ (y * 3 / 8) * 19349663 ^ (k < 2 ? f : 0) * 83492791); h = (h ^ (h >> 13)) * 1274126177u; float n = (h >> 16 & 255) / 255.0f;
                float share = 0.5f + 0.5f * sinf(x * 0.05f - (k < 2 ? f : 0) * 0.5f);
                for (int c = 0; c < 4; c++) pic[y][x][c] = c == 3 ? 1 : n < share ? 1.0f : 0.2f;
            }
            frame(f == 0, 0, 1, 0);
        }
        if (k < 2) { for (int y = 20; y < H - 20; y++) for (int x = 20; x < W - 20; x++) rough[k] += fabsf(shown[y][x][0] - shown[y][x + 3][0]) / ((H - 40) * (W - 40)); }
        else if (k == 3) for (int y = 20; y < H - 20; y++) for (int x = 20; x < W - 20; x++) kept = fmaxf(kept, fabsf(shown[y][x][0] - (float)pic[y][x][0]));
    }
    soft = 0;
    printf("light that wanders: rough by %.3f, softened %.3f; the same standing still off by %.4f\n", rough[0], rough[1], kept);
    assert(rough[1] < 0.75f * rough[0] && kept < 0.02f);
    for (int turns = 0; turns < 2; turns++) {
        float far, clean_far;
        struct seen bare = behind(0, 0.2f, turns, &far), calmed = behind(1, 0.2f, turns, &far), clean = behind(0, 0, turns, &clean_far), kept = behind(1, 0, turns, &clean_far);
        printf("a noisy wall behind a head, %s: trembles by %.4f, calmed %.4f; brightness %.3f and %.3f; away from the wall by %.4f and %.4f; elsewhere off by %.4f\n",
               turns ? "the camera turns" : "the head moves", bare.trembles, calmed.trembles, bare.mean, calmed.mean, bare.off, calmed.off, far);
        printf("   a clean one: away from the wall by %.4f, with UNCOVERED %.4f; elsewhere off by %.4f\n", clean.off, kept.off, clean_far);
        assert(calmed.trembles < 0.6f * bare.trembles && calmed.off < 0.9f * bare.off && fabsf(calmed.mean - 0.3f) < 0.01f && far == 0);
        assert(kept.off < clean.off + 0.004f && clean_far == 0);
    }
    puts("mfx-calm: PASS");
    return 0;
}
OBJC
/usr/bin/clang -mmacosx-version-min=14.0 -O1 -fobjc-arc -Wall -Wno-unused-function -iquote "$ROOT/tools/metal/bridge" "$TMP/test.m" \
    -framework Foundation -framework Metal -o "$TMP/test"
WINMAC_METALFX_RIM=1 WINMAC_METALFX_UNCOVERED=1 "$TMP/test"
