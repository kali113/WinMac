// Runs the bridge's K_SYNC_DEPTH commands on a Metal 3 command buffer and compares every texel
// (tools/macos/tests/twin-join-metal.sh, which cuts bridge-programs.h and bridge-case.h out of the bridge).
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <math.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef uint64_t u64;
#define OBJ(handle) ((__bridge id)(void *)(uintptr_t)(handle))
static id<MTLDevice> device;
static id<MTLCommandQueue> queue;
static NSMutableArray *kept; // the views the command words name
// The bridge's residency set (Metal 4's) is no part of this.
static void make_resident(id<MTLResource> r) { (void)r; }
static void defer_unresident(id<MTLResource> r) { (void)r; }

#include "bridge-programs.h"
#include "twin-join.h"

enum { K_SYNC_DEPTH = 23 };
enum { W = 260, H = 250, SLICES = 4, LEVELS = 2, MOST = 256 };

static int failures;
#define CHECK(ok, ...) do { if (!(ok)) { failures++; printf("FAIL: " __VA_ARGS__); printf("\n"); } } while (0)

static u64 words[MOST * 6], n_words;
static void command(u64 mode, id<MTLTexture> from, id<MTLTexture> to, u64 w, u64 h)
{
    if (n_words + 6 > MOST * 6) abort();
    [kept addObject:from];
    [kept addObject:to];
    u64 c[6] = { K_SYNC_DEPTH | 6ull << 16, mode, (u64)(uintptr_t)(__bridge void *)from, (u64)(uintptr_t)(__bridge void *)to, w, h };
    memcpy(words + n_words, c, sizeof c);
    n_words += 6;
}

struct stream { const u64 *stream; u64 words; };

// The submission's loop with what K_SYNC_DEPTH needs of it: one encoder at a time, untracked resources, a fence
// from each encoder to the next.
static int run_words(id<MTLCommandBuffer> commands, id<MTLFence> fence, const struct stream *a)
{
    const u64 *w = a->stream;
    __strong id<MTLComputeCommandEncoder> compute = nil;
    __strong id<MTLBlitCommandEncoder> blit = nil;
    NSMutableDictionary *enc_notes = nil;
    NSMutableString *enc_note = nil;
    NSMutableArray *cb_retain = nil;
    int compute_dirty = 0, ok = 1;
    u64 cur_cpipe = 0;
#define END_COMPUTE if (compute) { [compute updateFence:fence]; [compute endEncoding]; compute = nil; }
#define END_BLIT if (blit) { [blit updateFence:fence]; [blit endEncoding]; blit = nil; }
#define COMPUTE if (!compute) { END_BLIT \
        compute = [commands computeCommandEncoderWithDispatchType:MTLDispatchTypeConcurrent]; [compute waitForFence:fence]; }
#define BLIT if (!blit) { END_COMPUTE blit = [commands blitCommandEncoder]; [blit waitForFence:fence]; }
#define RESET_COMPUTE_CACHE() do { cur_cpipe = 0; (void)cur_cpipe; } while (0)
    for (u64 at = 0; ok && at < a->words;) {
        u64 kind = w[at] & 0xffff, len = w[at] >> 16;
        const u64 *o = w + at + 1;
        switch (kind) {
#include "bridge-case.h"
            default: ok = 0;
        }
        at += len;
    }
    END_COMPUTE
    END_BLIT
    if (cb_retain) {
        NSMutableArray *hold = cb_retain;
        [commands addCompletedHandler:^(id<MTLCommandBuffer> done) { (void)done; [hold removeAllObjects]; }];
    }
    return ok;
}

static id<MTLTexture> texture(MTLPixelFormat format, int depth)
{
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:format width:W height:H mipmapped:NO];
    d.textureType = MTLTextureType2DArray;
    d.arrayLength = SLICES;
    d.mipmapLevelCount = LEVELS;
    d.storageMode = MTLStorageModePrivate;
    d.hazardTrackingMode = MTLHazardTrackingModeUntracked;
    d.usage = MTLTextureUsageShaderRead | MTLTextureUsagePixelFormatView
            | (depth ? MTLTextureUsageRenderTarget : MTLTextureUsageShaderWrite);
    id<MTLTexture> t = [device newTextureWithDescriptor:d];
    if (!t) { printf("FAIL: no texture of format %lu\n", (unsigned long)format); exit(1); }
    return t;
}

static id<MTLTexture> view(id<MTLTexture> t, MTLPixelFormat format, u64 level, u64 slice)
{
    id<MTLTexture> v = [t newTextureViewWithPixelFormat:format textureType:MTLTextureType2D
                                                 levels:NSMakeRange(level, 1) slices:NSMakeRange(slice, 1)];
    if (!v) { printf("FAIL: no view of format %lu\n", (unsigned long)format); exit(1); }
    return v;
}

static u64 width(u64 level) { return W >> level; }
static u64 height(u64 level) { return H >> level; }

// All of a plane, tightly packed but for the rows, in a buffer the processor reads: `texel` bytes a texel.
struct plane { __strong id<MTLBuffer> buffer; u64 texel; };
static u64 row_bytes(const struct plane *p) { return (W * p->texel + 255) & ~255ull; }
static u64 place(const struct plane *p, u64 level, u64 slice) { return (slice * LEVELS + level) * row_bytes(p) * H; }
static struct plane plane(u64 texel)
{
    struct plane p = { nil, texel };
    p.buffer = [device newBufferWithLength:row_bytes(&p) * H * SLICES * LEVELS options:MTLResourceStorageModeShared];
    memset(p.buffer.contents, 0xee, p.buffer.length);
    return p;
}
static uint8_t *texel_at(const struct plane *p, u64 level, u64 slice, u64 x, u64 y)
{
    return (uint8_t *)p->buffer.contents + place(p, level, slice) + y * row_bytes(p) + x * p->texel;
}

static void move(id<MTLBlitCommandEncoder> blit, struct plane *p, id<MTLTexture> t, MTLBlitOption option, int up)
{
    for (u64 s = 0; s < SLICES; s++)
        for (u64 l = 0; l < LEVELS; l++) {
            MTLSize size = MTLSizeMake(width(l), height(l), 1);
            if (up)
                [blit copyFromBuffer:p->buffer sourceOffset:place(p, l, s) sourceBytesPerRow:row_bytes(p)
                    sourceBytesPerImage:row_bytes(p) * H sourceSize:size toTexture:t destinationSlice:s destinationLevel:l
                    destinationOrigin:MTLOriginMake(0, 0, 0) options:option];
            else
                [blit copyFromTexture:t sourceSlice:s sourceLevel:l sourceOrigin:MTLOriginMake(0, 0, 0) sourceSize:size
                    toBuffer:p->buffer destinationOffset:place(p, l, s) destinationBytesPerRow:row_bytes(p)
                    destinationBytesPerImage:row_bytes(p) * H options:option];
        }
}

// Different at every texel, slice, level and `salt`.
static uint32_t mixed(u64 salt, u64 l, u64 s, u64 x, u64 y)
{
    uint32_t v = (uint32_t)(x + y * 1021 + s * 1048583 + l * 16777259 + salt * 0x9e3779b1u);
    v ^= v >> 15; v *= 0x85ebca6bu; v ^= v >> 13; v *= 0xc2b2ae35u; v ^= v >> 16;
    return v;
}
static uint32_t depth_bits(uint32_t v)
{
    float f = (float)(v >> 8) / 16777216.0f;
    uint32_t bits;
    memcpy(&bits, &f, 4);
    return bits;
}
static uint32_t widened(uint32_t v)
{
    uint32_t scale = 0x37800080u, bits;
    float f;
    memcpy(&f, &scale, 4);
    f = (float)v * f;
    memcpy(&bits, &f, 4);
    return bits;
}

typedef uint32_t (^expected)(u64 l, u64 s, u64 x, u64 y);
static void fill(struct plane *p, expected e)
{
    for (u64 s = 0; s < SLICES; s++)
        for (u64 l = 0; l < LEVELS; l++)
            for (u64 y = 0; y < height(l); y++)
                for (u64 x = 0; x < width(l); x++) { uint32_t v = e(l, s, x, y); memcpy(texel_at(p, l, s, x, y), &v, p->texel); }
}
static u64 compared;
static void compare(const char *what, struct plane *p, expected e)
{
    u64 wrong = 0;
    for (u64 s = 0; s < SLICES; s++)
        for (u64 l = 0; l < LEVELS; l++)
            for (u64 y = 0; y < height(l); y++)
                for (u64 x = 0; x < width(l); x++) {
                    uint32_t v = 0, want = e(l, s, x, y);
                    memcpy(&v, texel_at(p, l, s, x, y), p->texel);
                    compared++;
                    if (v != want && !wrong++)
                        printf("  %s: slice %llu level %llu at %llu,%llu: %#x, not %#x\n", what, s, l, x, y, v, want);
                }
    CHECK(!wrong, "%s: %llu texels differ", what, wrong);
}

static void finish(id<MTLCommandBuffer> cb)
{
    [cb commit];
    [cb waitUntilCompleted];
    if (cb.status != MTLCommandBufferStatusCompleted) {
        printf("FAIL: the command buffer ended with %s\n", cb.error.localizedDescription.UTF8String ?: "no error");
        exit(1);
    }
}

static void both(u64 mode, id<MTLTexture> from, MTLPixelFormat from_as, id<MTLTexture> to, MTLPixelFormat to_as)
{
    for (u64 s = 0; s < SLICES; s++)
        for (u64 l = 0; l < LEVELS; l++) command(mode, view(from, from_as, l, s), view(to, to_as, l, s), width(l), height(l));
}

static void copies(void)
{
    const MTLPixelFormat r16 = MTLPixelFormatR16Uint, r32 = MTLPixelFormatR32Uint, r8 = MTLPixelFormatR8Uint;
    const MTLPixelFormat d16 = MTLPixelFormatDepth16Unorm, d32 = MTLPixelFormatDepth32Float,
                         ds = MTLPixelFormatDepth32Float_Stencil8, s8 = MTLPixelFormatX32_Stencil8;
    id<MTLTexture> twin16 = texture(r16, 0), twin32 = texture(r32, 0), twin8 = texture(r8, 0);
    id<MTLTexture> back16 = texture(r16, 0), wide16 = texture(r16, 0), back32 = texture(r32, 0), back8 = texture(r8, 0);
    id<MTLTexture> depth16 = texture(d16, 1), wide = texture(d32, 1), depth32 = texture(d32, 1), both32 = texture(ds, 1),
                   again16 = texture(d16, 1), again32 = texture(ds, 1);
    struct plane in16 = plane(2), in32 = plane(4), in8 = plane(1);

    // Each command, in the order the title's textures give them: a texture's levels and slices together, depth and
    // stencil by turns. What one copy makes the next group reads, so a wait too few shows.
    n_words = 0;
    both(0, twin16, r16, depth16, d16);
    both(0, twin16, r16, wide, d32);
    both(2, twin32, r32, depth32, d32);
    for (u64 s = 0; s < SLICES; s++)
        for (u64 l = 0; l < LEVELS; l++) {
            command(2, view(twin32, r32, l, s), view(both32, ds, l, s), width(l), height(l));
            command(4, view(twin8, r8, l, s), view(both32, s8, l, s), width(l), height(l));
        }
    both(1, depth16, d16, back16, r16);
    both(1, wide, d32, wide16, r16);
    for (u64 s = 0; s < SLICES; s++)
        for (u64 l = 0; l < LEVELS; l++) {
            command(3, view(both32, ds, l, s), view(back32, r32, l, s), width(l), height(l));
            command(5, view(both32, s8, l, s), view(back8, r8, l, s), width(l), height(l));
        }
    both(0, back16, r16, again16, d16);
    // The two kinds of copy into the scratch buffer in one group: a program widens, a blit copies.
    for (u64 s = 0; s < SLICES; s++)
        for (u64 l = 0; l < LEVELS; l++) {
            command(0, view(wide16, r16, l, s), view(wide, d32, l, s), width(l), height(l));
            command(2, view(back32, r32, l, s), view(again32, ds, l, s), width(l), height(l));
            command(4, view(back8, r8, l, s), view(again32, s8, l, s), width(l), height(l));
        }

    id<MTLFence> fence = [device newFence];
    for (u64 round = 0; round < 3; round++) {
        expected e16 = ^(u64 l, u64 s, u64 x, u64 y) { return mixed(round * 3, l, s, x, y) & 0xffff; };
        expected e32 = ^(u64 l, u64 s, u64 x, u64 y) { return depth_bits(mixed(round * 3 + 1, l, s, x, y)); };
        expected e8 = ^(u64 l, u64 s, u64 x, u64 y) { return mixed(round * 3 + 2, l, s, x, y) & 0xff; };
        expected ewide = ^(u64 l, u64 s, u64 x, u64 y) { return widened(e16(l, s, x, y)); };
        fill(&in16, e16); fill(&in32, e32); fill(&in8, e8);
        id<MTLCommandBuffer> cb = [queue commandBuffer];
        id<MTLBlitCommandEncoder> blit = [cb blitCommandEncoder];
        move(blit, &in16, twin16, MTLBlitOptionNone, 1);
        move(blit, &in32, twin32, MTLBlitOptionNone, 1);
        move(blit, &in8, twin8, MTLBlitOptionNone, 1);
        [blit updateFence:fence];
        [blit endEncoding];
        struct stream a = { words, n_words };
        CHECK(run_words(cb, fence, &a), "a command was refused");
        struct { const char *name; id<MTLTexture> t; MTLBlitOption option; u64 texel; expected e; } outs[] = {
            { "16 bits into 16-bit depth", depth16, MTLBlitOptionNone, 2, e16 },
            { "16-bit depth out", back16, MTLBlitOptionNone, 2, e16 },
            { "16 bits into 32-bit depth, there and back and there", wide, MTLBlitOptionNone, 4, ewide },
            { "32-bit depth out as 16 bits", wide16, MTLBlitOptionNone, 2, e16 },
            { "32 bits into 32-bit depth", depth32, MTLBlitOptionNone, 4, e32 },
            { "depth beside stencil", both32, MTLBlitOptionDepthFromDepthStencil, 4, e32 },
            { "stencil beside depth", both32, MTLBlitOptionStencilFromDepthStencil, 1, e8 },
            { "depth beside stencil out", back32, MTLBlitOptionNone, 4, e32 },
            { "stencil beside depth out", back8, MTLBlitOptionNone, 1, e8 },
            { "16-bit depth again", again16, MTLBlitOptionNone, 2, e16 },
            { "depth beside stencil again", again32, MTLBlitOptionDepthFromDepthStencil, 4, e32 },
            { "stencil beside depth again", again32, MTLBlitOptionStencilFromDepthStencil, 1, e8 },
        };
        enum { OUTS = sizeof outs / sizeof *outs };
        struct plane read[OUTS];
        blit = [cb blitCommandEncoder];
        [blit waitForFence:fence];
        for (int i = 0; i < OUTS; i++) { read[i] = plane(outs[i].texel); move(blit, &read[i], outs[i].t, outs[i].option, 0); }
        [blit updateFence:fence];
        [blit endEncoding];
        finish(cb);
        for (int i = 0; i < OUTS; i++) compare(outs[i].name, &read[i], outs[i].e);
    }
    u64 groups = atomic_load(&twin_join_runs), joined = atomic_load(&twin_join_copies), all = 3 * n_words / 6;
    if (twin_join_on()) CHECK(groups && joined * 10 >= all * 9, "only %llu of %llu copies were joined", joined, all);
    else CHECK(!groups && !joined, "copies were joined without the switch");
    printf("%llu copies, %llu of them in %llu groups, %llu waits saved, %llu texels right\n", all, joined, groups,
           atomic_load(&twin_join_saved), failures ? 0 : compared);
}

// Targets full of something else, then a pass that does not load them (`load`) and draws into every pixel, then one
// that loads them and draws into the left half.
static void drawn_whole(MTLLoadAction load)
{
    NSError *e = nil;
    id<MTLLibrary> l = [device newLibraryWithSource:@"#include <metal_stdlib>\nusing namespace metal;\n"
        "struct V { float4 at [[position]]; };\n"
        "vertex V all(uint i [[vertex_id]], constant float &z [[buffer(0)]]) { return { float4(i == 1 ? 3 : -1, i == 2 ? 3 : -1, z, 1) }; }\n"
        "fragment uint4 colour(V v [[stage_in]], constant uint &salt [[buffer(0)]]) { uint2 p = uint2(v.at.xy) & 255; return uint4(p.x, p.y, salt, p.x ^ p.y); }\n"
        options:nil error:&e];
    MTLRenderPipelineDescriptor *pd = [MTLRenderPipelineDescriptor new];
    pd.vertexFunction = [l newFunctionWithName:@"all"];
    pd.fragmentFunction = [l newFunctionWithName:@"colour"];
    pd.colorAttachments[0].pixelFormat = MTLPixelFormatRGBA8Uint;
    pd.depthAttachmentPixelFormat = MTLPixelFormatDepth32Float;
    id<MTLRenderPipelineState> pipeline = l ? [device newRenderPipelineStateWithDescriptor:pd error:&e] : nil;
    if (!pipeline) { printf("FAIL: %s\n", e.localizedDescription.UTF8String); exit(1); }
    MTLDepthStencilDescriptor *dd = [MTLDepthStencilDescriptor new];
    dd.depthCompareFunction = MTLCompareFunctionAlways;
    dd.depthWriteEnabled = YES;
    id<MTLDepthStencilState> always = [device newDepthStencilStateWithDescriptor:dd];
    id<MTLTexture> colour = texture(MTLPixelFormatRGBA8Uint, 1), depth = texture(MTLPixelFormatDepth32Float, 1);
    id<MTLFence> fence = [device newFence];
    id<MTLCommandBuffer> cb = [queue commandBuffer];
    for (int pass = 0; pass < 3; pass++)
        for (u64 s = 0; s < SLICES; s++)
            for (u64 level = 0; level < LEVELS; level++) {
                MTLRenderPassDescriptor *rd = [MTLRenderPassDescriptor renderPassDescriptor];
                MTLLoadAction action = pass == 0 ? MTLLoadActionClear : pass == 1 ? load : MTLLoadActionLoad;
                rd.colorAttachments[0].texture = colour;
                rd.colorAttachments[0].slice = s;
                rd.colorAttachments[0].level = level;
                rd.colorAttachments[0].loadAction = action;
                rd.colorAttachments[0].storeAction = MTLStoreActionStore;
                rd.colorAttachments[0].clearColor = MTLClearColorMake(201, 202, 203, 204);
                rd.depthAttachment.texture = depth;
                rd.depthAttachment.slice = s;
                rd.depthAttachment.level = level;
                rd.depthAttachment.loadAction = action;
                rd.depthAttachment.storeAction = MTLStoreActionStore;
                rd.depthAttachment.clearDepth = 0.875;
                id<MTLRenderCommandEncoder> r = [cb renderCommandEncoderWithDescriptor:rd];
                [r waitForFence:fence beforeStages:MTLRenderStageVertex | MTLRenderStageFragment];
                if (pass) {
                    float z = pass == 1 ? 0.25f + 0.0625f * s : 0.75f;
                    uint32_t salt = (uint32_t)(pass * 16 + s);
                    [r setRenderPipelineState:pipeline];
                    [r setDepthStencilState:always];
                    if (pass == 2) [r setScissorRect:(MTLScissorRect){ 0, 0, width(level) / 2, height(level) }];
                    [r setVertexBytes:&z length:sizeof z atIndex:0];
                    [r setFragmentBytes:&salt length:sizeof salt atIndex:0];
                    [r drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
                }
                [r updateFence:fence afterStages:MTLRenderStageFragment];
                [r endEncoding];
            }
    struct plane c = plane(4), d = plane(4);
    id<MTLBlitCommandEncoder> blit = [cb blitCommandEncoder];
    [blit waitForFence:fence];
    move(blit, &c, colour, MTLBlitOptionNone, 0);
    move(blit, &d, depth, MTLBlitOptionNone, 0);
    [blit endEncoding];
    finish(cb);
    const char *how = load == MTLLoadActionDontCare ? "not loaded" : "loaded";
    compare([NSString stringWithFormat:@"colour drawn whole, %s", how].UTF8String, &c, ^(u64 lv, u64 s, u64 x, u64 y) {
        uint32_t salt = (uint32_t)((x < width(lv) / 2 ? 32 : 16) + s);
        return (uint32_t)((x & 255) | (y & 255) << 8 | salt << 16 | ((x ^ y) & 255) << 24);
    });
    compare([NSString stringWithFormat:@"depth drawn whole, %s", how].UTF8String, &d, ^(u64 lv, u64 s, u64 x, u64 y) {
        float z = x < width(lv) / 2 ? 0.75f : 0.25f + 0.0625f * s;
        uint32_t bits;
        memcpy(&bits, &z, 4);
        return bits;
    });
}

int main(void)
{
    @autoreleasepool {
        device = MTLCreateSystemDefaultDevice();
        if (!device) { printf("skipped: no Metal device\n"); return 0; }
        queue = [device newCommandQueue];
        kept = [NSMutableArray new];
        printf("%s, %s\n", device.name.UTF8String, twin_join_on() ? "copies joined" : "copies one by one");
        copies();
        drawn_whole(MTLLoadActionLoad);
        drawn_whole(MTLLoadActionDontCare);
        printf("%s, %llu texels compared\n", failures ? "FAILED" : "passed", compared);
        return failures != 0;
    }
}
