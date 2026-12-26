#pragma once

// `WINMAC_METAL_AMBIENT_SMOOTH=1` (off unless set; Metal 4 path): the shade of the estimated light is worked out in a pass of
// its own and smoothed over 5x5 points of the same surface before it is used. The noise that turns its 12 samples is
// otherwise blended away over the frames only, and behind a car or anything else that moves there are none to blend with.
static id<MTLComputePipelineState> ambient_small, ambient_open, smooth_raise, smooth_cached_raise;
static id<MTLTexture> ambient_open_tex, ambient_small_tex;
static u64 ambient_open_w, ambient_open_h, ambient_open_fmt, ambient_open_usage;
static u64 ambient_small_w, ambient_small_h, ambient_small_fmt, ambient_small_usage;

// Makes its programs, with the options and the source of the estimated light's others.
static void ambient_smooth_make(MTLCompileOptions *co)
{
    NSError *e = nil;
    const char *smooth = getenv("WINMAC_METAL_AMBIENT_SMOOTH");
    if (!smooth || strcmp(smooth, "1")) return;
    NSDictionary *before = co.preprocessorMacros;
    for (int c = 0; c < 2; c++) {
        NSMutableDictionary *macros = [before mutableCopy];
        macros[@"AMBIENT_SMOOTH"] = @1;
        macros[@"AMBIENT_DEPTH_CACHE"] = @(c);
        co.preprocessorMacros = macros;
        id<MTLLibrary> sl = [device newLibraryWithSource:[NSString stringWithUTF8String:AMBIENT_SOURCE] options:co error:&e];
        id<MTLFunction> r = [sl newFunctionWithName:@"ambient_raise"], o = c ? nil : [sl newFunctionWithName:@"ambient_open"];
        id<MTLComputePipelineState> rp = r ? [device newComputePipelineStateWithFunction:r error:&e] : nil;
        if (c) { smooth_cached_raise = rp; continue; }
        id<MTLFunction> small = [sl newFunctionWithName:@"ambient_small"];
        smooth_raise = rp;
        ambient_open = o ? [device newComputePipelineStateWithFunction:o error:&e] : nil;
        ambient_small = small ? [device newComputePipelineStateWithFunction:small error:&e] : nil;
    }
    co.preprocessorMacros = before;
    if (!ambient_small || !ambient_open || !smooth_raise || !smooth_cached_raise) ambient_open = nil;
    fprintf(stderr, "winmac_metal: the estimated light's shade is smoothed (WINMAC_METAL_AMBIENT_SMOOTH=1)%s%s\n",
            ambient_open ? "" : ": failed, ", ambient_open ? "" : e.localizedDescription.UTF8String ?: "?");
}
