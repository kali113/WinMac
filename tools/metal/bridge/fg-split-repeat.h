// Frame generation with the HUD split off, where the projection refuses a frame and MetalFX cannot take the HUD as a
// texture of its own: the scene alone would show a frame without its HUD.
#pragma once

// A split picture whose HUD MetalFX cannot take has only the projection. After eight refusals in a row it is given to
// MetalFX whole, HUD included, as without the split.
static unsigned fg_split_refusals;
static void fg_split_refused(BOOL asked, BOOL projected)
{
    if (projected) fg_split_refusals = 0;
    else if (asked && fg_split_refusals < 8) ++fg_split_refusals;
}

// The rendered picture, HUD included, in place of the made one (Metal 3 presenter).
static void fg_repeat_picture(id<MTLCommandBuffer> cb, id<MTLFence> f, id<MTLTexture> src, id<MTLTexture> out)
{
    id<MTLBlitCommandEncoder> again = [cb blitCommandEncoder];
    [again waitForFence:f];
    [again copyFromTexture:src toTexture:out];
    [again updateFence:f];
    [again endEncoding];
}

// How the frames between the real ones came to be, every 600 of them: made by the projection or the settle step, by
// MetalFX, the real picture again, or none (after a gap, or no drawable).
enum { FG_MADE_HERE, FG_MADE_METALFX, FG_MADE_REPEATED, FG_MADE_NONE };
static unsigned fg_made_layered; // of those made here: from the scene without its HUD (fg-scene.h)
static void fg_made_note(int how)
{
    static unsigned n[4], all, said;
    ++n[how];
    if (++all < 600) return;
    if (said < 40) {
        ++said;
        fprintf(stderr, "winmac_metal: FG last %u frames: %u made here (%u without the HUD), %u by MetalFX, %u the picture again, %u none\n",
                all, n[FG_MADE_HERE], fg_made_layered, n[FG_MADE_METALFX], n[FG_MADE_REPEATED], n[FG_MADE_NONE]);
    }
    memset(n, 0, sizeof n);
    all = fg_made_layered = 0;
}
