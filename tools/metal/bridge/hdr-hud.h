// The brightness of the title's HUD in HDR10 (`WINMAC_HDR_HUD=<nits>`, off unless set).
//
// The picture presented already holds the HUD: the title draws the scene in light (RG11B10Float), its HUD into a cleared
// RGBA8 layer, and the layer over the scene in one draw (fg-scene.h finds the same passes for frame generation, on Apple
// family 10). Just before that draw the layer's light is multiplied by one factor (hdr_hud_factor), its alpha is not, so
// panels stay as see-through as they were. It needs no frame generation: only the title's own passes, looked for by their
// order, formats and sizes. In a title or a menu where they are not found nothing is changed.
// Metal 4 queue only (mtl4-cmd-submit.h). Included once, by mtl4-fx.h, after fg-scene.h.
#pragma once

static NSUInteger hdr_hud_w, hdr_hud_h;                 // the last HDR10 picture presented; 0: none
static const void *hdr_hud_scene;                       // this frame's scene, compared only
static id<MTLTexture> hdr_hud_layer;                     // the layer cleared after it, kept: its draw may come in a later submission
static u64 hdr_hud_found;                               // frames whose HUD was found, for the log

// After each present, under submit_lock: the next frame starts.
static void hdr_hud_next(id<MTLTexture> src, BOOL pq)
{
    hdr_hud_w = pq ? src.width : 0;
    hdr_hud_h = pq ? src.height : 0;
    hdr_hud_scene = NULL;
    hdr_hud_layer = nil;
    static u64 presents;
    if (pq && hdr_hud_factor() < 1 && ++presents == 1800)
        fprintf(stderr, "winmac_metal: HDR HUD: found in %llu of 1800 frames\n", hdr_hud_found);
}

// Each render pass in order, before it is encoded; `o` its words, its commands from `at`. The HUD layer when this pass puts it
// over the scene, else nil. Under submit_lock.
static id<MTLTexture> hdr_hud_pass(const u64 *o, const u64 *w, u64 at, u64 count)
{
    if (!hdr_hud_w || !hdr_hud_h || hdr_hud_factor() >= 1) return nil;
    __unsafe_unretained id<MTLTexture> t = o[0] ? OBJ(o[0]) : nil;
    if (!t || o[1] || t.sampleCount != 1) return nil;
    const void *base = (__bridge const void *)(t.parentTexture ?: t);
    MTLPixelFormat f = t.pixelFormat;
    BOOL loaded = !(o[2] & 0xffff), cleared = (o[2] & 0xff) == 1;
    if (f == MTLPixelFormatRG11B10Float && t.width == hdr_hud_w && t.height == hdr_hud_h) {
        if (hdr_hud_layer && base == hdr_hud_scene && loaded && fg_scene_one_draw(w, at, count)) {
            id<MTLTexture> layer = hdr_hud_layer;
            hdr_hud_layer = nil; // once a frame: a second draw of the layer would find it dark already
            hdr_hud_scene = NULL;
            hdr_hud_found++;
            return layer;
        }
        hdr_hud_scene = base;
        hdr_hud_layer = nil;
    } else if ((f == MTLPixelFormatRGBA8Unorm || f == MTLPixelFormatRGBA8Unorm_sRGB) && cleared && hdr_hud_scene
               && fg_scene_layer_size(t.width, t.height, hdr_hud_w, hdr_hud_h)) {
        hdr_hud_layer = t;
    }
    return nil;
}

// The pipeline that multiplies what a target of `format` holds by the blend colour, its alpha by one.
static id<MTLRenderPipelineState> hdr_hud_pipeline(MTLPixelFormat format)
{
    static id<MTLRenderPipelineState> made[2];
    static BOOL failed;
    int i = format == MTLPixelFormatRGBA8Unorm_sRGB;
    if (made[i] || failed) return made[i];
    NSError *e = nil;
    id<MTLLibrary> library = [device newLibraryWithSource:@
        "#include <metal_stdlib>\n"
        "using namespace metal;\n"
        "struct V { float4 position [[position]]; };\n"
        "vertex V hud_v(uint i [[vertex_id]]) {\n"
        "    V v; v.position = float4(float((i << 1) & 2u) * 2.0 - 1.0, float(i & 2u) * 2.0 - 1.0, 0.0, 1.0); return v;\n"
        "}\n"
        "fragment float4 hud_f() { return float4(0.0); }\n" options:nil error:&e];
    MTLRenderPipelineDescriptor *d = [MTLRenderPipelineDescriptor new];
    d.vertexFunction = [library newFunctionWithName:@"hud_v"];
    d.fragmentFunction = [library newFunctionWithName:@"hud_f"];
    MTLRenderPipelineColorAttachmentDescriptor *c = d.colorAttachments[0];
    c.pixelFormat = format;
    c.blendingEnabled = YES;
    c.sourceRGBBlendFactor = c.sourceAlphaBlendFactor = MTLBlendFactorZero;
    c.destinationRGBBlendFactor = MTLBlendFactorBlendColor;
    c.destinationAlphaBlendFactor = MTLBlendFactorOne;
    made[i] = library ? [device newRenderPipelineStateWithDescriptor:d error:&e] : nil;
    if (!made[i]) {
        failed = YES;
        fprintf(stderr, "winmac_metal: HDR HUD: no pipeline, its brightness stays: %s\n", e.localizedDescription.UTF8String ?: "?");
    }
    return made[i];
}

// A render pass of its own over `layer`, between the title's; no encoder is open. The fences as K_CLEAR_RECT's pass has them.
static void hdr_hud_dim(id<MTL4CommandBuffer> commands, id<MTLTexture> layer) API_AVAILABLE(macos(26.0))
{
    const MTLStages render = MTLStageVertex | MTLStageFragment | MTLStageObject | MTLStageMesh;
    id<MTLRenderPipelineState> pipeline = hdr_hud_pipeline(layer.pixelFormat);
    if (!pipeline) return;
    MTL4RenderPassDescriptor *pass = [MTL4RenderPassDescriptor new];
    pass.colorAttachments[0].texture = layer;
    pass.colorAttachments[0].loadAction = MTLLoadActionLoad;
    pass.colorAttachments[0].storeAction = MTLStoreActionStore;
    id<MTL4RenderCommandEncoder> encoder = [commands renderCommandEncoderWithDescriptor:pass];
    if (!encoder) return;
    [encoder waitForFence:mtl4_fence beforeEncoderStages:render];
    if (mtl4_rfence_armed) [encoder waitForFence:mtl4_rfence beforeEncoderStages:render];
    if (mtl4_need_queue_bar || atomic_exchange(&mtl4_post_fault_bar, 0)) {
        [encoder barrierAfterQueueStages:MTLStageAll beforeStages:render
                       visibilityOptions:MTL4VisibilityOptionDevice | MTL4VisibilityOptionResourceAlias];
        mtl4_need_queue_bar = 0;
    }
    // An sRGB target blends in light. A plain one blends the stored values, which the title reads as gamma 2.2.
    float k = hdr_hud_factor();
    if (layer.pixelFormat != MTLPixelFormatRGBA8Unorm_sRGB) k = powf(k, 1.0f / 2.2f);
    [encoder setRenderPipelineState:pipeline];
    [encoder setBlendColorRed:k green:k blue:k alpha:1];
    if (hdr_option(HDR_SPLIT) != 0) // the split view's left half stays as the title drew it
        [encoder setScissorRect:(MTLScissorRect){ layer.width / 2, 0, layer.width - layer.width / 2, layer.height }];
    [encoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
    [encoder updateFence:mtl4_fence afterEncoderStages:render];
    [encoder endEncoding];
    mtl4_rfence_armed = 0;
    mtl4_last_was_render = 0;
}
