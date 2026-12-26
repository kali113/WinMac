#!/bin/sh
# WINMAC_METALFX_FG_SETTLE: on by default and off on request, and its shaders compile in every Metal version Wine may
# hand out (native ARM64 Wine gets an older one than Rosetta's). Then the step itself, as the bridge encodes it, on made-up
# pictures: a box that moves stands halfway, what it uncovers and what it is about to cover is whole, and the HUD stays as it is.
# No Wine, no title files.
set -eu
cd "$(dirname "$0")/../../.."
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
mkdir -p "$root/tools/macos"
cp tools/macos/play-main-mac.sh "$root/tools/macos/"
printf '#!/bin/sh\nprintf "%%s\\n" "${WINMAC_METALFX_FG_SETTLE-unset}"\n' > "$root/tools/macos/winmac.sh"
chmod +x "$root/tools/macos/winmac.sh"
for want in 1 0 swap; do
    given=; [ "$want" = 1 ] || given=WINMAC_METALFX_FG_SETTLE=$want
    got=$(env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin WINMAC_GPU=metal RAYS=0 $given sh "$root/tools/macos/play-main-mac.sh" test.exe 2>/dev/null)
    [ "$got" = "$want" ] || { echo "WINMAC_METALFX_FG_SETTLE is $got, not $want" >&2; exit 1; }
done
{
    printf '#import <Foundation/Foundation.h>\n#import <Metal/Metal.h>\n#include <math.h>\n#include "%s"\nstatic NSString *projection(void)\n{\n' "$PWD/tools/metal/bridge/fg-settle-source.h"
    awk '/NSString \*code =/{on=1} on{print} on && /@"}\\n";$/{exit}' tools/metal/fg-projection/projected.h
    cat <<'TEST'
    return [code stringByAppendingString:FG_SETTLE_SOURCE];
}
// What stands around each drawn pixel in the map `mid` (kernel wmAround, before the step): `size` starts with its width and height.
static id<MTLBuffer> around_of(id<MTLDevice> d, id<MTLLibrary> lib, id<MTLBuffer> mid, const void *size)
{
    const uint32_t *n = size;
    id<MTLBuffer> to = [d newBufferWithLength:n[0] * n[1] * 8 options:0];
    id<MTLComputePipelineState> run = [d newComputePipelineStateWithFunction:[lib newFunctionWithName:@"wmAround"] error:nil];
    id<MTLCommandBuffer> cb = [[d newCommandQueue] commandBuffer];
    id<MTLComputeCommandEncoder> ce = [cb computeCommandEncoder];
    [ce setComputePipelineState:run];
    [ce setBuffer:mid offset:0 atIndex:0]; [ce setBytes:size length:48 atIndex:1]; [ce setBuffer:to offset:0 atIndex:3];
    [ce dispatchThreads:MTLSizeMake(n[0], n[1], 1) threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
    [ce endEncoding]; [cb commit]; [cb waitUntilCompleted];
    return to;
}
// A car that stays still in both pictures above a fast road, and the road's motion landing on its lower part, as that of
// something that passes close by the camera does: the car must still be there between them.
static int still_car(id<MTLDevice> d, id<MTLLibrary> lib)
{
    enum { W = 512, H = 320, EDGE = 256, FAST = 80, N = W * H };
    static uint8_t pic[N * 4], back[N * 4]; static float z[N], mv[N * 2];
    struct { uint32_t w, h, ow, oh; float sx, sy; uint32_t reverse, flags; float f, invF, aspect, pad; } a = { W, H, W, H, 1, 1, 1, 1, 500, 1 / 500.f, 1, 0 };
    id<MTLBuffer> mid = [d newBufferWithLength:N * 4 options:0], camera = [d newBufferWithLength:16 options:0], field = [d newBufferWithLength:N * 8 options:0];
    id<MTLBuffer> scene = [d newBufferWithLength:256 + (W / 8) * (H / 8) * 16 options:0];
    float *light = (float *)scene.contents + 64; // behind the scene check
    for (int i = 0; i < (W / 8) * (H / 8) * 4; i++) light[i] = i % 4 == 3 ? 1.0f : 0.3f;
    for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) {
        int i = y * W + x, car = y < EDGE, from = y + FAST / 2;
        pic[i * 4] = car ? 200 : 70; pic[i * 4 + 1] = car ? 40 : 70; pic[i * 4 + 2] = car ? 30 : 70; pic[i * 4 + 3] = 255;
        z[i] = 0.5f; mv[i * 2 + 1] = car ? 0 : -FAST;
        ((uint32_t *)mid.contents)[i] = from >= EDGE && from < H ? 1000u << 22 | (uint32_t)(from * W + x) : 900u << 22 | (uint32_t)i;
    }
    id<MTLTexture> t[8];
    for (int i = 0; i < 8; i++) {
        BOOL depth = i == 0 || i == 6, motion = i == 1 || i == 7;
        MTLTextureDescriptor *q = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:depth ? MTLPixelFormatR32Float : motion ? MTLPixelFormatRG32Float : MTLPixelFormatRGBA8Unorm width:W height:H mipmapped:NO];
        q.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
        t[i] = [d newTextureWithDescriptor:q];
        [t[i] replaceRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0 withBytes:depth ? (void *)z : motion ? (void *)mv : (void *)pic bytesPerRow:W * (motion ? 8 : 4)];
    }
    NSError *e = nil;
    id<MTLComputePipelineState> run = [d newComputePipelineStateWithFunction:[lib newFunctionWithName:@"wmSettle"] error:&e];
    if (!run) { fprintf(stderr, "wmSettle: %s\n", e.localizedDescription.UTF8String); return 1; }
    id<MTLCommandBuffer> cb = [[d newCommandQueue] commandBuffer];
    id<MTLComputeCommandEncoder> ce = [cb computeCommandEncoder];
    int32_t fl[4] = { W / 16, H / 16, 2, 0 };
    [ce setComputePipelineState:run];
    [ce setTextures:t withRange:NSMakeRange(0, 8)]; [ce setTexture:t[4] atIndex:8];
    [ce setBuffer:around_of(d, lib, mid, &a) offset:0 atIndex:0]; [ce setBytes:&a length:sizeof a atIndex:1]; [ce setBuffer:camera offset:0 atIndex:2];
    [ce setBuffer:field offset:0 atIndex:3]; [ce setBuffer:scene offset:0 atIndex:4]; [ce setBytes:fl length:sizeof fl atIndex:5];
    [ce dispatchThreads:MTLSizeMake(W, H, 1) threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
    [ce endEncoding]; [cb commit]; [cb waitUntilCompleted];
    if (cb.error) { fprintf(stderr, "wmSettle: %s\n", cb.error.localizedDescription.UTF8String); return 1; }
    [t[5] getBytes:back bytesPerRow:W * 4 fromRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0];
    int gone = 0;
    for (int y = 100; y < EDGE - 4; y++) for (int x = 40; x < W - 40; x++) gone += abs(back[(y * W + x) * 4] - 200) > 12;
    if (gone) fprintf(stderr, "the road shows through a car that stays still: %d pixels\n", gone);
    return gone != 0;
}
// One road in two pictures that darken towards their edges by a known amount: kernel dim must find out how much.
static int edges_dark(id<MTLDevice> d)
{
    enum { W = 1024, H = 640 };
    static uint8_t pic[2][W * H * 4]; static float mv[W * H * 2];
    const float A = -0.5f, B = -0.3f;
    for (int k = 0; k < 2; k++) for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) {
        float u = 2.0f * (x + 0.5f) / W - 1, w = 2.0f * (y + 0.5f) / H - 1, r = 0.5f * (u * u + w * w);
        int road = y + (k ? 90 : 0); // (it was 90 pixels further up)
        float l = (150 + 25 * sinf(x * 0.05f) * cosf(road * 0.04f)) * expf(A * r + B * r * r);
        for (int c = 0; c < 4; c++) pic[k][(y * W + x) * 4 + c] = c == 3 ? 255 : (uint8_t)(l + 0.5f);
        mv[(y * W + x) * 2 + 1] = -90;
    }
    id<MTLTexture> t[3];
    for (int i = 0; i < 3; i++) {
        MTLTextureDescriptor *q = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:i == 2 ? MTLPixelFormatRG32Float : MTLPixelFormatRGBA8Unorm width:W height:H mipmapped:NO];
        t[i] = [d newTextureWithDescriptor:q];
        [t[i] replaceRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0 withBytes:i == 2 ? (void *)mv : (void *)pic[i] bytesPerRow:W * (i == 2 ? 8 : 4)];
    }
    NSError *e = nil;
    id<MTLComputePipelineState> run = [d newComputePipelineStateWithFunction:[[d newLibraryWithSource:FG_FLOW_SOURCE options:nil error:nil] newFunctionWithName:@"dim"] error:&e];
    if (!run) { fprintf(stderr, "dim: %s\n", e.localizedDescription.UTF8String); return 1; }
    id<MTLBuffer> scene = [d newBufferWithLength:256 options:0];
    float one[2] = { 1, 1 };
    id<MTLCommandBuffer> cb = [[d newCommandQueue] commandBuffer];
    id<MTLComputeCommandEncoder> ce = [cb computeCommandEncoder];
    [ce setComputePipelineState:run]; [ce setTextures:t withRange:NSMakeRange(0, 3)]; [ce setBuffer:scene offset:0 atIndex:0]; [ce setBytes:one length:8 atIndex:1];
    [ce dispatchThreadgroups:MTLSizeMake(1, 1, 1) threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
    [ce endEncoding]; [cb commit]; [cb waitUntilCompleted];
    if (cb.error) { fprintf(stderr, "dim: %s\n", cb.error.localizedDescription.UTF8String); return 1; }
    const float *f = (const float *)scene.contents + 48;
    for (float r = 0; r <= 0.8f; r += 0.2f) {
        float off = f[0] * r + f[1] * r * r - (A * r + B * r * r);
        if (!(fabsf(off) < 0.03f)) { fprintf(stderr, "dim: %.3f %.3f, not %.3f %.3f\n", f[0], f[1], A, B); return 1; }
    }
    return 0;
}
// A car's shadow that stays where it is while the road runs under it, in PQ (HDR10), with the HUD in the picture: the made
// frame must not move it along with the road. Plain C but for the run, against the scene drawn at half time.
enum { SHW = 1024, SHH = 640, SHN = SHW * SHH };
static float shadow_pq(float nits) { float y = powf(nits / 10000, 0.1593017578125f); return powf((0.8359375f + 18.8515625f * y) / (1 + 18.6875f * y), 78.84375f); }
static float shadow_in(float at, float low, float high, float soft) { return fminf(1, fmaxf(0, fminf(at - low, high - at) / soft)); }
static const float shadow_top = SHH * 0.4f, shadow_f = 700; // (the horizon; pixels for a road 1 m down and 1 m away)
static int shadow_scene(float metres, uint8_t *pic, float *z, float *mv, float step)
{
    int inside = 0;
    for (int y = 0; y < SHH; y++) for (int x = 0; x < SHW; x++) {
        int i = y * SHW + x; float d = 0, vx = 0, vy = 0, nits = 220, dy = y + 0.5f - shadow_top;
        if (dy > 4) {
            float away = shadow_f / dy, side = (x + 0.5f - SHW / 2) * away / shadow_f, road = away + metres;
            float cover = shadow_in(side, -1.4f, 1.9f, 0.1f) * shadow_in(away, 2.6f, 6, 0.1f);
            float dirt = 1 + 0.06f * sinf(road * 9 + sinf(side * 5)) + 0.04f * sinf(side * 23 + road * 2), then = shadow_f / (away + step);
            nits = dirt * (160 - 115 * cover); inside += cover > 0;
            d = 0.1f / away; vx = (x + 0.5f - SHW / 2) * (then / dy - 1); vy = then - dy;
        }
        if (z) { z[i] = d; mv[i * 2] = vx; mv[i * 2 + 1] = vy; }
        for (int c = 0; c < 4; c++) pic[i * 4 + c] = c == 3 ? 255 : (uint8_t)(shadow_pq(nits) * 255 + 0.5f);
    }
    return inside;
}
static void shadow_land(const float *z, const float *mv, uint32_t *mid) // as wmProject does
{
    for (int i = 0; i < SHN; i++) {
        float fx = i % SHW + 0.5f + 0.5f * mv[i * 2], fy = i / SHW + 0.5f + 0.5f * mv[i * 2 + 1];
        if (fx < 0 || fy < 0 || fx >= SHW || fy >= SHH) continue;
        uint32_t bits; float near = fmaxf(z[i], 4.7e-10f); memcpy(&bits, &near, 4);
        uint32_t key = (1u + ((bits - 0x30000000u) >> 18)) << 22 | (uint32_t)i, *to = mid + (int)fy * SHW + (int)fx;
        if (*to < key) *to = key;
    }
}
static int shadow_wrong(const uint8_t *made, const uint8_t *truth)
{
    int wrong = 0;
    for (int i = 0; i < SHN; i++) wrong += abs(made[i * 4] - truth[i * 4]) > 12;
    return wrong;
}
static int shadow_check(float step, id<MTLDevice> d, id<MTLLibrary> lib)
{
    enum { W = SHW, H = SHH, N = SHN };
    static uint8_t pic[N * 4], old[N * 4], blank[N * 4], truth[N * 4], back[N * 4]; static float z[N], mv[N * 2];
    struct { uint32_t w, h, ow, oh; float sx, sy; uint32_t reverse, flags; float f, invF, aspect, pad; } a = { W, H, W, H, 1, 1, 1, 1, shadow_f, 1 / shadow_f, 1, 0 };
    id<MTLBuffer> mid = [d newBufferWithLength:N * 4 options:0], camera = [d newBufferWithLength:16 options:0], field = [d newBufferWithLength:N * 8 options:0];
    id<MTLBuffer> scene = [d newBufferWithLength:256 + (W / 8) * (H / 8) * 16 options:0];
    memset(mid.contents, 0, N * 4); memset(camera.contents, 0, 16); memset(scene.contents, 0, scene.length);
    shadow_scene(20, old, NULL, NULL, 0); shadow_scene(20 + step / 2, truth, NULL, NULL, 0);
    int inside = shadow_scene(20 + step, pic, z, mv, step);
    shadow_land(z, mv, (uint32_t *)mid.contents);
    id<MTLTexture> t[9];
    for (int i = 0; i < 9; i++) {
        BOOL depth = i == 0 || i == 6, motion = i == 1 || i == 7;
        MTLTextureDescriptor *q = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:depth ? MTLPixelFormatR32Float : motion ? MTLPixelFormatRG32Float : MTLPixelFormatRGBA8Unorm width:W height:H mipmapped:NO];
        q.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
        t[i] = [d newTextureWithDescriptor:q];
        [t[i] replaceRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0 withBytes:depth ? (void *)z : motion ? (void *)mv : i == 8 ? (void *)blank : i == 3 ? (void *)old : (void *)pic bytesPerRow:W * (motion ? 8 : 4)];
    }
    NSError *e = nil;
    id<MTLComputePipelineState> run = [d newComputePipelineStateWithFunction:[lib newFunctionWithName:@"wmSettle"] error:&e];
    id<MTLComputePipelineState> light = [d newComputePipelineStateWithFunction:[[d newLibraryWithSource:FG_FLOW_SOURCE options:nil error:&e] newFunctionWithName:@"light"] error:&e];
    if (!run || !light) { fprintf(stderr, "shadow: %s\n", e.localizedDescription.UTF8String); return 1; }
    id<MTLCommandBuffer> cb = [[d newCommandQueue] commandBuffer];
    id<MTLComputeCommandEncoder> ce = [cb computeCommandEncoder];
    [ce setComputePipelineState:light]; [ce setTexture:t[2] atIndex:0]; [ce setTexture:t[3] atIndex:1]; [ce setBuffer:scene offset:0 atIndex:0];
    [ce dispatchThreads:MTLSizeMake(W / 8, H / 8, 1) threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
    [ce endEncoding]; ce = [cb computeCommandEncoder];
    int32_t fl[4] = { W / 16, H / 16, 2, 32 }; // (WINMAC_METALFX_FG_SHADOWS=1)
    [ce setComputePipelineState:run]; [ce setTextures:t withRange:NSMakeRange(0, 9)];
    [ce setBuffer:around_of(d, lib, mid, &a) offset:0 atIndex:0]; [ce setBytes:&a length:sizeof a atIndex:1]; [ce setBuffer:camera offset:0 atIndex:2];
    [ce setBuffer:field offset:0 atIndex:3]; [ce setBuffer:scene offset:0 atIndex:4]; [ce setBytes:fl length:sizeof fl atIndex:5];
    [ce dispatchThreads:MTLSizeMake(W, H, 1) threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
    [ce endEncoding]; [cb commit]; [cb waitUntilCompleted];
    if (cb.error) { fprintf(stderr, "shadow: %s\n", cb.error.localizedDescription.UTF8String); return 1; }
    [t[5] getBytes:back bytesPerRow:W * 4 fromRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0];
    int wrong = shadow_wrong(back, truth);
    printf("shadow in HDR10, %.1f m a frame: %d of %d wrong\n", step, wrong, inside);
    return wrong > inside / 100;
}
// Read the inferred vectors instead of colour. A plane receding toward the horizon
// has a known midpoint even where it crosses the right or lower edge.
static int road_check(int step, id<MTLDevice> d, id<MTLLibrary> lib)
{
    enum { W = 1728, H = 972, N = W * H };
    static _Float16 back[N*4]; static uint8_t old[N*4], blank[N*4], pic[N * 4]; static float z[N], mv[N * 2];
    struct { uint32_t w, h, ow, oh; float sx, sy; uint32_t reverse, flags; float f, invF, aspect, pad; } a = { W, H, W, H, 1, 1, 1, 1, 500, 1 / 500.f, 1, 0 };
    id<MTLBuffer> mid = [d newBufferWithLength:N * 4 options:0], camera = [d newBufferWithLength:16 options:0], field = [d newBufferWithLength:N * 8 options:0];
    id<MTLBuffer> scene = [d newBufferWithLength:256 + (W / 8) * (((H + 7) / 8)) * 16 options:0];
    for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) {
        int i=y*W+x;
        float dy=fmaxf(y+.5f-H*.5f,0), d=step*.01f*dy/(.5f*H);
        float s=d/(1+d);
        float vx=-(x+.5f-W*.5f)*s, vy=-dy*s;
        mv[2*i]=vx;mv[2*i+1]=vy;
        int fx=(int)(x+.5f+.5f*vx),fy=(int)(y+.5f+.5f*vy);
        ((uint32_t*)mid.contents)[fy*W+fx]=(900u<<22)|(uint32_t)i;
    }
    id<MTLTexture> t[9];
    for (int i = 0; i < 9; i++) {
        BOOL depth = i == 0 || i == 6, motion = i == 1 || i == 7;
        MTLTextureDescriptor *q = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:i==5 ? MTLPixelFormatRGBA16Float : depth ? MTLPixelFormatR32Float : motion ? MTLPixelFormatRG32Float : MTLPixelFormatRGBA8Unorm width:W height:H mipmapped:NO];
        q.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
        t[i] = [d newTextureWithDescriptor:q];
        if(i!=5) [t[i] replaceRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0 withBytes:depth ? (void *)z : motion ? (void *)mv : i==8 ? (void *)blank : i==3 ? (void *)old : (void *)pic bytesPerRow:W * (motion ? 8 : 4)];
    }
    NSError *e = nil;
    id<MTLComputePipelineState> run = [d newComputePipelineStateWithFunction:[lib newFunctionWithName:@"wmSettle"] error:&e];
    if (!run) { fprintf(stderr, "wmSettle: %s\n", e.localizedDescription.UTF8String); return 1; }
    id<MTLCommandBuffer> cb = [[d newCommandQueue] commandBuffer];
    id<MTLComputeCommandEncoder> ce = [cb computeCommandEncoder];
    int32_t fl[4] = { W / 16, H / 16, 2, 16 };

    [ce setComputePipelineState:run];
    [ce setTextures:t withRange:NSMakeRange(0, 9)];
    [ce setBuffer:around_of(d, lib, mid, &a) offset:0 atIndex:0]; [ce setBytes:&a length:sizeof a atIndex:1]; [ce setBuffer:camera offset:0 atIndex:2];
    [ce setBuffer:field offset:0 atIndex:3]; [ce setBuffer:scene offset:0 atIndex:4]; [ce setBytes:fl length:sizeof fl atIndex:5];
    [ce dispatchThreads:MTLSizeMake(W, H, 1) threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
    [ce endEncoding]; [cb commit]; [cb waitUntilCompleted];
    if (cb.error) { fprintf(stderr, "wmSettle: %s\n", cb.error.localizedDescription.UTF8String); return 1; }
    [t[5] getBytes:back bytesPerRow:W * 8 fromRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0];
    int n=0, bad=0;float largest=0,err=0;
    for(int y=H*3/4;y<H-1;y++)for(int x=W*3/5;x<W-1;x++){
        int pos=y*W+x;
        for(int off=1;off<=W;off+=W-1){
            float v=hypotf(back[4*pos]-back[4*(pos+off)],back[4*pos+1]-back[4*(pos+off)+1]);
            largest=fmaxf(largest,v);bad+=v>10;
        }
        float dy=y+.5f-H*.5f, D=step*.01f*dy/(.5f*H);
        float t=(D-1+sqrtf(1+D*D))/D;
        // t = (new y - horizon) / (midpoint y - horizon).
        float h=hypotf(x+.5f-W*.5f,dy);
        err+=fabsf(hypotf(back[4*pos],back[4*pos+1])-2*(t-1)*h);
        n++;
    }
    printf("D=%.2f mean vector length error %.2f px, largest adjacent jump %.2f px, >10: %d\n",step*.01f,err/n,largest,bad);
    return !isfinite(err) || largest > 10 || err / n > 10;
}

// Compare the midpoint of a drifting reflection over a moving texture to the
// known answer. Repeating stripes must move with the road, not the camera.
static int glass_check(int test, int speed, id<MTLDevice> d, id<MTLLibrary> lib)
{
    enum { W = 512, H = 320, N = W * H };
    static uint8_t old[N*4], blank[N*4], truth[N], pic[N * 4], back[N * 4]; static float z[N], mv[N * 2];
    struct { uint32_t w, h, ow, oh; float sx, sy; uint32_t reverse, flags; float f, invF, aspect, pad; } a = { W, H, W, H, 1, 1, 1, 1, 500, 1 / 500.f, 1, 0 };
    id<MTLBuffer> mid = [d newBufferWithLength:N * 4 options:0], camera = [d newBufferWithLength:16 options:0], field = [d newBufferWithLength:N * 8 options:0];
    id<MTLBuffer> scene = [d newBufferWithLength:256 + (W / 8) * (H / 8) * 16 options:0];
    float *light = (float *)scene.contents + 64; // behind the scene check
    for (int i = 0; i < (W / 8) * (H / 8) * 4; i++) light[i] = i % 4 == 3 ? 1.0f : 0.3f;
    for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) {

        int i=y*W+x;
        int dx=speed, dy=speed/2, fx=x+dx/2, fy=y+dy/2;
        int drift=(int[]){0,4,10,0,0}[test];
        for(int k=0;k<3;k++) {
            float t=k==0?0:k==1?1:0.5f;
            float u=x+dx*t, v=y+dy*t;
            float X=x+drift*t, Y=y;
            float chord = X - 240 - 0.24f*(Y-130);
            float reflection = fminf(fminf(fabsf(chord)-8, 84-fabsf(chord)),fabsf(Y-221+0.002f*(X-170)*(X-170))-6);
            float edge = 0.5f+0.5f*tanhf(reflection*.68f);
            float scene = 88+10*sinf(.06f*u+.012f*v)+5*cosf(.081f*v-.016f*u)+2*sinf(.32f*v);
            float g=scene+edge*96;
            if(test==3) g=scene+((int)u%67<8?108:0);
            if(test==4) g=scene+((int)u%120<10?108:0);
            if(k==2){truth[i]=roundf(g);continue;}
            uint8_t *dst=k?old:pic;
            for(int j=0;j<4;j++) dst[i*4+j]=j==3?255:roundf(g);
        }
        z[i]=.5f; mv[i*2]=-dx; mv[i*2+1]=-dy;
        ((uint32_t*)mid.contents)[i]=fx<W&&fy<H?(900u<<22)|(uint32_t)(fy*W+fx):0;
    }
    id<MTLTexture> t[9];
    for (int i = 0; i < 9; i++) {
        BOOL depth = i == 0 || i == 6, motion = i == 1 || i == 7;
        MTLTextureDescriptor *q = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:depth ? MTLPixelFormatR32Float : motion ? MTLPixelFormatRG32Float : MTLPixelFormatRGBA8Unorm width:W height:H mipmapped:NO];
        q.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
        t[i] = [d newTextureWithDescriptor:q];
        [t[i] replaceRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0 withBytes:depth ? (void *)z : motion ? (void *)mv : i==8 ? (void *)blank : i==3 ? (void *)old : (void *)pic bytesPerRow:W * (motion ? 8 : 4)];
    }
    NSError *e = nil;
    id<MTLComputePipelineState> run = [d newComputePipelineStateWithFunction:[lib newFunctionWithName:@"wmSettle"] error:&e];
    if (!run) { fprintf(stderr, "wmSettle: %s\n", e.localizedDescription.UTF8String); return 1; }
    id<MTLCommandBuffer> cb = [[d newCommandQueue] commandBuffer];
    id<MTLComputeCommandEncoder> ce = [cb computeCommandEncoder];
    int32_t fl[4] = { W / 16, H / 16, 2, 16 };

    id<MTLLibrary> flow=[d newLibraryWithSource:FG_FLOW_SOURCE options:nil error:&e];
    id<MTLComputePipelineState> lightRun=[d newComputePipelineStateWithFunction:[flow newFunctionWithName:@"light"] error:&e];
    if (!lightRun) { fprintf(stderr,"light compilation failed\n"); return 1; }
    [ce setComputePipelineState:lightRun]; [ce setTexture:t[2] atIndex:0]; [ce setTexture:t[3] atIndex:1];
    [ce setBuffer:scene offset:0 atIndex:0];
    [ce dispatchThreads:MTLSizeMake(W/8,H/8,1) threadsPerThreadgroup:MTLSizeMake(8,8,1)];
    [ce endEncoding]; ce=[cb computeCommandEncoder];
    [ce setComputePipelineState:run];
    [ce setTextures:t withRange:NSMakeRange(0, 9)];
    [ce setBuffer:around_of(d, lib, mid, &a) offset:0 atIndex:0]; [ce setBytes:&a length:sizeof a atIndex:1]; [ce setBuffer:camera offset:0 atIndex:2];
    [ce setBuffer:field offset:0 atIndex:3]; [ce setBuffer:scene offset:0 atIndex:4]; [ce setBytes:fl length:sizeof fl atIndex:5];
    [ce dispatchThreads:MTLSizeMake(W, H, 1) threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
    [ce endEncoding]; [cb commit]; [cb waitUntilCompleted];
    if (cb.error) { fprintf(stderr, "wmSettle: %s\n", cb.error.localizedDescription.UTF8String); return 1; }
    [t[5] getBytes:back bytesPerRow:W * 4 fromRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0];

    int bad=0,n=0; double err=0;
    for(int y=70;y<H-60;y++) for(int x=100;x<412;x++) {
        int i=y*W+x,v=abs(back[i*4]-truth[i]);
        err+=v; bad+=v>25; ++n;
    }
    printf("%-11s %3d %.3f %d/%d\n",(const char*[]){"glass-still","glass-4","glass-10","lane","lane-120"}[test],speed,err/n,bad,n);
    return err / n > (test >= 3 ? 1.0 : 18.0);
}
int main(void)
{
    @autoreleasepool {
        id<MTLDevice> d = MTLCreateSystemDefaultDevice();
        if (!d) { puts("fg-settle: no Metal device, shaders not compiled"); return 0; }
        static const MTLLanguageVersion versions[] = { MTLLanguageVersion2_3, MTLLanguageVersion2_4, MTLLanguageVersion3_0, MTLLanguageVersion3_1, MTLLanguageVersion3_2 };
        for (int i = 0; i < 5; i++) for (int k = 0; k < 2; k++) {
            MTLCompileOptions *o = [MTLCompileOptions new];
            o.languageVersion = versions[i];
            NSError *e = nil;
            if (![d newLibraryWithSource:k ? FG_FLOW_SOURCE : projection() options:o error:&e]) {
                fprintf(stderr, "Metal %lu.%lu, %s: %s\n", (unsigned long)versions[i] >> 16, (unsigned long)versions[i] & 0xffff, k ? "flow" : "settle", e.localizedDescription.UTF8String);
                return 1;
            }
        }
        if (edges_dark(d)) return 1;
        id<MTLLibrary> lib = [d newLibraryWithSource:projection() options:nil error:nil];
        if (still_car(d, lib)) return 1;
        if (shadow_check(0.5f, d, lib) || shadow_check(1.0f, d, lib)) return 1;
        if (@available(macOS 26.0, *)) {
            if (![d supportsFamily:(MTLGPUFamily)1010]) return 0;
            for (int k = 0; k < 5; ++k)
                for (int speed = 40; speed <= 120; speed += 40) @autoreleasepool {
                    if (glass_check(k, speed, d, lib)) return 1;
                }
            NSString *vectors = [projection() stringByReplacingOccurrencesOfString:@"output.write(half4(made, onTop.a), p);"
                                                                       withString:@"output.write(half4(half2(v),0.h,1.h), p);"];
            lib = [d newLibraryWithSource:vectors options:nil error:nil];
            for (int n = 50; n <= 225; n += 25) @autoreleasepool {
                if (road_check(n, d, lib)) return 1;
            }
        }
    }
    return 0;
}
TEST
} > "$root/t.m"
clang -Wall -Wno-unused-function -fobjc-arc -mmacosx-version-min=15.0 -framework Foundation -framework Metal "$root/t.m" -o "$root/t"
"$root/t"
# The step's encoder cut out of the bridge, with stand-ins for what it takes from there.
mkdir "$root/x"
sed -n '/^static BOOL fg_project_encode_mtl4(/,/^}/p' tools/metal/bridge/mtl4-fx.h > "$root/x/encode.h"
cat > "$root/step.m" <<'STEP'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <assert.h>
#include <stdatomic.h>
#include <time.h>
typedef uint64_t u64;
static id<MTLDevice> device;
static id<MTLResidencySet> residency;
static id<MTLFence> mtl4_fence, mtl4_rfence;
static int mtl4_rfence_armed, mtl4_need_queue_bar, mtl4_last_was_render;
static _Atomic int mtl4_post_fault_bar;
static u64 now_ns(void) { return clock_gettime_nsec_np(CLOCK_UPTIME_RAW); }
static void make_resident(id<MTLAllocation> a) { [residency addAllocation:a]; [residency commit]; }
static void defer_unresident(id<MTLAllocation> a) { (void)a; }
static id<MTLTexture> fg_scene_cover; // no HUD apart here
static BOOL fg_shadow_checks(void) { return NO; }
static uint64_t mtl4_pres_push(id<MTLBuffer> b, size_t *used, const void *p, size_t n, NSMutableArray *r, NSMutableArray **u)
{
    (void)r; (void)u;
    size_t at = (*used + 255) & ~(size_t)255;
    memcpy((char *)b.contents + at, p, n);
    *used = at + n;
    return b.gpuAddress + at;
}
#include "tools/metal/fg-projection/projected.h"
#include "tools/metal/bridge/fg-settle.h"
static void mtl4_fg_project_sync_residency(void)
{
    static id last;
    if (last == fg_project_map) return;
    last = fg_project_map;
    make_resident(fg_project_map); make_resident(fg_project_camera); make_resident(fg_project_depth); make_resident(fg_project_motion);
}
#include "encode.h"

enum { W = 640, H = 360, OW = 1280, OH = 720, BOX_W = 260, BOX_H = 200, BOX_Y = 240, STEP = 48 };
static float grain(int x, int y) { return 0.2f + 0.3f * (float)(((unsigned)(x >> 2) * 7349u ^ (unsigned)(y >> 2) * 9151u) % 97u) / 96.0f; }
// What is behind the box: how far it moves in a frame (the camera turns), and how strong its pattern is.
static const struct { int pan; float rough; } SCENES[] = { { 0, 1.0f }, { 0, 0.15f }, { 16, 1.0f } };
// 3: a car that keeps its place in the picture while the road runs out from under it (FALL pixels a frame), and its shadow
// on the road, which stays with it though the road's pixels carry the road's motion.
enum { CAR = 3, FALL = 70, SHADOW = 60, SOFT = 24 };
static int scene;
static float shade(int x, int y, int box)
{
    if (x < box || x >= box + BOX_W || y < BOX_Y + BOX_H) return 1.0f;
    return 0.25f + 0.75f * fminf(fmaxf((float)(y - BOX_Y - BOX_H - SHADOW) / SOFT, 0.0f), 1.0f);
}
// The colour at (x, y) with the box's left edge at `box`, what is behind it moved on by `back`; the box carries a pattern of its
// own along.
static float colour(int x, int y, int box, int back)
{
    if (x >= box && x < box + BOX_W && y >= BOX_Y && y < BOX_Y + BOX_H) return 0.45f + grain(x - box, y - BOX_Y);
    if (scene == CAR) return (0.5f + 0.1f * (grain(x, y + 512 - back) - 0.35f)) * shade(x, y, box);
    return 0.35f + SCENES[scene].rough * (grain(x + 512 - back, y) - 0.35f);
}
static uint32_t pixel(float c)
{
    uint32_t v = (uint32_t)(fminf(c, 1.0f) * 255.0f);
    return v | v << 8 | v << 16 | 255u << 24;
}
static float value(uint32_t p) { return (float)(p & 255u) / 255.0f; }
static int hud(int x, int y) { return x < 200 && y > OH - 100; }
static id<MTLTexture> picture(MTLPixelFormat f, NSUInteger w, NSUInteger h)
{
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:f width:w height:h mipmapped:NO];
    d.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
    d.storageMode = MTLStorageModeShared;
    id<MTLTexture> t = [device newTextureWithDescriptor:d];
    make_resident(t);
    return t;
}
static double off(const uint32_t *made, int x0, int x1, int box, int back)
{
    double sum = 0;
    int n = 0;
    for (int y = BOX_Y + 20; y < BOX_Y + BOX_H - 20; y++) for (int x = x0; x < x1; x++, n++) sum += fabs(value(made[y * OW + x]) - colour(x, y, box, back));
    return sum / n;
}
static void go(id<MTL4CommandQueue> q, id<MTL4CommandBuffer> cb, dispatch_semaphore_t done)
{
    __block NSError *bad = nil;
    MTL4CommitOptions *o = [MTL4CommitOptions new];
    [o addFeedbackHandler:^(id<MTL4CommitFeedback> fb) { bad = fb.error; dispatch_semaphore_signal(done); }];
    [q commit:&cb count:1 options:o];
    assert(!dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC)));
    if (bad) { fprintf(stderr, "%s\n", bad.localizedDescription.UTF8String); exit(1); }
}
// What the last step made of the two pictures as a whole: over 0.22 it is a cut.
static float cut_seen(id<MTL4CommandQueue> q, id<MTL4CommandAllocator> al, id<MTL4CommandBuffer> cb, dispatch_semaphore_t done)
{
    id<MTLBuffer> b = [device newBufferWithLength:256 options:MTLResourceStorageModeShared];
    make_resident(b);
    [al reset];
    [cb beginCommandBufferWithAllocator:al];
    id<MTL4ComputeCommandEncoder> ce = [cb computeCommandEncoder];
    [ce copyFromBuffer:fg_flow_scene sourceOffset:0 toBuffer:b destinationOffset:0 size:256];
    [ce endEncoding];
    [cb endCommandBuffer];
    go(q, cb, done);
    return *(const float *)b.contents;
}
int main(void)
{
    @autoreleasepool {
        device = MTLCreateSystemDefaultDevice();
        if (!device || ![device supportsFamily:MTLGPUFamilyMetal4]) { puts("fg-settle: no Metal 4, the step not run"); return 0; }
        residency = [device newResidencySetWithDescriptor:[MTLResidencySetDescriptor new] error:nil];
        mtl4_fence = [device newFence]; mtl4_rfence = [device newFence];
        id<MTL4CommandQueue> q = [device newMTL4CommandQueue];
        [q addResidencySet:residency];
        id<MTL4CommandAllocator> al = [device newCommandAllocator];
        id<MTL4CommandBuffer> cb = [device newCommandBuffer];
        MTL4ArgumentTableDescriptor *ad = [MTL4ArgumentTableDescriptor new];
        ad.maxBufferBindCount = 6; ad.maxTextureBindCount = 9; // the bridge's own table
        id<MTL4ArgumentTable> at = [device newArgumentTableWithDescriptor:ad error:nil];
        id<MTLBuffer> numbers = [device newBufferWithLength:65536 options:MTLResourceStorageModeShared];
        make_resident(numbers);
        assert(fg_project_compile(device));
        assert(fg_settle_pso);
        const char *which = getenv("SCENE");
        scene = which ? atoi(which) : 0;
        MTLPixelFormat f = MTLPixelFormatRGBA8Unorm;
        id<MTLTexture> pic[3] = { picture(f, OW, OH), picture(f, OW, OH), picture(f, OW, OH) }, ui = picture(f, OW, OH), made = picture(f, OW, OH);
        id<MTLTexture> depth[3], motion[3];
        for (int n = 0; n < 3; n++) { depth[n] = picture(MTLPixelFormatR32Float, W, H); motion[n] = picture(MTLPixelFormatRG32Float, W, H); }
        uint32_t *px = malloc(OW * OH * 4);
        float *z = malloc(W * H * 4), *m = calloc(W * H, 8);
        const int step = scene == CAR ? 0 : STEP, was = 400, is = was + step, pan = scene == CAR ? FALL : SCENES[scene].pan; // in the last two pictures of three: the step looks at the motion before as well
        for (int n = 0; n < 3; n++) {
            int here = was + (n - 1) * step;
            for (int y = 0; y < OH; y++) for (int x = 0; x < OW; x++) px[y * OW + x] = pixel(colour(x, y, here, n * pan));
            [pic[n] replaceRegion:MTLRegionMake2D(0, 0, OW, OH) mipmapLevel:0 withBytes:px bytesPerRow:OW * 4];
            for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) {
                int in = 2 * x >= here && 2 * x < here + BOX_W && 2 * y >= BOX_Y && 2 * y < BOX_Y + BOX_H;
                z[y * W + x] = in ? 0.5f : 0.01f;
                m[2 * (y * W + x)] = scene == CAR ? 0.0f : (in ? -STEP : -pan) / 2.0f; // in drawn pixels, to where it was
                m[2 * (y * W + x) + 1] = scene == CAR && !in ? -FALL / 2.0f : 0.0f;
            }
            [depth[n] replaceRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0 withBytes:z bytesPerRow:W * 4];
            [motion[n] replaceRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0 withBytes:m bytesPerRow:W * 8];
        }
        for (int y = 0; y < OH; y++) for (int x = 0; x < OW; x++) if (hud(x, y)) px[y * OW + x] = pixel(0.9f);
        [ui replaceRegion:MTLRegionMake2D(0, 0, OW, OH) mipmapLevel:0 withBytes:px bytesPerRow:OW * 4];
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        id<MTLBuffer> map = [device newBufferWithLength:W * H * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> near = [device newBufferWithLength:W * H * 8 options:MTLResourceStorageModeShared];
        make_resident(map); make_resident(near);
        for (int part = 0; part < 3; part++) {
            [al reset];
            [cb beginCommandBufferWithAllocator:al];
            size_t used = 0;
            if (part < 2) {
                assert(fg_project_encode_mtl4(cb, at, numbers, &used, pic[part + 1], pic[part], ui, made, depth[part + 1], motion[part + 1], 1.0f, 1.0f,
                                              60.0f, YES, !part, [NSMutableArray new], YES, NO, (u64)part + 1));
            } else {
                id<MTL4ComputeCommandEncoder> ce = [cb computeCommandEncoder];
                [ce copyFromBuffer:fg_project_map sourceOffset:0 toBuffer:map destinationOffset:0 size:W * H * 4];
                [ce copyFromBuffer:fg_flow_around sourceOffset:0 toBuffer:near destinationOffset:0 size:W * H * 8];
                [ce endEncoding];
            }
            [cb endCommandBuffer];
            go(q, cb, done);
        }
        [made getBytes:px bytesPerRow:OW * 4 fromRegion:MTLRegionMake2D(0, 0, OW, OH) mipmapLevel:0];
        const int mid = was + step / 2;
        const int half = pan + pan / 2;
        if (scene == CAR) {
            // Right under the car, where the road came out half a frame ago, and below, to the end of the shadow.
            double under = 0, below = 0;
            for (int y = 4; y < FALL + SHADOW; y++) for (int x = was + 20; x < was + BOX_W - 20; x++) {
                double e = fabs(value(px[(BOX_Y + BOX_H + y) * OW + x]) - colour(x, BOX_Y + BOX_H + y, was, half)) / (BOX_W - 40);
                if (y < FALL / 2) under += e / (FALL / 2 - 4); else below += e / (FALL / 2 + SHADOW);
            }
            printf("fg-settle: a car's shadow, flow 1/%lu: off by %.4f where the road comes out, %.4f below\n", (unsigned long)fg_flow_div(), under, below);
            assert(under < 0.02 && below < 0.02);
            return 0;
        }
        double box = off(px, mid + 12, mid + BOX_W - 12, mid, half), behind = off(px, was, mid - 6, mid, half), ahead = off(px, mid + BOX_W + 6, is + BOX_W, mid, half);
        // What the same places would be off by in a picture that only repeats the one before or the one after.
        double stale = off(px, mid + 12, mid + BOX_W - 12, was, half), moved = off(px, mid + 12, mid + BOX_W - 12, is, half);
        printf("fg-settle: scene %d, flow 1/%lu: off by %.4f in the box halfway, %.4f where it left, %.4f where it comes (the box elsewhere: %.3f, %.3f)\n",
               scene, (unsigned long)fg_flow_div(), box, behind, ahead, stale, moved);
        // The strip it leaves is whole in the second picture, the one it comes to in the first (WINMAC_METALFX_FG_BEHIND=1).
        const double most = fg_behind_wanted() ? 0.01 : 0.15;
        assert(box < 0.01 && stale > 0.05 && moved > 0.05 && behind < most && ahead < most);
        for (int y = 0; y < OH; y++) for (int x = 0; x < OW; x++) if (hud(x, y)) assert(px[y * OW + x] == pixel(0.9f));
        // What stands around each drawn pixel is what looking there one by one finds.
        const uint32_t *k = map.contents, (*got)[2] = near.contents;
        int box_cells = 0;
#define AT(X, Y) k[MIN(MAX(y + (Y), 0), H - 1) * W + MIN(MAX(x + (X), 0), W - 1)]
        for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) {
            uint32_t key = AT(0, 0), thin = key;
            for (int j = -2; j <= 2; j++) for (int i = -2; i <= 2; i++) thin = MAX(thin, AT(i, j));
            uint32_t fill = MAX(MAX(MIN(AT(-1, 0), AT(1, 0)), MIN(AT(0, -1), AT(0, 1))), MAX(MIN(AT(-1, -1), AT(1, 1)), MIN(AT(1, -1), AT(-1, 1))));
            fill = MAX(fill, MAX(MAX(MIN(AT(-1, 0), AT(2, 0)), MIN(AT(-2, 0), AT(1, 0))), MAX(MIN(AT(0, -1), AT(0, 2)), MIN(AT(0, -2), AT(0, 1)))));
            if (fill >> 22 > (key >> 22) + 2) key = fill;
            assert(got[y * W + x][0] == key && got[y * W + x][1] == thin);
            box_cells += key != AT(0, 0) || thin != key;
        }
        assert(box_cells > 100); // the picture has places where it matters
        // A hard cut, to a brighter place: no mix of the two, the new picture as it is. Without one it was not taken for one.
        const float calm = cut_seen(q, al, cb, done);
        for (int y = 0; y < OH; y++) for (int x = 0; x < OW; x++) px[y * OW + x] = pixel(0.45f + 1.2f * grain(x + y / 3, y + 40));
        for (int n = 0; n < 2; n++) [n ? ui : pic[0] replaceRegion:MTLRegionMake2D(0, 0, OW, OH) mipmapLevel:0 withBytes:px bytesPerRow:OW * 4];
        [al reset];
        [cb beginCommandBufferWithAllocator:al];
        size_t used = 0;
        assert(fg_project_encode_mtl4(cb, at, numbers, &used, pic[0], pic[2], ui, made, depth[0], motion[0], 1.0f, 1.0f, 60.0f, YES, NO, [NSMutableArray new], YES, NO, 9));
        [cb endCommandBuffer];
        go(q, cb, done);
        const float cut = cut_seen(q, al, cb, done);
        uint32_t *got_px = malloc(OW * OH * 4);
        [made getBytes:got_px bytesPerRow:OW * 4 fromRegion:MTLRegionMake2D(0, 0, OW, OH) mipmapLevel:0];
        printf("fg-settle: flow 1/%lu: %.3f for the box, %.3f for a hard cut (over 0.22 is one)\n", (unsigned long)fg_flow_div(), calm, cut);
        assert(calm < 0.22f && cut > 0.22f && !memcmp(got_px, px, OW * OH * 4));
    }
    return 0;
}
STEP
clang -Wall -Wno-unused-function -Wno-unused-variable -fobjc-arc -mmacosx-version-min=26.0 -I. -I"$root/x" -framework Foundation -framework Metal "$root/step.m" -o "$root/step"
for div in 2 4; do for behind in 0 1; do for scene in 0 1 2 3; do
    SCENE=$scene WINMAC_METALFX_FG_SETTLE=1 WINMAC_METALFX_FG_FLOW_DIV=$div WINMAC_METALFX_FG_BEHIND=$behind "$root/step"
done; done; done
echo 'FG settle checks passed'
