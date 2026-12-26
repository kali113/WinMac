// WINMAC_METAL_PRESENT_FILTER=nearest (default here; the launcher asks for metalfx or linear) | linear | metalfx | edge: how the
// title's output plane is scaled to the drawable. edge is described below.
// metalfx is Apple's spatial scaler (MTLFXSpatialScaler), used only when the drawable is bigger than the plane (it cannot
// shrink, and at the same size nearest is exact); otherwise see present_linear. The plane is copied into the scaler's
// own tracked texture first, behind the title's fence, because the scaler's encoder cannot wait on a fence.
// What the environment asks for; the settings menu changes `present_filter_mode` while the title runs (entry 18).
static int present_filter_env(void)
{
    const char *e = getenv("WINMAC_METAL_PRESENT_FILTER");
    return !e ? 0 : !strcmp(e, "linear") ? 1 : !strcmp(e, "metalfx") ? 2 : !strcmp(e, "edge") ? 3 : 0;
}
static int present_filter_mode = -1;
static int present_filter(void)
{
    if (present_filter_mode < 0) {
        present_filter_mode = present_filter_env();
        if (present_filter_mode) fprintf(stderr, "winmac_metal: present filter %s\n", present_filter_mode == 1 ? "linear" : present_filter_mode == 2 ? "metalfx" : "edge");
    }
    return present_filter_mode;
}

// WINMAC_METAL_PRESENT_FILTER=edge: the finished picture scaled to the window by one fragment program of our own instead
// of MetalFX's spatial scaler: twelve taps turned and stretched along the local edge (rewritten for Metal from
// MIT-licensed work, see NOTICE), with a little sharpening held near the colours around the pixel. Where the twelve taps are within 3/255 of
// each other there is no edge to follow and one bilinear tap is shown.
//
// Measured on M4 Pro only, 1920x1080 -> 3477x1956: 0.2 ms on smooth pictures to 0.7 ms on one full of detail, against
// 0.97 ms for MetalFX with the copy before it and the pass after it. On a picture scaled down from a sharp original it
// came back closer to the original (29.66 dB against 29.43 dB). With frame generation this runs twice a frame.
static NSString *const EDGE_COLOUR = @
    "#include <metal_stdlib>\n"
    "using namespace metal;\n"
    "constexpr sampler edge_sampler(filter::linear, address::clamp_to_edge);\n"
    // Direction and strength of the edge from a cross of five taps (up, left, middle, right, down).
    "inline void look(thread half2 &dir, thread half &len, half w, half u, half l, half m, half r, half d) {\n"
    "    half mx = max(abs(r - m), abs(m - l)), dx = r - l;\n"
    "    half my = max(abs(d - m), abs(m - u)), dy = d - u;\n"
    "    dir += half2(dx, dy) * w;\n"
    "    half sx = saturate(abs(dx) / max(mx, 1e-3h)), sy = saturate(abs(dy) / max(my, 1e-3h));\n"
    "    len += (sx * sx + sy * sy) * w;\n"
    "}\n"
    "inline void tap(thread half3 &sum, thread half &all, half2 at, half2 dir, half2 stretch, half lobe, half clip, half3 c) {\n"
    "    half2 v = half2(dot(at, dir), dot(at, half2(-dir.y, dir.x))) * stretch;\n"
    "    half q = min(dot(v, v), clip), b = 0.4h * q - 1.0h, a = lobe * q - 1.0h;\n"
    "    half w = (1.5625h * b * b - 0.5625h) * a * a;\n"
    "    sum += c * w; all += w;\n"
    "}\n"
    "template <typename T> inline half3 edge_colour(texture2d<T> plane, float2 uv) {\n"
    "    float2 size = float2(plane.get_width(), plane.get_height()), texel = 1.0f / size;\n"
    "    float2 p = uv * size - 0.5f, base = floor(p);\n"
    "    half2 f = half2(p - base);\n"
    //        b c
    //      e f g h
    //      i j k l
    //        n o
    "    float2 at0 = (base + float2(1, -1)) * texel, at1 = (base + float2(0, 1)) * texel;\n"
    "    float2 at2 = (base + float2(2, 1)) * texel, at3 = (base + float2(1, 3)) * texel;\n"
    "    half4 g0 = half4(plane.gather(edge_sampler, at0, int2(0), component::y)), g1 = half4(plane.gather(edge_sampler, at1, int2(0), component::y));\n"
    "    half4 g2 = half4(plane.gather(edge_sampler, at2, int2(0), component::y)), g3 = half4(plane.gather(edge_sampler, at3, int2(0), component::y));\n"
    "    half4 low = min(min(half4(g0.xy, g3.zw), g1), g2), high = max(max(half4(g0.xy, g3.zw), g1), g2);\n"
    "    half2 low2 = min(low.xy, low.zw), high2 = max(high.xy, high.zw);\n"
    "    if (max(high2.x, high2.y) - min(low2.x, low2.y) < 3.0h / 255.0h)\n"
    "        return half3(plane.sample(edge_sampler, uv).rgb);\n"
    "    half4 r0 = half4(plane.gather(edge_sampler, at0, int2(0), component::x)), b0 = half4(plane.gather(edge_sampler, at0, int2(0), component::z));\n"
    "    half4 r1 = half4(plane.gather(edge_sampler, at1, int2(0), component::x)), b1 = half4(plane.gather(edge_sampler, at1, int2(0), component::z));\n"
    "    half4 r2 = half4(plane.gather(edge_sampler, at2, int2(0), component::x)), b2 = half4(plane.gather(edge_sampler, at2, int2(0), component::z));\n"
    "    half4 r3 = half4(plane.gather(edge_sampler, at3, int2(0), component::x)), b3 = half4(plane.gather(edge_sampler, at3, int2(0), component::z));\n"
    "    half2 dir = 0; half len = 0;\n"
    "    look(dir, len, (1 - f.x) * (1 - f.y), g0.x, g1.w, g1.z, g2.w, g1.y);\n"
    "    look(dir, len, f.x * (1 - f.y), g0.y, g1.z, g2.w, g2.z, g2.x);\n"
    "    look(dir, len, (1 - f.x) * f.y, g1.z, g1.x, g1.y, g2.x, g3.w);\n"
    "    look(dir, len, f.x * f.y, g2.w, g1.y, g2.x, g2.y, g3.z);\n"
    "    half r = dot(dir, dir);\n"
    "    dir = r < 1.0h / 32768.0h ? half2(1, 0) : dir * rsqrt(r);\n"
    "    len *= 0.5h; len *= len;\n"
    "    half2 stretch = half2(1 + (1 / max(abs(dir.x), abs(dir.y)) - 1) * len, 1 - 0.5h * len);\n"
    "    half lobe = 0.5h - 0.29h * len, clip = 1 / lobe;\n"
    "    half3 cb = half3(r0.x, g0.x, b0.x), cc = half3(r0.y, g0.y, b0.y), ci = half3(r1.x, g1.x, b1.x);\n"
    "    half3 cj = half3(r1.y, g1.y, b1.y), cf = half3(r1.z, g1.z, b1.z), ce = half3(r1.w, g1.w, b1.w);\n"
    "    half3 ck = half3(r2.x, g2.x, b2.x), cl = half3(r2.y, g2.y, b2.y), ch = half3(r2.z, g2.z, b2.z);\n"
    "    half3 cg = half3(r2.w, g2.w, b2.w), co = half3(r3.z, g3.z, b3.z), cn = half3(r3.w, g3.w, b3.w);\n"
    "    half3 c = 0; half all = 0;\n"
    "    tap(c, all, half2(0, -1) - f, dir, stretch, lobe, clip, cb); tap(c, all, half2(1, -1) - f, dir, stretch, lobe, clip, cc);\n"
    "    tap(c, all, half2(-1, 1) - f, dir, stretch, lobe, clip, ci); tap(c, all, half2(0, 1) - f, dir, stretch, lobe, clip, cj);\n"
    "    tap(c, all, half2(0, 0) - f, dir, stretch, lobe, clip, cf); tap(c, all, half2(-1, 0) - f, dir, stretch, lobe, clip, ce);\n"
    "    tap(c, all, half2(1, 1) - f, dir, stretch, lobe, clip, ck); tap(c, all, half2(2, 1) - f, dir, stretch, lobe, clip, cl);\n"
    "    tap(c, all, half2(2, 0) - f, dir, stretch, lobe, clip, ch); tap(c, all, half2(1, 0) - f, dir, stretch, lobe, clip, cg);\n"
    "    tap(c, all, half2(1, 2) - f, dir, stretch, lobe, clip, co); tap(c, all, half2(0, 2) - f, dir, stretch, lobe, clip, cn);\n"
    "    c /= all;\n"
    "    half3 mean = (cb + cc + ci + cj + cf + ce + ck + cl + ch + cg + co + cn) * half(1.0f / 12.0f);\n"
    "    half3 least = min(min(cf, cg), min(cj, ck)), most = max(max(cf, cg), max(cj, ck)), room = (most - least) * 0.15h;\n"
    "    return clamp(c + (c - mean) * 0.3h, least - room, most + room);\n"
    "}\n";
static NSString *const EDGE_SOURCE = @
    "struct V { float4 position [[position]]; float2 uv; };\n"
    "vertex V edge_vertex(uint id [[vertex_id]]) {\n"
    "    float2 uv = float2((id << 1) & 2, id & 2);\n"
    "    V v; v.position = float4(uv * float2(2, -2) + float2(-1, 1), 0, 1); v.uv = uv; return v;\n"
    "}\n"
    "fragment half4 edge_fragment(V v [[stage_in]], texture2d<half> plane [[texture(0)]]) {\n"
    "    return half4(edge_colour(plane, v.uv), 1);\n"
    "}\n";

static id<MTLRenderPipelineState> edge_pipeline;
static MTLPixelFormat edge_format;

// The program for a target of `format`; nil (and MetalFX stays) with HDR10 output or when it cannot be made.
static id<MTLRenderPipelineState> edge_present_pipeline(MTLPixelFormat format)
{
    static int failed;
    if (failed || hdr_on()) return nil;
    if (edge_pipeline && edge_format == format) return edge_pipeline;
    NSError *e = nil;
    id<MTLLibrary> library = [device newLibraryWithSource:[EDGE_COLOUR stringByAppendingString:EDGE_SOURCE] options:nil error:&e];
    MTLRenderPipelineDescriptor *d = [MTLRenderPipelineDescriptor new];
    d.vertexFunction = [library newFunctionWithName:@"edge_vertex"];
    d.fragmentFunction = [library newFunctionWithName:@"edge_fragment"];
    d.colorAttachments[0].pixelFormat = format;
    edge_pipeline = library ? [device newRenderPipelineStateWithDescriptor:d error:&e] : nil;
    edge_format = format;
    failed = !edge_pipeline;
    fprintf(stderr, "winmac_metal: present filter edge %s\n",
            failed ? (e.localizedDescription.UTF8String ?: "unavailable") : "ready");
    return edge_pipeline;
}

// The guard programs of layer-hud.h over a made picture that is not scaled yet: they scale it themselves, so the made
// frame needs no picture of the window's size in between. nil where one cannot be made: the guard is then left out.
static id<MTLRenderPipelineState> edge_guard_pipeline(id<MTLRenderPipelineState> guard, MTLPixelFormat format)
{
    static id<MTLRenderPipelineState> from[6], made[6];
    static id<MTLLibrary> library;
    static int n, failed;
    if (!guard || failed) return nil;
    for (int i = 0; i < n; i++) if (from[i] == guard) return made[i];
    NSString *name = guard == fg_moved_pipeline ? @"fg_moved_fragment" : guard == fg_moved_split_pipeline ? @"fg_moved_split_fragment"
        : guard == fg_edge_pipeline ? @"fg_edge_fragment" : guard == fg_edge_split_pipeline ? @"fg_edge_split_fragment"
        : guard == fg_guard_split_pipeline ? @"fg_guard_split_fragment" : @"fg_guard_fragment";
    NSError *e = nil;
    if (!library)
        library = [device newLibraryWithSource:[NSString stringWithFormat:@"%@#define MADE(t, uv) float3(edge_colour(t, uv))\n%@",
                                                                          EDGE_COLOUR, PRESENT_SOURCE] options:nil error:&e];
    MTLRenderPipelineDescriptor *d = [MTLRenderPipelineDescriptor new];
    d.vertexFunction = [library newFunctionWithName:@"present_vertex"];
    d.fragmentFunction = [library newFunctionWithName:name];
    d.colorAttachments[0].pixelFormat = format;
    id<MTLRenderPipelineState> p = library && d.fragmentFunction ? [device newRenderPipelineStateWithDescriptor:d error:&e] : nil;
    if (!p) {
        failed = 1;
        fprintf(stderr, "winmac_metal: present filter edge: %s: %s\n", name.UTF8String, e.localizedDescription.UTF8String ?: "unavailable");
        return nil;
    }
    from[n] = guard;
    made[n++] = p;
    return p;
}
