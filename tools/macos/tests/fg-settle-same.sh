#!/bin/sh
# fg-settle-same.sh <commit>: WINMAC_METALFX_FG_SETTLE here against that commit's: is every made picture the same byte for byte,
# and what does each cost. Both encoders and shaders run in one program on the same made-up pictures (1552x970 drawn, 2304x1440
# out): a street that goes by, turns and stops, a car that stays with the camera and its shadow, one that crosses, wires, poles,
# smoke, a reflection, a HUD and hard cuts, in HDR10 with the HUD apart, HDR10 and 8 bits. Then WINMAC_METALFX_FG_FLOW_DIV=4:
# how much it differs, and its cost. Fails where the default differs. Apple family 10 only. No Wine, no title files.
set -eu
[ $# -ge 1 ] || { echo "usage: $0 <commit to compare with>" >&2; exit 2; }
cd "$(dirname "$0")/../../.."
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
mkdir -p "$root/old" "$root/new/tools"
git archive "$1" tools/metal | tar -x -C "$root/old"
cp -R tools/metal "$root/new/tools/"
cat > "$root/step.m" <<'STEP'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <math.h>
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
static id<MTLTexture> fg_scene_cover; // fg-scene.h
static void mtl4_fg_project_sync_residency(void)
{
    static id last;
    if (last == fg_project_map) return;
    last = fg_project_map;
    make_resident(fg_project_map); make_resident(fg_project_camera); make_resident(fg_project_depth); make_resident(fg_project_motion);
}
#include "encode.h"
static id<MTL4CommandQueue> queue;
static id<MTL4CommandAllocator> pool;
static id<MTL4CommandBuffer> cb;
static id<MTL4ArgumentTable> table;
static id<MTLBuffer> numbers;
__attribute__((visibility("default"))) void step_keep(id<MTLTexture> t) { make_resident(t); }
__attribute__((visibility("default"))) int step_init(id<MTLDevice> d)
{
    device = d;
    fg_scene_enabled = YES;
    residency = [d newResidencySetWithDescriptor:[MTLResidencySetDescriptor new] error:nil];
    mtl4_fence = [d newFence]; mtl4_rfence = [d newFence];
    queue = [d newMTL4CommandQueue];
    [queue addResidencySet:residency];
    pool = [d newCommandAllocator]; cb = [d newCommandBuffer];
    MTL4ArgumentTableDescriptor *ad = [MTL4ArgumentTableDescriptor new];
    ad.maxBufferBindCount = 6; ad.maxTextureBindCount = 9; // the bridge's own table
    table = [d newArgumentTableWithDescriptor:ad error:nil];
    numbers = [d newBufferWithLength:65536 options:MTLResourceStorageModeShared];
    make_resident(numbers);
#ifdef FLOW_DIV
    if (fg_flow_div() != FLOW_DIV) return 0; // read once, at the first question: asked while this one's value is set
#endif
    return fg_project_compile(d) && fg_settle_pso;
}
// t: current, previous, with its HUD, made, depth, motion, the HUD's cover (nil: not apart). GPU ms, or -1.
__attribute__((visibility("default"))) double step_make(const id<MTLTexture> __strong *t, float fov, int reset)
{
    __block double ms = -1;
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    size_t used = 0;
    [pool reset];
    [cb beginCommandBufferWithAllocator:pool];
    fg_scene_cover = t[6];
    BOOL ok = fg_project_encode_mtl4(cb, table, numbers, &used, t[0], t[1], t[2], t[3], t[4], t[5], 1.0f, 1.0f, fov, YES, reset, [NSMutableArray new], YES, t[6] != nil);
    [cb endCommandBuffer];
    if (!ok) return -1;
    MTL4CommitOptions *o = [MTL4CommitOptions new];
    [o addFeedbackHandler:^(id<MTL4CommitFeedback> f) {
        if (f.error) fprintf(stderr, "%s\n", f.error.localizedDescription.UTF8String);
        else ms = (f.GPUEndTime - f.GPUStartTime) * 1e3;
        dispatch_semaphore_signal(done);
    }];
    [queue commit:&cb count:1 options:o];
    return dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC)) ? -1 : ms;
}
STEP
cat > "$root/same.m" <<'HOST'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <dlfcn.h>
#include <math.h>
enum { W = 2304, H = 1440, IW = 1552, IH = 970, N = W * H, M = IW * IH, MOST = 8 };
#define FOV 50.0f
static id<MTLDevice> device;
static struct { const char *name; int (*init)(id<MTLDevice>); void (*keep)(id<MTLTexture>); double (*make)(const id<MTLTexture> __strong *, float, int); } way[MOST];
static int ways;
static uint32_t hash(int x, int y) { uint32_t h = (uint32_t)x * 374761393u + (uint32_t)y * 668265263u; h = (h ^ (h >> 13)) * 1274126177u; return h ^ (h >> 16); }
static float noise(float x, float y)
{
    float a = floorf(x), b = floorf(y), u = x - a, v = y - b;
#define AT(i, j) ((hash((int)a + (i), (int)b + (j)) & 1023) / 1023.0f)
    return (AT(0, 0) * (1 - u) + AT(1, 0) * u) * (1 - v) + (AT(0, 1) * (1 - u) + AT(1, 1) * u) * v;
}
struct view { float x, z, yaw; int seed; };
struct hit { float r, g, b, depth, px, py; }; // px, py: where this was a picture ago, in shares of the picture
// What is at (x, y), shares of the picture, seen from `v`; `p` is where the camera was a picture ago, `t` the picture's number.
static struct hit look(float x, float y, struct view v, struct view p, float t)
{
    const float f = 0.5f * H / tanf(FOV * (float)M_PI / 360), up = 1.4f;
    struct hit o = { .px = x, .py = y };
    float cx = (x - 0.5f) * W, cy = (y - 0.5f) * H, r2 = (x - 0.5f) * (x - 0.5f) + (y - 0.5f) * (y - 0.5f), light = 1 - 0.5f * r2;
    if (fabsf(x - 0.5f) < 0.09f && y > 0.62f && y < 0.86f) { // the car that stays with the camera
        float g = y < 0.7f ? 0.12f + 0.3f * noise(x * 60 + v.z, y * 90) : 0.45f + 0.1f * noise(x * 200, y * 200);
        o.r = g; o.g = g * 0.4f; o.b = g * 0.3f; o.depth = 0.05f;
        return o;
    }
    float side = 0.02f * t, sx = x - (0.1f + fmodf(side, 0.7f));
    if (sx > 0 && sx < 0.08f && y > 0.48f && y < 0.56f) { // one that crosses
        o.r = 0.2f; o.g = 0.3f + 0.2f * noise(sx * 300, y * 200); o.b = 0.6f; o.depth = 0.02f; o.px = x - 0.02f;
        return o;
    }
    float dx = cx / f, dy = cy / f, c = cosf(v.yaw), s = sinf(v.yaw), wx = c * dx + s, wz = c - s * dx, far = 1e9f;
    int what = 0;
    if (dy > 1e-4f) { far = up / dy; what = 1; }
    for (int k = -1; k <= 1; k += 2) { float q = (k * 9.0f - v.x) / wx; if (q > 0.1f && q < far) { far = q; what = 2; } }
    int first = (int)floorf(v.z / 14) + 1;
    for (int k = first; k < first + 5; k++) { // poles, and a wire from pole to pole
        float q = (k * 14.0f - v.z) / wz, at = v.x + q * wx, high = up - q * dy;
        if (q > 0.1f && q < far && high < 6 && (fabsf(fabsf(at) - 6) < 0.09f || (fabsf(at) < 6 && fabsf(high - 5 + 0.02f * (36 - at * at)) < 0.02f))) { far = q; what = 3; }
    }
    float X = v.x + far * wx, Z = v.z + far * wz, Y = up - far * dy, g = 0;
    if (!what || far > 900) { // the sky
        far = 1e5f; what = 0;
        g = 0.5f + 0.25f * noise(atan2f(wx, wz) * 12 + 50, dy * 12 + v.seed);
        o.r = g * 0.8f; o.g = g * 0.9f; o.b = g;
    } else if (what == 1) {
        g = 0.22f + 0.10f * noise(X * 9 + v.seed, Z * 9) / (1 + far * 0.05f) + 0.05f * noise(X, Z);
        if (fabsf(fabsf(X) - 1.8f) < 0.07f && fmodf(Z + 6000, 6) < 3) g = 0.72f;
        float ex = (x - 0.5f) / 0.13f, ey = (y - 0.86f) / 0.05f, d = ex * ex + ey * ey; // the shadow under the car goes with it
        if (d < 1) g *= 0.35f + 0.65f * d * d;
        float lx = (x - 0.36f) / 0.1f, ly = (y - 0.8f) / 0.08f, l = lx * lx + ly * ly; // so does a lamp's light
        if (l < 1) g += 0.25f * (1 - l);
        o.r = g; o.g = g * 0.98f; o.b = g * 0.92f;
    } else if (what == 2) {
        g = 0.3f + 0.3f * noise(Z * 1.5f + v.seed, Y * 1.5f) + (fmodf(Z + 6000, 3) < 1.6f && fmodf(Y + 60, 3) < 1.4f ? 0.2f : 0);
        o.r = g; o.g = g * 0.85f; o.b = g * 0.7f;
    } else o.r = o.g = o.b = 0.08f;
    if (x > 0.72f && x < 0.9f && y > 0.1f && y < 0.4f) { // smoke: it has no motion of its own
        float q = 0.5f * noise(x * 25 - t * 0.12f, y * 25 + t * 0.2f);
        o.r += (0.7f - o.r) * q; o.g += (0.7f - o.g) * q; o.b += (0.7f - o.b) * q;
    }
    if (x > 0.15f && x < 0.4f && y > 0.55f && y < 0.7f) { // a reflection that hardly moves over what is behind it
        float q = noise(x * 40 + t * 0.1f, y * 30); q = 0.35f * q * q;
        o.r += q; o.g += q; o.b += q;
    }
    o.r *= light; o.g *= light; o.b *= light;
    o.depth = 0.15f / far;
    float qx = what ? X - p.x : wx, qz = what ? Z - p.z : wz, pc = cosf(p.yaw), ps = sinf(p.yaw);
    float bx = pc * qx - ps * qz, bz = ps * qx + pc * qz, by = what ? up - Y : dy;
    if (bz > 0.02f) { o.px = 0.5f + bx / bz * f / W; o.py = 0.5f + by / bz * f / H; }
    if (what == 2 && Y > 3.5f) { o.px = x; o.py = y; } // and some of it lost its motion
    return o;
}
static float over(float x, float y, float *own) // the HUD: a clear map, a see-through panel, text
{
    *own = 0;
    if (hypotf((x - 0.12f) * W / H, y - 0.82f) < 0.11f) { *own = 0.3f + 0.4f * ((hash((int)(x * 90), (int)(y * 60)) & 3) == 0); return 1; }
    if (x > 0.3f && x < 0.7f && y > 0.9f && y < 0.96f) { BOOL ink = (hash((int)(x * 400), (int)(y * 300)) & 3) == 0; *own = ink ? 0.8f : 0.02f; return ink ? 1 : 0.55f; }
    return 0;
}
static id<MTLTexture> tex(MTLPixelFormat f, NSUInteger w, NSUInteger h)
{
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:f width:w height:h mipmapped:NO];
    d.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
    d.storageMode = MTLStorageModeShared;
    id<MTLTexture> t = [device newTextureWithDescriptor:d];
    for (int i = 0; i < ways; i++) way[i].keep(t);
    return t;
}
static void fill(id<MTLTexture> t, const void *p, int texel) { [t replaceRegion:MTLRegionMake2D(0, 0, t.width, t.height) mipmapLevel:0 withBytes:p bytesPerRow:t.width * texel]; }
static uint32_t pack(float r, float g, float b, BOOL ten, uint32_t n)
{
    float s = ten ? 1023 : 255, d = (n & 255) / 256.0f; // (with a dither)
    uint32_t v[3] = { (uint32_t)(fminf(fmaxf(r, 0), 1) * (s - 1) + d), (uint32_t)(fminf(fmaxf(g, 0), 1) * (s - 1) + d), (uint32_t)(fminf(fmaxf(b, 0), 1) * (s - 1) + d) };
    return ten ? v[0] | v[1] << 10 | v[2] << 20 | 3u << 30 : v[0] | v[1] << 8 | v[2] << 16 | 255u << 24;
}
static id<MTLTexture> made[MOST];
static uint32_t *got[2];
static long pictures[MOST], differ[MOST], most[MOST], worst[MOST];
static double off[MOST];
// The same picture by every way; false if the one of here (way 1) is not that of the commit (way 0).
static BOOL all_ways(const char *name, id<MTLTexture> const __strong *in, id<MTLTexture> cover, float fov, BOOL reset, BOOL ten)
{
    BOOL same = YES;
    for (int i = 0; i < ways; i++) {
        id<MTLTexture> t[7] = { in[0], in[1], in[2], made[i], in[3], in[4], cover };
        if (way[i].make(t, fov, reset) < 0) { fprintf(stderr, "%s: %s made no picture\n", name, way[i].name); exit(1); }
        [made[i] getBytes:got[i > 0] bytesPerRow:W * 4 fromRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0];
        if (!i || reset) continue;
        long n = 0, high = 0; double sum = 0;
        if (memcmp(got[0], got[1], N * 4)) for (int k = 0; k < N; k++) {
            uint32_t a = got[0][k], b = got[1][k];
            if (a == b) continue;
            long d = 0;
            for (int c = 0; c < 3; c++) { int s = ten ? 10 * c : 8 * c, m = ten ? 1023 : 255; long e = labs((long)(a >> s & m) - (long)(b >> s & m)); if (e > d) d = e; }
            n++; sum += (double)d / (ten ? 1023 : 255);
            if (ten) d /= 4;
            if (d > high) high = d;
        }
        pictures[i]++; differ[i] += n; off[i] += sum; if (n > most[i]) most[i] = n; if (high > worst[i]) worst[i] = high;
        if (n && strcmp(way[i].name, "quarter")) { printf("%s: %s: %ld pixels differ, by %ld of 255 at most\n", name, way[i].name, n, high); same = NO; }
    }
    return same;
}
static int up(const void *a, const void *b) { double x = *(const double *)a, y = *(const double *)b; return (x > y) - (x < y); }
// Ways in turns, on one picture. The first turns only wake the GPU.
static BOOL times(const char *name, id<MTLTexture> const __strong *in, id<MTLTexture> cover, float fov)
{
    enum { TURNS = 260, WAKE = 60 };
    static double ms[MOST][TURNS];
    for (int n = 0; n < TURNS; n++) for (int k = 0; k < ways; k++) {
        int i = (k + n) % ways; // nobody always comes after the same one
        id<MTLTexture> t[7] = { in[0], in[1], in[2], made[i], in[3], in[4], cover };
        ms[i][n] = way[i].make(t, fov, 0);
    }
    printf("%s, GPU ms a made picture, middle (fastest tenth):", name);
    for (int i = 0; i < ways; i++) {
        qsort(ms[i] + WAKE, TURNS - WAKE, sizeof(double), up);
        printf("  %s %.3f (%.3f)", way[i].name, ms[i][WAKE + (TURNS - WAKE) / 2], ms[i][WAKE + (TURNS - WAKE) / 10]);
    }
    printf("\n");
    [made[0] getBytes:got[0] bytesPerRow:W * 4 fromRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0];
    [made[1] getBytes:got[1] bytesPerRow:W * 4 fromRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0];
    return !memcmp(got[0], got[1], N * 4);
}
#ifdef MORE
#include MORE
#endif
int main(int argc, char **argv)
{
    setbuf(stdout, NULL);
    @autoreleasepool {
        device = MTLCreateSystemDefaultDevice();
        if (!device || ![device supportsFamily:(MTLGPUFamily)1010]) { puts("fg-settle-same: not Apple family 10, nothing compared"); return 0; }
        for (int i = 1; i + 1 < argc; i += 2, ways++) { // name library
            if (!strcmp(argv[i], "quarter")) setenv("WINMAC_METALFX_FG_FLOW_DIV", "4", 1); else unsetenv("WINMAC_METALFX_FG_FLOW_DIV");
            void *l = dlopen(argv[i + 1], RTLD_NOW | RTLD_LOCAL);
            if (!l) { fprintf(stderr, "%s\n", dlerror()); return 1; }
            way[ways].name = argv[i];
            *(void **)&way[ways].init = dlsym(l, "step_init"); *(void **)&way[ways].keep = dlsym(l, "step_keep"); *(void **)&way[ways].make = dlsym(l, "step_make");
            if (!way[ways].init(device)) { fprintf(stderr, "%s: not ready\n", argv[i]); return 1; }
        }
        got[0] = malloc(N * 4); got[1] = malloc(N * 4);
        BOOL same = YES;
        float *z = malloc(M * 4), *m = malloc(M * 8), *see = malloc(N * 12);
        uint32_t *px = malloc(N * 4), *top = malloc(N * 4);
        uint8_t *cov = malloc(N);
        static const struct { const char *name; float ahead, turn, slide; } drive[] = {
            { "stands", 0, 0, 0 }, { "slow", 0.25f, 0, 0 }, { "fast", 1.3f, 0.004f, 0 }, { "very fast", 2.6f, 0, 0.05f }, { "turns", 1.0f, 0.035f, 0 }, { "looks round", 0, 0.06f, 0 }, { "backwards", -0.9f, 0, 0 } };
        for (int kind = 0; kind < 3; kind++) @autoreleasepool { // HDR10 with the HUD apart, HDR10, 8 bits
            const BOOL ten = kind < 2, apart = !kind;
            const char *kinds[] = { "HDR10, HUD apart", "HDR10", "8 bits" };
            MTLPixelFormat f = ten ? MTLPixelFormatRGB10A2Unorm : MTLPixelFormatRGBA8Unorm;
            id<MTLTexture> pic[2] = { tex(f, W, H), tex(f, W, H) }, ui = tex(f, W, H), depth = tex(MTLPixelFormatR32Float, IW, IH), motion = tex(MTLPixelFormatRG32Float, IW, IH);
            id<MTLTexture> cover = apart ? tex(MTLPixelFormatR8Unorm, W, H) : nil;
            for (int i = 0; i < ways; i++) made[i] = tex(f, W, H);
            struct view v = { 0.4f, 0, 0, 0 };
            int n = 0;
            for (int s = 0; s < (int)(sizeof drive / sizeof *drive); s++) {
                for (int k = 0; k < 4; k++, n++) @autoreleasepool { // the first of each is a hard cut
                    struct view p = v;
                    if (!k) { v = (struct view){ 0.4f, 300.0f * s, 0.02f, 977 * s }; p = v; p.z -= drive[s].ahead; p.yaw -= drive[s].turn; p.x -= drive[s].slide; }
                    else { v.z += drive[s].ahead; v.yaw += drive[s].turn; v.x += drive[s].slide; }
                    const struct view now = v, before = p;
                    dispatch_apply(H, dispatch_get_global_queue(0, 0), ^(size_t y) {
                        for (int x = 0; x < W; x++) {
                            struct hit h = look((x + 0.5f) / W, (y + 0.5f) / H, now, before, n);
                            float own, a = over((x + 0.5f) / W, (y + 0.5f) / H, &own);
                            uint32_t r = hash(x + 7919 * n, (int)y);
                            size_t i = y * W + x;
                            px[i] = pack(h.r, h.g, h.b, ten, r);
                            top[i] = a > 0 ? pack(h.r * (1 - a) + own, h.g * (1 - a) + own, h.b * (1 - a) + own, ten, r) : apart ? pack(h.r, h.g, h.b, ten, r >> 8) : px[i];
                            cov[i] = (uint8_t)(a * 255);
                        }
                    });
                    dispatch_apply(IH, dispatch_get_global_queue(0, 0), ^(size_t y) {
                        for (int x = 0; x < IW; x++) {
                            float sx = (x + 0.5f) / IW, sy = (y + 0.5f) / IH;
                            struct hit h = look(sx, sy, now, before, n);
                            size_t i = y * IW + x;
                            z[i] = h.depth; m[2 * i] = (h.px - sx) * IW; m[2 * i + 1] = (h.py - sy) * IH;
                        }
                    });
                    fill(pic[n & 1], px, 4); fill(ui, top, 4); fill(depth, z, 4); fill(motion, m, 8);
                    if (cover) fill(cover, cov, 1);
                    id<MTLTexture> in[5] = { pic[n & 1], pic[~n & 1], ui, depth, motion };
                    char name[96]; snprintf(name, sizeof name, "%s, %s %d", kinds[kind], drive[s].name, k);
                    same &= all_ways(name, in, cover, FOV, !n, ten);
                    if (k == 3 && (s == 0 || s == 2 || s == 4)) if (!times(name, in, cover, FOV)) { printf("%s: not the same after many turns\n", name); same = NO; }
                }
            }
        }
#ifdef MORE
        same &= more();
#endif
        for (int i = 1; i < ways; i++)
            printf("%s against %s: %ld pictures, %ld of %.0f million pixels differ (%ld in the worst picture), by %ld of 255 at most, %.5f %% of full scale on average over all pixels\n",
                   way[i].name, way[0].name, pictures[i], differ[i], pictures[i] * (double)N / 1e6, most[i], worst[i], 100 * off[i] / ((double)pictures[i] * N));
        if (!same) { puts("fg-settle-same: NOT the same picture"); return 1; }
        puts("fg-settle-same: the same picture, byte for byte");
    }
    return 0;
}
HOST
flags="-O2 -Wall -Wno-unused-function -Wno-unused-variable -fobjc-arc -mmacosx-version-min=26.0 -framework Foundation -framework Metal"
lib() { # tree, library, more flags
    mkdir -p "$1/x"
    sed -n '/^static BOOL fg_project_encode_mtl4(/,/^}/p' "$1/tools/metal/bridge/mtl4-fx.h" > "$1/x/encode.h"
    out=$2 tree=$1; shift 2
    clang $flags "$@" -dynamiclib -I"$tree" -I"$tree/x" "$root/step.m" -o "$out"
}
lib "$root/old" "$root/old.dylib"
lib "$root/new" "$root/new.dylib" -DFLOW_DIV=2
lib "$root/new" "$root/quarter.dylib" -DFLOW_DIV=4
# FG_SETTLE_MORE: a file with a function `more` that compares pictures of your own as well (recordings of a game stay out of here).
clang $flags ${FG_SETTLE_MORE:+-DMORE="\"$FG_SETTLE_MORE\""} "$root/same.m" -o "$root/same"
WINMAC_METALFX_FG_SETTLE=1 "$root/same" commit "$root/old.dylib" here "$root/new.dylib" quarter "$root/quarter.dylib"
