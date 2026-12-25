// Frame generation from the scene without its HUD, in HDR10 on the Metal 4 presenter with WINMAC_METALFX_FG_SETTLE=1 (Apple
// family 10; measured on M5 Pro only). The title draws the scene in nits (RG11B10Float), its HUD into a cleared RGBA8
// layer, the layer over the scene in one draw, and the sum as PQ into the picture presented. The layer has the title's
// UI size, which can be larger than the output (3840x2400 over 2304x1440). With the HUD in the two
// pictures a made frame takes HUD pixels along with the scene's motion: second icons, pieces of text. So the scene is
// taken just before the layer goes over it, with the layer's alpha (its coverage), and wmSettle puts the HUD on top.
// WINMAC_METALFX_FG_SCENE=1, which the launcher sets with WINMAC_HDR=1. Recognize the passes by their order, formats and sizes in each frame.
#pragma once

static id<MTLTexture> fg_scene_cover;     // the layer's alpha for the scene in fg_curr_color
static u64 fg_scene_cw, fg_scene_ch, fg_scene_cfmt, fg_scene_cusage;
static const void *fg_scene_target;       // this frame's scene, compared only
static id<MTLTexture> fg_scene_layer;     // the layer cleared after it
static BOOL fg_scene_taken, fg_scene_shown;
static struct { NSUInteger w, h; MTLPixelFormat format; BOOL pq; } fg_scene_out; // the last picture presented
static id<MTLComputePipelineState> fg_scene_pso;
static BOOL fg_scene_failed;

static NSString *const FG_SCENE_SOURCE =
    @"#include <metal_stdlib>\n"
    @"using namespace metal;\n"
    @"kernel void wmScene(texture2d<float, access::read> scene [[texture(0)]], texture2d<float, access::sample> layer [[texture(1)]],\n"
    @"                    texture2d<float, access::write> color [[texture(2)]], texture2d<float, access::write> cover [[texture(3)]],\n"
    @"                    uint2 p [[thread_position_in_grid]])\n"
    @"{\n"
    @"    float3 y = pow(clamp(scene.read(p).rgb / 10000.0f, 0.0f, 1.0f), 0.1593017578125f);\n"
    @"    color.write(float4(pow((0.8359375f + 18.8515625f * y) / (1.0f + 18.6875f * y), 78.84375f), 1.0f), p);\n"
    @"    // A layer larger than the output is scaled down as the title's own draw over the scene scales it.\n"
    @"    constexpr sampler scaled(coord::normalized, filter::linear, address::clamp_to_edge);\n"
    @"    float2 size = float2(cover.get_width(), cover.get_height());\n"
    @"    bool same = layer.get_width() == cover.get_width() && layer.get_height() == cover.get_height();\n"
    @"    cover.write(float4(same ? layer.read(p).a : layer.sample(scaled, (float2(p) + 0.5f) / size).a), p);\n"
    @"}\n";

static BOOL fg_scene_on(void)
{
    if (!fg_scene_enabled || fg_scene_failed || !fg_scene_out.pq || !mfx_fg_enabled || !fg_project_enabled || fg_project_failed
        || fg_settle_mode() != 1 || !fg_settle_pso || fg_split_refusals >= 8) return NO;
    if (!fg_scene_pso) {
        NSError *e = nil;
        id<MTLFunction> f = [[device newLibraryWithSource:FG_SCENE_SOURCE options:nil error:&e] newFunctionWithName:@"wmScene"];
        fg_scene_pso = f ? [device newComputePipelineStateWithFunction:f error:&e] : nil;
        if (!fg_scene_pso) {
            fprintf(stderr, "winmac_metal: FG scene: %s\n", e.localizedDescription.UTF8String ?: "not made");
            fg_scene_failed = YES;
        }
    }
    return !fg_scene_failed;
}

// Exactly one draw in the pass that starts at `at`.
static BOOL fg_scene_one_draw(const u64 *w, u64 at, u64 count)
{
    unsigned draws = 0;
    while (at < count) {
        u64 op = w[at] & 0xffff, size = (w[at] >> 16) & 0xffff;
        if (!size || size > count - at || op == K_PASS) return NO;
        if (op == K_END_PASS) return draws == 1;
        draws += op == K_DRAW || op == K_DRAW_INDEXED;
        at += size;
    }
    return NO;
}

// A HUD layer for this output: its size, or up to four times it in the same shape (within a pixel of rounding).
static BOOL fg_scene_layer_size(NSUInteger w, NSUInteger h, NSUInteger out_w, NSUInteger out_h)
{
    if (w < out_w || h < out_h || w > 4 * out_w || h > 4 * out_h) return NO;
    NSUInteger a = w * out_h, b = h * out_w;
    return (a > b ? a - b : b - a) <= w + out_w;
}

// Each render pass in order, before it is encoded; `o` its words, its commands from `at`. YES: the layer goes over the
// scene in it, so the scene and the layer are to be taken now. Under submit_lock.
static BOOL fg_scene_pass(const u64 *o, const u64 *w, u64 at, u64 count)
{
    __unsafe_unretained id<MTLTexture> t = o[0] ? OBJ(o[0]) : nil;
    if (!t || !fg_scene_out.w || !fg_scene_out.h) return NO;
    BOOL full = t.width == fg_scene_out.w && t.height == fg_scene_out.h;
    if ((!full && !fg_scene_layer_size(t.width, t.height, fg_scene_out.w, fg_scene_out.h)) || !fg_scene_on()) return NO;
    const void *base = (__bridge const void *)(t.parentTexture ?: t);
    MTLPixelFormat f = t.pixelFormat;
    BOOL loaded = !(o[2] & 0xffff), cleared = (o[2] & 0xff) == 1;
    if (!full && f != MTLPixelFormatRGBA8Unorm && f != MTLPixelFormatRGBA8Unorm_sRGB) return NO;
    if (f == MTLPixelFormatRG11B10Float) {
        if (fg_scene_layer && base == fg_scene_target && loaded && !o[1]
            && (t.usage & MTLTextureUsageShaderRead) && (fg_scene_layer.usage & MTLTextureUsageShaderRead)
            && fg_scene_one_draw(w, at, count)) return YES;
        fg_scene_target = base;
        fg_scene_layer = nil;
        fg_scene_taken = fg_scene_shown = NO;
    } else if (f == MTLPixelFormatRGBA8Unorm || f == MTLPixelFormatRGBA8Unorm_sRGB) {
        if (cleared && fg_scene_target && !fg_scene_taken) fg_scene_layer = t;
    } else if (f == fg_scene_out.format && fg_scene_taken && fg_composite_check(o, w, at, count, NULL)) {
        // The sum goes into a picture to present, and nothing after it writes there in this submission.
        fg_composite_target = t;
        fg_scene_shown = YES;
    }
    return NO;
}

// WINMAC_METALFX_FG_SHADOWS (off by default): the settle step's checks for a shadow that stays with a car, which came with
// the pictures above, for made frames that have the HUD in them too. 1: in HDR10 only. PQ steps between a shadow and the
// road beside it are a third of SDR's, so the older checks take the two for one light and move the shadow along with the
// road. all: in SDR too, where fewer shadows go wrong and far road markings get a little softer.
static BOOL fg_shadow_checks(void)
{
    static int mode = -1;
    if (mode < 0) {
        const char *e = getenv("WINMAC_METALFX_FG_SHADOWS");
        mode = !e ? 0 : !strcmp(e, "1") ? 1 : !strcmp(e, "all") ? 2 : 0;
        if (mode) fprintf(stderr, "winmac_metal: FG settle: fixed shadows are looked for in %s\n", mode == 1 ? "HDR10 pictures" : "every picture");
    }
    return mode == 2 || (mode == 1 && fg_scene_out.pq);
}

static void fg_scene_next(id<MTLTexture> src, BOOL pq)
{
    fg_scene_target = NULL;
    fg_scene_layer = nil;
    fg_scene_taken = fg_scene_shown = NO;
    if (!src) return;
    fg_scene_out.w = src.width;
    fg_scene_out.h = src.height;
    fg_scene_out.format = src.pixelFormat;
    // On M5 HDR, retry scene separation after a cooldown instead of latching
    // permanently into full-frame interpolation after eight failed transitions.
    static unsigned retry_wait;
    if (!fg_scene_enabled || !pq || fg_split_refusals < 8) retry_wait = 0;
    else if (++retry_wait >= 60) {
        retry_wait = 0;
        fg_split_refusals = 0;
    }
    fg_scene_out.pq = pq && (src.pixelFormat == MTLPixelFormatRGB10A2Unorm || src.pixelFormat == MTLPixelFormatBGR10A2Unorm);
}
