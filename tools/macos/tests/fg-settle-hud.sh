#!/bin/sh
# Apple family 10 (M5 Pro only). Synthetic 1440p HDR scene, moving background,
# translucent and opaque HUD. Run the Metal 4 presenter with no title or window.
set -eu
cd "$(dirname "$0")/../../.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
{
    sed -n "/^cat > .*winmac-family.h.*'HEADER'$/,/^HEADER$/ {/^cat >/d; /^HEADER$/!p; }" tools/macos/metal-bridge.sh
    sed -n '/^#import <AppKit\/AppKit.h>/,/^OBJC$/ { /^OBJC$/!p; }' tools/macos/metal-bridge.sh
    cat <<'TEST'
#include <assert.h>
#if WINMAC_HAVE_MTL4
enum { FIRST = 20, W = 2560, H = 1440, IW = 1728, IH = 972 };
static int LS = 1; // the HUD layer over the output: 1, or 2 as where the title's UI is larger than the output
static uint32_t hash(int x, int y) { uint32_t h = x * 374761393u + y * 668265263u; h = (h ^ (h >> 13)) * 1274126177u; return h ^ (h >> 16); }
static float noise(float x, float y, float s)
{
    x /= s; y /= s;
    int a = floorf(x), b = floorf(y);
    float u = x - a, v = y - b;
#define N(i, j) ((hash(a + (i), b + (j)) & 1023) / 1023.0f)
    return (N(0, 0) * (1 - u) + N(1, 0) * u) * (1 - v) + (N(0, 1) * (1 - u) + N(1, 1) * u) * v;
}
// Glyphs of 12x15 made of 3x3 dots, in cells of 16x20.
static BOOL text(int x, int y)
{
    if (x < 300 || x >= 1000 || y < 1200 || y >= 1260) return NO;
    int cx = (x - 300) / 16, cy = (y - 1200) / 20, gx = (x - 300) % 16, gy = (y - 1200) % 20;
    return gx < 12 && gy < 15 && (hash(gx / 3 + cx * 11, gy / 3 + cy * 17) & 3) < 2;
}
// A dark see-through panel with soft-edged text on it, and a round panel with a rim whose own picture moves.
static BOOL plate(int x, int y) { return x >= 1150 && x < 1650 && y >= 1180 && y < 1290; }
static float soft(int x, int y)
{
    if (x < 1170 || x >= 1630 || y < 1200 || y >= 1270) return 0;
    int cx = (x - 1170) / 18, cy = (y - 1200) / 24, gx = (x - 1170) % 18, gy = (y - 1200) % 24;
    float n = 0;
    for (int j = -1; j <= 1; ++j) for (int i = -1; i <= 1; ++i) {
        int a = gx + i, b = gy + j;
        n += a >= 0 && b >= 0 && a < 13 && b < 17 && (hash(a / 4 + cx * 11, b / 4 + cy * 17) & 3) < 2;
    }
    return n / 9;
}
static BOOL glow(int x, int y) { return x >= 1500 && x < 2300 && y >= 300 && y < 800; }
static float map_at(int x, int y) { return hypotf(x - 2150, y - 1180); }
static BOOL near_text(int x, int y) { return x > 230 && x < 1070 && y > 1130 && y < 1330; }
static uint32_t shade(int px, int py, float t, float vx, float vy, BOOL hud)
{
    float x = px + 0.5f - t * vx, y = py + 0.5f - t * vy;
    float g = 0.25f + 0.2f * noise(x, y, 6) + 0.15f * noise(x + 99, y, 40);
    if (fmodf(fmodf(x, 220) + 220, 220) < 30 && fmodf(fmodf(y, 90) + 90, 90) < 14) g = 0.7f; // marks on it
    if (glow(px, py)) { // reflected lights: they stay while the background goes, and shimmer with it
        float n = noise(px, py + t * 2, 45);
        g = g * 0.6f + 0.5f * n * n * (0.7f + 0.6f * noise(x, y, 10));
    }
    if (hud && text(px, py)) g = 0.78f;
    if (hud && plate(px, py)) { g = g * 0.45f + 0.08f; g += (0.78f - g) * soft(px, py); }
    float away = map_at(px, py);
    if (hud && away < 140) {
        float mx = px - t * 3, my = py + t * 5;
        g = 0.3f + 0.08f * noise(mx, my, 30);
        if (fmodf(mx + 1000, 47) < 6 || fmodf(my + 1000, 61) < 6) g = 0.55f;
        if (away > 133) g = 0.75f;
    }
    uint32_t v = (uint32_t)(g * 1023 + 0.5f);
    return 3u << 30 | v << 20 | v << 10 | v;
}
static id<MTLTexture> tex(MTLPixelFormat f, NSUInteger w, NSUInteger h)
{
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:f width:w height:h mipmapped:NO];
    d.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite | MTLTextureUsageRenderTarget;
    d.storageMode = MTLStorageModeShared;
    id<MTLTexture> t = [device newTextureWithDescriptor:d];
    assert(t);
    make_resident(t);
    return t;
}
static void fill(id<MTLTexture> t, const void *p) { [t replaceRegion:MTLRegionMake2D(0, 0, t.width, t.height) mipmapLevel:0 withBytes:p bytesPerRow:t.width * 4]; }
// What the presenter made (a private texture), read back once its queues are done.
static uint32_t *read_back(id<MTLTexture> t) API_AVAILABLE(macos(26.0))
{
    dispatch_semaphore_t idle = dispatch_semaphore_create(0);
    id<MTLSharedEvent> done = [device newSharedEvent];
    [(id<MTL4CommandQueue>)mtl4_queue signalEvent:done value:1];
    [done notifyListener:[MTLSharedEventListener new] atValue:1 block:^(id<MTLSharedEvent> e, uint64_t v) { (void)e; (void)v; dispatch_semaphore_signal(idle); }];
    assert(!dispatch_semaphore_wait(idle, dispatch_time(DISPATCH_TIME_NOW, 20 * NSEC_PER_SEC)));
    id<MTLBuffer> b = [device newBufferWithLength:W * H * 4 options:MTLResourceStorageModeShared];
    id<MTLCommandQueue> q = [device newCommandQueue];
    id<MTLCommandBuffer> c = [q commandBuffer];
    id<MTLBlitCommandEncoder> e = [c blitCommandEncoder];
    [e copyFromTexture:t sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0, 0, 0) sourceSize:MTLSizeMake(W, H, 1)
              toBuffer:b destinationOffset:0 destinationBytesPerRow:W * 4 destinationBytesPerImage:W * H * 4];
    [e endEncoding];
    [c commit];
    [c waitUntilCompleted];
    assert(!c.error);
    uint32_t *p = malloc(W * H * 4);
    memcpy(p, b.contents, W * H * 4);
    return p;
}
static u64 shown;
static void show(CAMetalLayer *layer, id<MTLRenderPipelineState> pipe, id<MTLTexture> src) API_AVAILABLE(macos(26.0))
{
    @autoreleasepool {
        id<CAMetalDrawable> made = [layer nextDrawable], real = [layer nextDrawable];
        assert(made && real);
        struct present_args a = {.texture = (u64)(uintptr_t)(__bridge void *)src, .frame = ++shown, .pq = 1};
        pthread_mutex_lock(&submit_lock);
        assert(present_mtl4_body_impl(&a, real, made, real.texture, NO, (MTLViewport){0, 0, W, H, 0, 1}, pipe, now_ns(), 0, 0, 0));
        assert(a.ok);
    }
}
static double error_of(const uint32_t *got, const uint32_t *want, int kind)
{
    double sum = 0;
    long n = 0;
    for (int y = 150; y < H - 100; ++y) for (int x = 150; x < W - 150; ++x) {
        int k = text(x, y) ? 1 : plate(x, y) ? (soft(x, y) > 0 ? 4 : 3) : map_at(x, y) < 140 ? 5 : near_text(x, y) || map_at(x, y) < 210 ? 2 : glow(x, y) ? 6 : 0;
        if (k != kind) continue;
        sum += abs((int)(got[y * W + x] & 1023) - (int)(want[y * W + x] & 1023));
        ++n;
    }
    return sum / n;
}
// With the title's passes: the scene in nits, a HUD layer with its cover, their sum in light as PQ with a dither.
static float light(float v) { v = powf(v, 1 / 78.84375f); return powf(fmaxf(v - 0.8359375f, 0) / (18.8515625f - 18.6875f * v), 1 / 0.1593017578125f); }
static float pq(float v) { v = powf(v, 0.1593017578125f); return powf((0.8359375f + 18.8515625f * v) / (1 + 18.6875f * v), 78.84375f); }
static float scene_at(int px, int py, float t, float vx, float vy) { return (shade(px, py, t, vx, vy, NO) & 1023) / 1023.0f; }
static float hud_of(int x, int y, float t, float *own) // its cover, and its light over 10000 nits
{
    if (text(x, y)) { *own = light(0.55f); return 1; }
    if (plate(x, y)) { float a = 0.55f + 0.45f * soft(x, y); *own = light(0.5f) * soft(x, y); return a; }
    if (map_at(x, y) < 140) { *own = light(((shade(x, y, t, 0, 0, YES)) & 1023) / 1023.0f) * 0.8f; return 0.8f; }
    *own = 0;
    return 0;
}
static uint32_t *summed(float t, float hud_t, float vx, float vy)
{
    uint32_t *p = malloc(W * H * 4);
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        float own, a = hud_of(x, y, hud_t, &own), g = pq(light(scene_at(x, y, t, vx, vy)) * (1 - a) + own);
        uint32_t v = (uint32_t)fmaxf(0, g * 1023 + 0.5f + ((hash(x, y) & 255) / 255.0f - 0.5f) * 1.3f);
        p[y * W + x] = 3u << 30 | v << 20 | v << 10 | v;
    }
    return p;
}
static id<MTLRenderPipelineState> nothing(MTLPixelFormat f)
{
    id<MTLLibrary> lib = [device newLibraryWithSource:@"#include <metal_stdlib>\nusing namespace metal; vertex float4 v() { return float4(-3, -3, 0, 1); } fragment float4 f() { return 1; }" options:nil error:nil];
    MTLRenderPipelineDescriptor *d = [MTLRenderPipelineDescriptor new];
    d.vertexFunction = [lib newFunctionWithName:@"v"];
    d.fragmentFunction = [lib newFunctionWithName:@"f"];
    d.colorAttachments[0].pixelFormat = f;
    return [device newRenderPipelineStateWithDescriptor:d error:nil];
}
static u64 words_of(id o) { return (u64)(uintptr_t)(__bridge void *)o; }
static void title_frame(float t, float vx, float vy, id<MTLTexture> src)
{
    static id<MTLTexture> scene, layer, drawn;
    static id<MTLRenderPipelineState> over, encode;
    static u64 st[400];
    if (!scene) {
        scene = tex(MTLPixelFormatRG11B10Float, W, H);
        layer = tex(MTLPixelFormatRGBA8Unorm, W * LS, H * LS);
        drawn = tex(MTLPixelFormatRGBA8Unorm, W * LS, H * LS);
        over = nothing(MTLPixelFormatRG11B10Float);
        encode = nothing(MTLPixelFormatRGB10A2Unorm);
    }
    float *nits = malloc(W * H * 16);
    uint32_t *hud = malloc((size_t)W * H * 4 * LS * LS);
    for (int y = 0; y < H; ++y) for (int x = 0; x < W; ++x) {
        float own, g = light(scene_at(x, y, t, vx, vy)) * 10000;
        int e = 0;
        float m = frexpf(fmaxf(g, 1e-4f), &e) * 2; // 1..2
        uint32_t f6 = (uint32_t)(e - 1 + 15) << 6 | (uint32_t)((m - 1) * 64), f5 = (uint32_t)(e - 1 + 15) << 5 | (uint32_t)((m - 1) * 32);
        ((uint32_t *)nits)[y * W + x] = f6 | f6 << 11 | f5 << 22;
        uint32_t a = (uint32_t)(hud_of(x, y, t, &own) * 255 + 0.5f) << 24;
        for (int j = 0; j < LS; ++j) for (int i = 0; i < LS; ++i) hud[(size_t)(y * LS + j) * W * LS + x * LS + i] = a;
    }
    fill(scene, nits);
    fill(drawn, hud);
    free(nits); free(hud);
    uint32_t *sum = summed(t, t, vx, vy);
    fill(src, sum);
    free(sum);
    u64 n = 0;
    memset(st, 0, sizeof st);
    for (int k = 0; k < 4; ++k) {
        u64 *o = st + n + 1;
        st[n] = K_PASS | 53ull << 16;
        o[0] = words_of(k == 1 ? layer : k == 3 ? src : scene);
        o[2] = k == 1;
        o[48] = k == 1 ? W * LS : W; o[49] = k == 1 ? H * LS : H; o[50] = o[51] = 1;
        n += 53;
        if (k > 1) {
            st[n] = K_RENDER_PIPELINE | 3ull << 16; st[n + 1] = words_of(k == 2 ? over : encode); n += 3;
            st[n] = K_DRAW | 6ull << 16; st[n + 1] = MTLPrimitiveTypeTriangle; st[n + 3] = 6; st[n + 4] = 1; n += 6;
        }
        st[n++] = K_END_PASS | 1ull << 16;
        if (k == 1) {
            st[n] = K_COPY_TEXTURE | 16ull << 16;
            o = st + n + 1;
            o[0] = words_of(drawn); o[6] = W * LS; o[7] = H * LS; o[8] = 1; o[9] = words_of(layer);
            n += 16;
        }
    }
    struct submit_args sa = {.stream = (u64)(uintptr_t)st, .words = n};
    submit(&sa);
    assert(sa.ok);
}
int main(int argc, char **argv)
{
    setbuf(stdout, NULL);
    if (argc > 2) LS = atoi(argv[2]);
    // The title's UI size over its output: the same, larger in the same shape (16:10 seen in play), and what is no HUD layer.
    assert(fg_scene_layer_size(2560, 1440, 2560, 1440) && fg_scene_layer_size(3840, 2400, 2304, 1440));
    assert(fg_scene_layer_size(3840, 2160, 2560, 1440) && fg_scene_layer_size(3840, 2160, 1366, 768) && fg_scene_layer_size(3840, 2400, 1280, 800));
    assert(!fg_scene_layer_size(3840, 2160, 2304, 1440) && !fg_scene_layer_size(1344, 840, 2304, 1440) && !fg_scene_layer_size(2048, 2048, 1920, 1080));
    if (@available(macOS 26.0, *)) @autoreleasepool {
        static u64 words[3];
        struct init_args ia = {.abi = ABI, .completion = (u64)(uintptr_t)words, .errors = (u64)(uintptr_t)(words + 1), .gpu_ns = (u64)(uintptr_t)(words + 2), .flags = 1};
        init(&ia);
        assert(ia.ok);
        if (gpu_family != 1010) { puts("not Apple family 10: only built"); return 0; }
        mfx_fg_init();
        assert(mfx_fg_enabled && fg_project_enabled && fg_settle_pso && mtl4_fx_is_ready);
        CAMetalLayer *layer = [CAMetalLayer layer];
        layer.device = device;
        layer.pixelFormat = MTLPixelFormatBGR10A2Unorm;
        layer.drawableSize = CGSizeMake(W, H);
        layer.maximumDrawableCount = 3;
        [(id<MTL4CommandQueue>)mtl4_disp_queue addResidencySet:layer.residencySet];
        NSError *e = nil;
        id<MTLLibrary> lib = [device newLibraryWithSource:
            @"#include <metal_stdlib>\nusing namespace metal; struct V { float4 p [[position]]; };\n"
            @"vertex V v(uint i [[vertex_id]]) { return { float4(i == 1 ? 3 : -1, i == 2 ? -3 : 1, 0, 1) }; }\n"
            @"fragment float4 f(V v [[stage_in]], texture2d<float> t [[texture(0)]]) { return t.read(uint2(v.p.xy)); }" options:nil error:&e];
        MTLRenderPipelineDescriptor *pd = [MTLRenderPipelineDescriptor new];
        pd.vertexFunction = [lib newFunctionWithName:@"v"];
        pd.fragmentFunction = [lib newFunctionWithName:@"f"];
        pd.colorAttachments[0].pixelFormat = layer.pixelFormat;
        id<MTLRenderPipelineState> pipe = [device newRenderPipelineStateWithDescriptor:pd error:&e];
        assert(pipe);
        id<MTLTexture> src = tex(MTLPixelFormatRGB10A2Unorm, W, H);
        // Repeated projection refusals must not permanently disable scene separation.
        fg_split_refusals = 8;
        for (int i = 0; i < 59; i++) fg_scene_next(src, YES);
        assert(fg_split_refusals == 8);
        fg_scene_next(src, YES);
        assert(fg_split_refusals == 0);
        fg_scene_next(src, NO);
        fg_depth_r32f = tex(MTLPixelFormatR32Float, IW, IH);
        fg_motion_snap = tex(MTLPixelFormatRG16Float, IW, IH);
        float *z = malloc(IW * IH * 4);
        for (int i = 0; i < IW * IH; ++i) z[i] = 0.02f;
        fill(fg_depth_r32f, z);
        static const float speed[][2] = {{3, 1}, {12, -4}, {24, 8}, {48, 16}, {110, 30}};
        const int first = LS > 1 ? 4 : 0; // the larger layer: the fastest motion only
        for (int s = first; s < 5; ++s) {
            float vx = speed[s][0], vy = speed[s][1];
            __fp16 *m = malloc(IW * IH * 4);
            for (int i = 0; i < IW * IH; ++i) { m[2 * i] = -vx * IW / W; m[2 * i + 1] = -vy * IH / H; }
            // The first frame starts the history, the next is a reset, the rest are the step's or MetalFX's own.
            for (int f = -FIRST; f <= 1; ++f) {
                pthread_mutex_lock(&submit_lock); // idle queues: the pictures are written from here
                pthread_mutex_unlock(&submit_lock);
                if (fg_interp_out) free(read_back(fg_interp_out));
                title_frame(f, vx, vy, src);
                fill(fg_motion_snap, m);
                fg_snap_w = IW; fg_snap_h = IH;
                fg_snap_mv_sx = fg_snap_mv_sy = 1;
                fg_snap_near = 0.1f; fg_snap_far = 1000; fg_snap_fov = 60; fg_snap_dt = 1 / 30.0f;
                fg_snap_depth_rev = 1;
                fg_snap_reset = f == -FIRST;
                atomic_store(&fg_snap_valid, 1);
                // The test draws slowly; the game would not. One frame of 60 ms: WINMAC_METALFX_FG_HITCH_SKIP is on.
                fg_prev_time_ns = f == -FIRST ? 0 : now_ns() - (f == -1 ? 60000000ull : 33000000ull);
                show(layer, pipe, src);
                // Neither the first frame after a gap nor the one after a slow frame is MetalFX's, and none is left out.
                // The very first pictures are without the scene (its size is not known yet): one more frame to start its history.
                if (f > -FIRST + (s == first ? 2 : 0)) assert(fg_was_projected && fg_project_ready);
            }
            uint32_t *got = read_back(fg_interp_out), *want = summed(0.5f, 1, vx, vy);
            double e[7];
            for (int k = 0; k < 7; ++k) e[k] = error_of(got, want, k);
            if (argc > 1) printf("passes background moves %3.0f,%3.0f: mean error of 1023: background %5.1f, text %5.1f, beside the HUD %5.1f, panel %5.1f, its text %5.1f, round %5.1f, reflections %5.1f\n",
                                 vx, vy, e[0], e[1], e[2], e[3], e[4], e[5], e[6]);
            assert(fg_made_layered && fg_was_projected);
            // Beside and behind the HUD it is as good as on the open background.
            assert(e[0] < 5 && e[1] < 0.6 && e[2] < e[0] + 3 && e[3] < 5 && e[4] < 5 && e[5] < 3);
            // The split alone leaves the fastest reflection at about 91 code values.
            if (vx == 110) assert(e[6] < 55);
            free(got); free(want); free(m);
        }
        free(z);
        assert(!words[1]);
    }
    return 0;
}
#else
int main(void) { puts("no Metal 4 in this SDK"); return 0; }
#endif
TEST
} > "$tmp/t.m"
/usr/bin/clang -O1 -w -mmacosx-version-min=15.0 -fobjc-arc -iquote . -iquote tools/metal/frame-replay -iquote tools/metal/bridge "$tmp/t.m" \
    tools/metal/bridge/dualsense.m -framework CoreAudio -framework GameController -framework CoreHaptics \
    -framework Metal -framework MetalFX -framework QuartzCore -framework Foundation -framework AppKit -o "$tmp/t"
env WINMAC_METALFX_FG_HITCH_SKIP=1 WINMAC_METALFX_FG=1 WINMAC_METALFX_FG_PROJECT=1 WINMAC_METALFX_FG_SETTLE=1 WINMAC_METAL4_CMD=1 WINMAC_METAL_CACHE=0 \
    WINMAC_METALFX_FG_SCENE=1 "$tmp/t" --table 2> "$tmp/log" || { cat "$tmp/log" >&2; exit 1; }
# A HUD layer twice the output, as with a 3840x2400 UI over a smaller picture.
env WINMAC_METALFX_FG_HITCH_SKIP=1 WINMAC_METALFX_FG=1 WINMAC_METALFX_FG_PROJECT=1 WINMAC_METALFX_FG_SETTLE=1 WINMAC_METAL4_CMD=1 WINMAC_METAL_CACHE=0 \
    WINMAC_METALFX_FG_SCENE=1 "$tmp/t" --table 2 2> "$tmp/log" || { cat "$tmp/log" >&2; exit 1; }
