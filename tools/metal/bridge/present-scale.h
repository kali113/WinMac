// The window's MetalFX scaler (mtl4_fx4_prepare in mtl4-fx.h) on the display queue, for the made and the real picture alike.
// WINMAC_METAL_PRESENT_DIRECT=1 (off by default) gives it the finished picture itself. Without it the picture is copied
// into fx4_in first. The Metal 3 presenter needs that copy, because its scaler cannot wait on a fence; this one can. The
// picture is then read as long as the linear and nearest filters read it: up to the end of the scaling, in this command
// buffer, and no longer.
// Included by mtl4-fx.h; the caller holds submit_lock.
#pragma once

static int present_direct_on(void)
{
    static int on = -1;
    if (on < 0) {
        const char *e = getenv("WINMAC_METAL_PRESENT_DIRECT");
        on = e && !strcmp(e, "1");
        if (on) fprintf(stderr, "winmac_metal: the window scaler reads the finished picture itself\n");
    }
    return on;
}

// Not until the fence has been signalled once (the scaler waits on it), and only for a picture the scaler may read.
static int present_direct_ok(int on, int fence_armed, unsigned long usage, unsigned long needed, int plain)
{
    return on && fence_armed && plain && (usage & needed) == needed;
}

static void mtl4_fx4_encode(id<MTL4CommandBuffer> cb, id<MTLTexture> plane) API_AVAILABLE(macos(26.0))
{
    id<MTL4FXSpatialScaler> ss4 = (id<MTL4FXSpatialScaler>)fx4_scaler;
    int plain = plane.textureType == MTLTextureType2D && plane.storageMode == MTLStorageModePrivate;
    id<MTLTexture> from = present_direct_ok(present_direct_on(), mtl4_disp_fence_armed, plane.usage, ss4.colorTextureUsage, plain) ? plane : fx4_in;
    if (from != plane) {
        id<MTL4ComputeCommandEncoder> copy = [cb computeCommandEncoder];
        if (mtl4_disp_fence_armed) [copy waitForFence:mtl4_disp_fence beforeEncoderStages:MTLStageBlit];
        [copy copyFromTexture:plane toTexture:fx4_in];
        [copy updateFence:mtl4_disp_fence afterEncoderStages:MTLStageBlit];
        [copy endEncoding];
    }
    ss4.colorTexture = from;
    ss4.outputTexture = fx4_out;
    ss4.inputContentWidth = fx4_iw;
    ss4.inputContentHeight = fx4_ih;
    ss4.fence = mtl4_disp_fence;
    [ss4 encodeToCommandBuffer:cb];
    ss4.colorTexture = nil; ss4.outputTexture = nil;
}
