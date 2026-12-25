#!/bin/sh
# Exercise the exact pass recognizer and, on supported Macs, the live FG switch without title files.
set -eu
cd "$(dirname "$0")/../../.."
tmp=$(mktemp -d)
trap 'rm -f "$tmp/test"; rmdir "$tmp"' EXIT
{
    # The bridge compiler pre-includes this generated header.
    sed -n "/^cat > .*winmac-family.h.*'HEADER'$/,/^HEADER$/ {/^cat >/d; /^HEADER$/!p; }" tools/macos/metal-bridge.sh
    sed -n '/^#import <AppKit\/AppKit.h>/,/^OBJC$/ { /^OBJC$/!p; }' tools/macos/metal-bridge.sh
    cat <<'TEST'
#include <assert.h>
#define OP(kind, words) ((u64)(kind) | ((u64)(words) << 16))
int main(void)
{
    struct graphics_args g = {
        .kind = 1, .samples = 1, .fragment = 1,
        .colors = {MTLPixelFormatRGBA8Unorm}, .blend = {0x78284143}
    };
    assert(fg_composite_blend(&g));
    g.depth = MTLPixelFormatDepth32Float;
    assert(!fg_composite_blend(&g));
    g.depth = 0;
    g.blend[0] ^= 1;
    assert(!fg_composite_blend(&g));
    // HDR10 formats (RGB10A2Unorm / BGR10A2Unorm): accept over, SrcAlpha/OneMinusSrcAlpha, and RGB-only mask;
    // reject unblended and non-HDR10 float formats.
    struct graphics_args h10 = {
        .kind = 1, .samples = 1, .fragment = 1,
        .colors = {MTLPixelFormatRGB10A2Unorm}, .blend = {0x78284143}
    };
    assert(!fg_composite_blend(&h10));
    assert(!fg_project_color_format(MTLPixelFormatRGB10A2Unorm));
    fg_scene_enabled = YES;
    assert(fg_composite_blend(&h10));
    h10.colors[0] = MTLPixelFormatBGR10A2Unorm;
    assert(fg_composite_blend(&h10));
    h10.colors[0] = MTLPixelFormatRGB10A2Unorm;
    u64 src_alpha_over = 1 | (MTLBlendFactorSourceAlpha << 1) | (MTLBlendFactorOneMinusSourceAlpha << 6)
        | (MTLBlendFactorOne << 14) | (MTLBlendFactorOneMinusSourceAlpha << 19)
        | ((u64)MTLColorWriteMaskAll << 27);
    h10.blend[0] = src_alpha_over;
    assert(fg_composite_blend(&h10));
    u64 rgb_only_over = 1 | (MTLBlendFactorOne << 1) | (MTLBlendFactorOneMinusSourceAlpha << 6)
        | (MTLBlendFactorOne << 14) | (MTLBlendFactorOneMinusSourceAlpha << 19)
        | (7ull << 27);
    h10.blend[0] = rgb_only_over;
    assert(fg_composite_blend(&h10));
    h10.blend[0] = src_alpha_over ^ 1;
    assert(!fg_composite_blend(&h10));
    h10.colors[0] = MTLPixelFormatRGBA16Float;
    h10.blend[0] = 0x78284143;
    assert(!fg_composite_blend(&h10));
    assert(fg_project_color_format(MTLPixelFormatRGBA8Unorm));
    assert(fg_project_color_format(MTLPixelFormatRGB10A2Unorm));
    assert(fg_project_color_format(MTLPixelFormatBGR10A2Unorm));
    assert(!fg_project_color_format(MTLPixelFormatRGBA16Float));

    u64 pass[52] = {1};
    u64 stream[] = {
        OP(K_RENDER_PIPELINE, 3), 9, 0,
        OP(K_DRAW, 6), MTLPrimitiveTypeTriangle, 0, 6, 1, 0,
        OP(K_END_PASS, 1), OP(K_BARRIER, 1)
    };
    assert(fg_composite_pipeline(pass, stream, 0, 11) == 9);
    for (unsigned i = 0; i < 10; ++i) assert(!fg_composite_pipeline(pass, stream, 0, i));
    // Mip, actions, second target, depth, stencil, multisampling, layers.
    unsigned fields[] = {1, 2, 5, 40, 44, 50, 51};
    for (unsigned j = 0; j < sizeof fields / sizeof *fields; ++j) {
        unsigned i = fields[j];
        pass[i] = 2;
        assert(!fg_composite_pipeline(pass, stream, 0, 11));
        pass[i] = 0;
    }
    stream[10] = OP(K_DISPATCH, 12);
    assert(!fg_composite_pipeline(pass, stream, 0, 11));
    u64 later[17] = {OP(K_BARRIER, 1), OP(K_COPY_TEXTURE, 16)};
    assert(!fg_read_only_tail(later, 0, 17));
    // Buffer-to-buffer K_COPY (len 6) after K_END_PASS cannot touch the presented texture.
    u64 with_copy[] = {
        OP(K_RENDER_PIPELINE, 3), 9, 0,
        OP(K_DRAW, 6), MTLPrimitiveTypeTriangle, 0, 6, 1, 0,
        OP(K_END_PASS, 1), OP(K_COPY, 6), 0, 0, 0, 0, 0
    };
    assert(fg_composite_pipeline(pass, with_copy, 0, 16) == 9);
    assert(fg_read_only_tail(with_copy, 10, 16));
    // Truncated or wrong-length K_COPY must still be rejected.
    assert(!fg_composite_pipeline(pass, with_copy, 0, 15));
    assert(!fg_read_only_tail(with_copy, 10, 15));
    with_copy[10] = OP(K_COPY, 5);
    assert(!fg_composite_pipeline(pass, with_copy, 0, 15));
    assert(!fg_read_only_tail(with_copy, 10, 15));
    u64 disp_same[12] = {OP(K_DISPATCH, 12)};
    assert(!fg_read_only_tail(disp_same, 0, 12));
    stream[6] = 3;
    assert(!fg_composite_pipeline(pass, stream, 0, 10));
    stream[6] = 6;
    stream[3] = OP(K_DRAW_INDEXED, 6);
    assert(!fg_composite_pipeline(pass, stream, 0, 10));
    stream[3] = OP(K_DRAW, 0);
    assert(!fg_composite_pipeline(pass, stream, 0, 10));
    u64 twice[] = {OP(K_RENDER_PIPELINE, 3), 9, 0, OP(K_DRAW, 6), 3, 0, 6, 1, 0,
                   OP(K_DRAW, 6), 3, 0, 6, 1, 0, OP(K_END_PASS, 1)};
    assert(!fg_composite_pipeline(pass, twice, 0, 16));
    // Single-plane UI split is decoupled from M5-only projection and is opt-in.
    assert(!fg_ui_split_env(NO, NULL));
    assert(!fg_ui_split_env(NO, ""));
    assert(fg_ui_split_env(NO, "1"));
    assert(fg_ui_split_env(NO, "on"));
    assert(!fg_ui_split_env(NO, "0"));
    assert(!fg_ui_split_env(NO, "off"));
    assert(!fg_ui_split_env(NO, "false"));
    assert(fg_ui_split_env(YES, "0"));
    // Buffer-only tail ops (K_COPY/K_FILL/K_BARRIER) cannot write fg_composite_target;
    // dispatches and untargeted texture copies still invalidate it.
    u64 buf_tail[12] = {OP(K_BARRIER, 1), OP(K_COPY, 6), 0, 0, 0, 0, 0, OP(K_FILL, 5), 0, 0, 0, 0};
    assert(fg_tail_target_write_op(nil, buf_tail, 0, 12) == 0);
    u64 disp_tail[12] = {OP(K_DISPATCH, 12)};
    assert(fg_tail_target_write_op(nil, disp_tail, 0, 12) == K_DISPATCH);
    assert(fg_tail_target_write_op(nil, later, 0, 17) == K_COPY_TEXTURE);
#if WINMAC_HAVE_MFX_FG
    @autoreleasepool {
        device = MTLCreateSystemDefaultDevice();
        if (@available(macOS 26.0, *)) {
            if ([device supportsFamily:(MTLGPUFamily)1010] &&
                [MTLFXFrameInterpolatorDescriptor supportsDevice:device]) {
                setenv("WINMAC_METALFX_FG", "0", 1);
                fg_project_enabled = YES;
                mfx_fg_init();
                assert(!mfx_fg_enabled);
                struct panel_args toggle = {.op = 2, .slot = 0, .value = 1};
                panel(&toggle);
                assert(toggle.ok && toggle.value && fg_risk_pso);
                for (int n = 0; n < 6; ++n) fg_motion_result(NO);
                assert(!atomic_load(&fg_motion_hold));
                toggle.value = 2;
                panel(&toggle);
                assert(toggle.ok && !toggle.value);
                puts("Live FG switch and projection guard passed");
                // GPU test: RGB10A2Unorm projection preserves HUD pixels where ui != current.
                const NSUInteger tw = 640, th = 360, ow = 1280, oh = 720;
                id<MTLCommandQueue> q = [device newCommandQueue];
                id<MTLFence> gate = [device newFence];
                MTLTextureDescriptor *cd = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGB10A2Unorm width:ow height:oh mipmapped:NO];
                cd.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
                cd.storageMode = MTLStorageModeShared;
                id<MTLTexture> cur = [device newTextureWithDescriptor:cd];
                id<MTLTexture> prev = [device newTextureWithDescriptor:cd];
                id<MTLTexture> ui = [device newTextureWithDescriptor:cd];
                id<MTLTexture> dst = [device newTextureWithDescriptor:cd];
                MTLTextureDescriptor *dd = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatR32Float width:tw height:th mipmapped:NO];
                dd.usage = MTLTextureUsageShaderRead;
                dd.storageMode = MTLStorageModeShared;
                id<MTLTexture> dep = [device newTextureWithDescriptor:dd];
                MTLTextureDescriptor *md = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRG16Float width:tw height:th mipmapped:NO];
                md.usage = MTLTextureUsageShaderRead;
                md.storageMode = MTLStorageModeShared;
                id<MTLTexture> mv = [device newTextureWithDescriptor:md];
                uint32_t *cur_px = calloc(ow * oh, sizeof(uint32_t));
                uint32_t *prev_px = calloc(ow * oh, sizeof(uint32_t));
                uint32_t *ui_px = calloc(ow * oh, sizeof(uint32_t));
                uint32_t *dst_px = calloc(ow * oh, sizeof(uint32_t));
                uint32_t scene_a = (3u << 30) | (100u << 20) | (200u << 10) | 300u;
                uint32_t scene_b = (3u << 30) | (900u << 20) | (800u << 10) | 700u;
                uint32_t hud_px  = (3u << 30) | (0u << 20) | (1023u << 10) | 0u;
                size_t hud_idx = (oh / 2) * ow + (ow / 2);
                for (size_t i = 0; i < ow * oh; ++i) {
                    cur_px[i] = scene_a;
                    prev_px[i] = scene_b;
                    ui_px[i] = (i == hud_idx) ? hud_px : scene_a;
                }
                [cur replaceRegion:MTLRegionMake2D(0, 0, ow, oh) mipmapLevel:0 withBytes:cur_px bytesPerRow:ow * 4];
                [prev replaceRegion:MTLRegionMake2D(0, 0, ow, oh) mipmapLevel:0 withBytes:prev_px bytesPerRow:ow * 4];
                [ui replaceRegion:MTLRegionMake2D(0, 0, ow, oh) mipmapLevel:0 withBytes:ui_px bytesPerRow:ow * 4];
                float *zvals = calloc(tw * th, sizeof(float));
                uint32_t *mvals = calloc(tw * th, sizeof(uint32_t));
                for (size_t i = 0; i < tw * th; ++i) zvals[i] = 0.5f;
                [dep replaceRegion:MTLRegionMake2D(0, 0, tw, th) mipmapLevel:0 withBytes:zvals bytesPerRow:tw * 4];
                [mv replaceRegion:MTLRegionMake2D(0, 0, tw, th) mipmapLevel:0 withBytes:mvals bytesPerRow:tw * 4];
                id<MTLCommandBuffer> cb = [q commandBuffer];
                BOOL ok = fg_project_encode(cb, gate, cur, prev, ui, dst, dep, mv, 1.0f, 1.0f, 60.0f, YES, YES);
                assert(ok);
                [cb commit];
                [cb waitUntilCompleted];
                assert(cb.status == MTLCommandBufferStatusCompleted);
                [dst getBytes:dst_px bytesPerRow:ow * 4 fromRegion:MTLRegionMake2D(0, 0, ow, oh) mipmapLevel:0];
                assert(dst_px[hud_idx] == hud_px);
                free(cur_px); free(prev_px); free(ui_px); free(dst_px); free(zvals); free(mvals);
                puts("RGB10A2Unorm fg_project_encode HUD preservation passed");
                MTLFXFrameInterpolatorDescriptor *fxdesc = [MTLFXFrameInterpolatorDescriptor new];
                fxdesc.colorTextureFormat = MTLPixelFormatRGB10A2Unorm;
                fxdesc.outputTextureFormat = MTLPixelFormatRGB10A2Unorm;
                fxdesc.uiTextureFormat = MTLPixelFormatRGB10A2Unorm;
                fxdesc.depthTextureFormat = MTLPixelFormatR32Float;
                fxdesc.motionTextureFormat = MTLPixelFormatRG16Float;
                fxdesc.inputWidth = tw; fxdesc.inputHeight = th;
                fxdesc.outputWidth = ow; fxdesc.outputHeight = oh;
                id<MTLFXFrameInterpolator> fx10 = [fxdesc newFrameInterpolatorWithDevice:device];
                printf("MTLFXFrameInterpolator RGB10A2Unorm + uiTextureFormat=RGB10A2Unorm: %s\n", fx10 ? "SUPPORTED" : "UNSUPPORTED");
            }
        }
    }
#endif
    return 0;
}
TEST
} | /usr/bin/clang -mmacosx-version-min=15.0 -fobjc-arc -iquote tools/metal/frame-replay -iquote tools/metal/bridge -x objective-c - \
    tools/metal/bridge/dualsense.m -framework CoreAudio -framework GameController -framework CoreHaptics \
    -framework Metal -framework MetalFX -framework QuartzCore -framework Foundation -framework AppKit -o "$tmp/test"
"$tmp/test"
echo "Frame projection pass checks passed"
