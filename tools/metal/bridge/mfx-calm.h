// `WINMAC_METALFX_CALM=<0..1>` (off unless set): a step between MetalFX's temporal scaler and the title's texture that calms
// what blinks. A thing thinner than a rendered pixel (a lamp's arm, a railing, a far window) is hit in one frame and missed in
// the next, and at small render sizes the scaler lets part of that through.
//
// Two passes. The first, at half the output's size, keeps two small sums that follow the motion of the nearest thing around:
// how large the last changes of the brightness were, and what they add up to with their sign. Where they are large but add up
// to little, the brightness goes up and down and up again. The second, at the output's size, holds the pixels there near what
// they were, by at most the switch's value; what only grows brighter or darker, moves in or was hidden passes as it is.
// Three brakes against trails behind what moves: the held value stays in the
// range of the scaler's picture one rendered pixel around, the hold ends when the changes stop, and changes too large to be
// this kind of blinking are not held. Needs reversed depth, which the title has.
//
// `WINMAC_METALFX_CALM_EDGES=1` loosens the last brake where the picture itself has an edge as strong as the changes and stands
// (nearly) still: thin dark bars before a bright window swing by far more than 20 % and were never held.
//
// `WINMAC_METALFX_RIM=<0..1>` (off unless set): the outlines of what moves against its background (a leg before a floor, a
// fan's blades) come out of the scaler in steps of a rendered pixel, as what is uncovered there has no history. The search
// marks them (the nearest and the farthest thing of 3x3 rendered pixels move apart); the step that sharpens leaves them
// unsharpened and draws them smooth along the edge instead, the way FXAA does. Everything else is sharpened as before.
//
// `WINMAC_METALFX_SOFT_LIGHT=<0..1>` (off unless set, with `WINMAC_METALFX_RIM`): light that moves over things that do not (sun
// through leaves, the shade of a car, reflections in glass) has no motion vectors, so the scaler works from single noisy
// frames there and frays it. Where the brightness of a spot has just changed a lot against the last frame, followed along the
// motion, and is not held as blinking, the picture is softened by about a rendered pixel and not sharpened.
//
// `WINMAC_METALFX_UNCOVERED=<0..1>` (off unless set, with `WINMAC_METALFX_RIM`): what comes free behind something that moves (the
// wall behind a head) has no history, neither in the scaler nor in the title's own noise filters, and trembles for some ten
// frames: a band behind the outline, as long as the thing is fast. The search knows such a place by the last frame's motion
// there, which was another thing's. Its sums begin anew (the jump from hair to wall is not a change of the wall), and for 12
// frames, fading, it is mixed with its own last pictures, softened a little and not sharpened: as far as it does tremble. A wall that is clean at once stays as sharp as the rest, else every edge would trail a soft band in a drive.
static const char *MFX_CALM_SOURCE =
    "#include <metal_stdlib>\n"
    "using namespace metal;\n"
    "constant bool packs [[function_constant(0)]];\n"
    "constant bool rims [[function_constant(1)]];\n"
    "constant bool frees [[function_constant(2)]];\n"
    "constant bool plains = !packs;\n"
    "struct Calm { float2 out; float2 in; float2 mv; float amount; float keep; uint fresh; uint edges; float uncovered; };\n"
    "static inline uint pack9(float3 v) { float3 c = clamp(select(float3(0.0f), v, isfinite(v)), 0.0f, 65408.0f);\n"
    "    float m = max(c.r, max(c.g, c.b)); int e = max(-16, m > 0.0f ? int(floor(log2(m))) : -16) + 16;\n"
    "    float d = exp2(float(e - 24));\n"
    "    if (int(floor(m / d + 0.5f)) == 512) { d *= 2.0f; e++; } uint3 q = min(uint3(511u), uint3(floor(c / d + 0.5f))); return q.r | (q.g << 9u) | (q.b << 18u) | (uint(clamp(e, 0, 31)) << 27u); }\n"
    "\n"
    // 1. at half the output's size: where does the brightness go up and down? guide: xy the motion (in parts of the picture), z how much to hold
    "kernel void calm_find(constant Calm &c [[buffer(0)]], texture2d<half> cur [[texture(0)]], depth2d<float> dep [[texture(1)]], texture2d<half> mot [[texture(2)]], texture2d<half> state [[texture(3)]],\n"
    "    texture2d<half, access::write> state_dst [[texture(4)]], texture2d<half, access::write> guide [[texture(5)]], texture2d<half, access::write> rim [[texture(6), function_constant(rims)]],\n"
    "    texture2d<half> guide_was [[texture(7), function_constant(frees)]], texture2d<half> rim_was [[texture(8), function_constant(frees)]], uint2 g [[thread_position_in_grid]]) {\n"
    "    float2 size = float2(state_dst.get_width(), state_dst.get_height());\n"
    "    if (any(float2(g) >= size)) return;\n"
    "    constexpr sampler ls(coord::normalized, filter::linear, address::clamp_to_edge), ns(coord::normalized, filter::nearest, address::clamp_to_edge);\n"
    "    const float2 px = 1.0f / c.in;\n"
    "    float2 p = (float2(g) + 0.5f) / size, ip = floor(p * c.in) + 0.5f;\n"
    "    float lc = max(dot(float3(cur.sample(ls, p).rgb), float3(0.25f, 0.6f, 0.15f)), 0.0f);\n"
    "    float4 a = dep.gather(ns, (ip - 0.5f) * px), b = dep.gather(ns, (ip + 0.5f) * px);\n"
    "    float z[10] = { a.x, a.y, a.z, a.w, b.x, b.y, b.z, b.w, dep.sample(ns, (ip + float2(1, -1)) * px), dep.sample(ns, (ip + float2(-1, 1)) * px) };\n"
    "    const float2 o[10] = { float2(-1, 0), float2(0, 0), float2(0, -1), float2(-1, -1), float2(0, 1), float2(1, 1), float2(1, 0), float2(0, 0), float2(1, -1), float2(-1, 1) };\n"
    "    float best = -1.0f, least = 1e9f;\n"
    "    float2 at = ip, behind = ip;\n"
    "    for (int i = 0; i < 10; i++) { if (z[i] > best) { best = z[i]; at = ip + o[i]; } if (z[i] < least) { least = z[i]; behind = ip + o[i]; } }\n"
    "    float2 m = float2(mot.sample(ns, at * px).xy) * c.mv * px, was = p + m;\n"
    "    float edge = 0.0f;\n"
    "    if (rims) {\n"
    "        float apart = length((m - float2(mot.sample(ns, behind * px).xy) * c.mv * px) * c.out);\n"
    "        edge = best > least * 1.03f && isfinite(apart) ? smoothstep(0.6f, 2.0f, apart) : 0.0f;\n"
    "        rim.write(half4(half(edge), 0.0h, 0.0h, 0.0h), g);\n"
    "    }\n"
    "    if (c.fresh || !all(isfinite(m)) || !all(was > 0.0f) || !all(was < 1.0f) || !isfinite(lc)) { state_dst.write(half4(0.0h, 0.0h, half(min(isfinite(lc) ? lc : 0.0f, 6e4f)), 0.0h), g);\n"
    "    if (rims) rim.write(half4(half(edge), 0.0h, frees && c.fresh == 0u ? 1.0h : 0.0h, 0.0h), g);\n"
    "    guide.write(0.0h, g); return; }\n"
    // what stood here in the last frame moved otherwise: this place has just come free. A thing that only changes its speed has not
    "    float young = 0.0f;\n"
    "    if (frees && c.uncovered > 0.0f) {\n"
    "        float2 then = float2(guide_was.sample(ns, was).xy);\n"
    "        float free = smoothstep(1.0f, 2.0f, length((then - m) * c.out) - 0.5f * max(length(then * c.out), length(m * c.out)));\n"
    "        young = max(free, float(rim_was.sample(ls, was).b) - 1.0f / 12.0f);\n"
    "        if (free > 0.5f) {\n"
    "            rim.write(half4(half(edge), 0.0h, 1.0h, 0.5h), g);\n"
    "            state_dst.write(half4(0.0h, 0.0h, half(min(lc, 6e4f)), 0.0h), g); guide.write(half4(half2(m), 0.0h, 0.0h), g); return;\n"
    "        }\n"
    "    }\n"
    "    float4 s = float4(state.sample(ls, was));\n"
    "    float d = (lc - s.z) / (lc + s.z + 1e-6f);\n"
    "    float2 S = s.xy * c.keep + float2(abs(d), d) * (1.0f - c.keep);\n"
    "    float now = 0.5f * (s.w + abs(d));\n"
    // the mean change since it came free: the sum over what a sum of ones would be by now
    "    float restless = young > 0.0f ? young * smoothstep(0.008f, 0.03f, S.x / max(1.0f - pow(c.keep, 12.0f * (1.0f - young)), 1.0f - c.keep)) : 0.0f;\n"
    "    float w = S.x > 1e-4f ? saturate(1.0f - 1.5f * abs(S.y) / S.x) : 0.0f;\n"
    "    float brake = smoothstep(0.08f, 0.2f, S.x);\n"
    "    if (c.edges != 0u && brake > 0.0f) {\n"
    "        float lo = lc, hi = lc;\n"
    "        for (int i = 0; i < 4; i++) {\n"
    "            float v = max(dot(float3(cur.sample(ls, p + (i < 2 ? float2(i * 2 - 1, 0) : float2(0, i * 2 - 5)) * px).rgb), float3(0.25f, 0.6f, 0.15f)), 0.0f);\n"
    "            lo = min(lo, v); hi = max(hi, v);\n"
    "        }\n"
    "        float loose = smoothstep(0.35f, 0.6f, (hi - lo) / (hi + lo + 1e-6f)) * (1.0f - smoothstep(0.3f, 1.2f, length(m * c.out)));\n"
    "        brake = mix(brake, smoothstep(0.45f, 0.95f, S.x), loose);\n"
    "    }\n"
    "    w *= smoothstep(0.002f, 0.012f, S.x) * (1.0f - brake) * saturate(1.5f * now / (S.x + 1e-5f) - 0.15f);\n"
    "    if (rims) rim.write(half4(half(edge), half(smoothstep(0.05f, 0.18f, now) * (1.0f - w)), half(young), half(restless)), g);\n"
    "    state_dst.write(half4(half2(S), half(min(lc, 6e4f)), half(now)), g);\n"
    "    guide.write(half4(half2(m), half(frees ? max(c.amount * w, 0.75f * c.uncovered * restless) : c.amount * w), half(S.x)), g); }\n"
    // 2. at full size: only there, the last picture is mixed in
    "kernel void calm_hold(constant Calm &c [[buffer(0)]], texture2d<half> cur [[texture(0)]], texture2d<half> guide [[texture(1)]], texture2d<half> hist [[texture(2)]], texture2d<half, access::write> dst [[texture(3)]], texture2d<uint, access::write> title [[texture(4), function_constant(packs)]], uint2 g [[thread_position_in_grid]]) {\n"
    "    if (any(float2(g) >= c.out)) return;\n"
    "    constexpr sampler ls(coord::normalized, filter::linear, address::clamp_to_edge), ns(coord::normalized, filter::nearest, address::clamp_to_edge);\n"
    "    const float3 w3(0.25f, 0.6f, 0.15f);\n"
    "    half3 C = cur.read(g).rgb;\n"
    "    float2 p = (float2(g) + 0.5f) / c.out;\n"
    "    float2 k = float2(guide.sample(ls, p).zw);\n"
    "    float w = k.x;\n"
    "    if (w > 0.004f && all(isfinite(C))) {\n"
    "        float2 was = p + float2(guide.sample(ns, p).xy);\n"
    "        float3 H = float3(hist.sample(ls, was).rgb);\n"
    "        half3 lo = C, hi = C;\n"
    "        const float2 ring[8] = { float2(1, 0), float2(0.7071f, 0.7071f), float2(0, 1), float2(-0.7071f, 0.7071f), float2(-1, 0), float2(-0.7071f, -0.7071f), float2(0, -1), float2(0.7071f, -0.7071f) };\n"
    "        for (int i = 0; i < 8; i++) { half3 v = cur.read(uint2(clamp(int2(float2(g) + 0.5f + ring[i] * c.out.x / c.in.x), int2(0), int2(c.out) - 1))).rgb; lo = min(lo, v); hi = max(hi, v); }\n"
    "        float lc = max(dot(float3(C), w3), 0.0f), lh = dot(H, w3);\n"
    "        w *= saturate(2.0f - abs(lc - lh) / (lc + lh + 1e-6f) / (6.0f * k.y + 1e-4f));\n"
    "        half3 slack = (hi - lo) * 0.25h;\n"
    "        H = float3(clamp(half3(H), lo - slack, hi + slack));\n"
    "        if (all(isfinite(H))) C = half3(mix(float3(C), H, w));\n"
    "    }\n"
    "    dst.write(half4(C, 1.0h), g);\n"
    "    if (packs) title.write(uint4(pack9(float3(C)), 0u, 0u, 0u), g); }\n"
    // 3. instead of mfx_finish where outlines are smoothed: the same sharpening, less of it at an outline, and the outline along its edge
    "struct Finish { uint w; uint h; float sharpness; float rim; float soft; float uncovered; };\n"
    "static inline float luma9(float3 v) { return dot(max(v, 0.0f), float3(0.2126f, 0.7152f, 0.0722f)); }\n"
    "static inline float3 seen(float3 v) { float3 c = max(select(float3(0.0f), v, isfinite(v)), 0.0f); return c / (1.0f + luma9(c)); }\n"
    "static inline float3 unseen(float3 v) { return max(v / max(1.0f - luma9(v), 1e-4f), 0.0f); }\n"
    "kernel void rim_finish(constant Finish &a [[buffer(0)]], texture2d<float> src [[texture(0)]], texture2d<float, access::write> plain [[texture(1), function_constant(plains)]], texture2d<uint, access::write> title [[texture(1), function_constant(packs)]],\n"
    "    texture2d<float> rim [[texture(2)]], uint2 g [[thread_position_in_grid]]) {\n"
    "    if (g.x >= a.w || g.y >= a.h) return;\n"
    "    constexpr sampler lp(coord::pixel, filter::linear, address::clamp_to_edge), ln(coord::normalized, filter::linear, address::clamp_to_edge);\n"
    "    const uint2 hi = uint2(a.w - 1u, a.h - 1u);\n"
    "    float3 raw = src.read(g).rgb, C = seen(raw);\n"
    "    float2 at = (float2(g) + 0.5f) / float2(a.w, a.h); float4 marks = rim.sample(ln, at);\n"
    "    float e = a.rim * marks.x, soft = 0.0f, bare = 0.0f;\n"
    "    if (a.soft > 0.0f) {\n"
    // the mark of the spots around counts too: noise does not change every one of them in every frame
    "        const float2 far = 3.0f / float2(rim.get_width(), rim.get_height());\n"
    "        float around = marks.y + rim.sample(ln, at + float2(far.x, 0)).g + rim.sample(ln, at - float2(far.x, 0)).g + rim.sample(ln, at + float2(0, far.y)).g + rim.sample(ln, at - float2(0, far.y)).g;\n"
    "        soft = a.soft * saturate(0.4f * around);\n"
    "    }\n"
    "    if (frees && marks.z > 0.0f) {\n"
    "        const float2 far = 2.0f / float2(rim.get_width(), rim.get_height());\n"
    "        float around = marks.w + rim.sample(ln, at + far).a + rim.sample(ln, at - far).a + rim.sample(ln, at + float2(far.x, -far.y)).a + rim.sample(ln, at + float2(-far.x, far.y)).a;\n"
    "        bare = a.uncovered * smoothstep(0.1f, 0.5f, 0.2f * around);\n"
    "        soft = max(soft, 0.3f * bare);\n"
    "    }\n"
    "    float sharp = clamp(a.sharpness, 0.0f, 1.0f) * (1.0f - max(e, max(soft, bare)));\n"
    "    if (e > 0.01f) {\n"
    "        const float2 p = float2(g) + 0.5f;\n"
    "        float4 l = float4(luma9(seen(src.sample(lp, p + float2(-1, -1)).rgb)), luma9(seen(src.sample(lp, p + float2(1, -1)).rgb)), luma9(seen(src.sample(lp, p + float2(-1, 1)).rgb)), luma9(seen(src.sample(lp, p + float2(1, 1)).rgb)));\n"
    "        float lm = luma9(C), mn = min(lm, min(min(l.x, l.y), min(l.z, l.w))), mx = max(lm, max(max(l.x, l.y), max(l.z, l.w)));\n"
    "        float2 t = float2(l.z + l.w - l.x - l.y, l.x + l.z - l.y - l.w);\n"
    "        t = clamp(t / (min(abs(t.x), abs(t.y)) + max((l.x + l.y + l.z + l.w) * 0.03125f, 0.0078f)), -6.0f, 6.0f);\n"
    "        float3 A = 0.5f * (seen(src.sample(lp, p - t / 6.0f).rgb) + seen(src.sample(lp, p + t / 6.0f).rgb));\n"
    "        float3 B = 0.5f * A + 0.25f * (seen(src.sample(lp, p - t * 0.5f).rgb) + seen(src.sample(lp, p + t * 0.5f).rgb));\n"
    "        float lb = luma9(B);\n"
    "        C = mix(C, lb < mn || lb > mx ? A : B, e);\n"
    "    }\n"
    "    if (soft > 0.01f) {\n"
    "        const float2 p = float2(g) + 0.5f;\n"
    "        float3 near = float3(0.0f), wide = float3(0.0f);\n"
    "        const float2 ring[4] = { float2(1.33f, 0.55f), float2(-0.55f, 1.33f), float2(-1.33f, -0.55f), float2(0.55f, -1.33f) };\n"
    "        for (int i = 0; i < 4; i++) { near += seen(src.sample(lp, p + ring[i]).rgb); wide += seen(src.sample(lp, p + 2.2f * float2(ring[i].y, -ring[i].x)).rgb); }\n"
    "        C = mix(C, (C * 2.0f + near + 0.5f * wide) / 8.0f, soft);\n"
    "    }\n"
    "    float3 o = e > 0.01f || soft > 0.01f ? unseen(C) : raw;\n"
    "    if (sharp > 0.001f) {\n"
    "        float3 n = seen(src.read(uint2(g.x, g.y > 0u ? g.y - 1u : 0u)).rgb), s = seen(src.read(uint2(g.x, min(g.y + 1u, hi.y))).rgb);\n"
    "        float3 w = seen(src.read(uint2(g.x > 0u ? g.x - 1u : 0u, g.y)).rgb), r = seen(src.read(uint2(min(g.x + 1u, hi.x), g.y)).rgb);\n"
    "        float3 lo = min(C, min(min(n, s), min(w, r))), up = max(C, max(max(n, s), max(w, r)));\n"
    "        float3 k = sqrt(clamp(min(lo, 1.0f - up) / max(up, 1e-5f), 0.0f, 1.0f)) * (-0.125f * sharp);\n"
    "        o = unseen(clamp((C + (n + s + w + r) * k) / (1.0f + 4.0f * k), lo, up));\n"
    "    }\n"
    "    if (packs) title.write(uint4(pack9(o), 0u, 0u, 0u), g); else plain.write(float4(o, 1.0f), g); }\n";

struct mfx_calm_args { float out[2], in[2], mv[2], amount, keep; uint32_t fresh, edges; float uncovered; };

// How much to calm: 0 is off.
static float mfx_calm_amount(void)
{
    static float amount;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        const char *e = getenv("WINMAC_METALFX_CALM");
        float v = e && e[0] ? strtof(e, NULL) : 0.0f;
        amount = v > 0.0f ? (v < 1.0f ? v : 1.0f) : 0.0f;
        if (amount > 0.0f) fprintf(stderr, "winmac_metal: WINMAC_METALFX_CALM=%.2f: what blinks after the upscale is held\n", amount);
    });
    return amount;
}

// How much to smooth the outlines of what moves: 0 is off.
static float mfx_rim_amount(void)
{
    static float amount;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        const char *e = getenv("WINMAC_METALFX_RIM");
        float v = e && e[0] ? strtof(e, NULL) : 0.0f;
        amount = v > 0.0f ? (v < 1.0f ? v : 1.0f) : 0.0f;
        if (amount > 0.0f) fprintf(stderr, "winmac_metal: WINMAC_METALFX_RIM=%.2f: outlines of what moves are drawn smooth\n", amount);
    });
    return amount;
}

// How much to soften light that moves: 0 is off.
static float mfx_soft_amount(void)
{
    static float amount;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        const char *e = getenv("WINMAC_METALFX_SOFT_LIGHT");
        float v = e && e[0] ? strtof(e, NULL) : 0.0f;
        amount = v > 0.0f ? (v < 1.0f ? v : 1.0f) : 0.0f;
        if (amount > 0.0f) fprintf(stderr, "winmac_metal: WINMAC_METALFX_SOFT_LIGHT=%.2f: light that moves over things is softened\n", amount);
    });
    return amount;
}

// How much to calm and soften what has just come free behind something that moves: 0 is off.
static float mfx_uncovered_amount(void)
{
    static float amount;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        const char *e = getenv("WINMAC_METALFX_UNCOVERED");
        float v = e && e[0] ? strtof(e, NULL) : 0.0f;
        amount = v > 0.0f ? (v < 1.0f ? v : 1.0f) : 0.0f;
        if (amount > 0.0f) fprintf(stderr, "winmac_metal: WINMAC_METALFX_UNCOVERED=%.2f: what comes free behind something that moves is calmed\n", amount);
    });
    return amount;
}

static uint32_t mfx_calm_edges(void)
{
    static uint32_t on;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ const char *e = getenv("WINMAC_METALFX_CALM_EDGES"); on = e && !strcmp(e, "1"); });
    return on;
}

// 0: the search; 1: the hold; 2: the hold that also writes the title's texture (RGB9E5 packed in R32Uint); 3 and 4: the
// finish that smooths outlines, into a float texture and into the title's.
static id<MTLComputePipelineState> mfx_calm_pipeline(int i)
{
    static id<MTLComputePipelineState> pso[5];
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        NSError *e = nil;
        id<MTLLibrary> lib = [device newLibraryWithSource:@(MFX_CALM_SOURCE) options:nil error:&e];
        for (int k = 0; k < (mfx_rim_amount() > 0.0f ? 5 : 3); k++) {
            bool packs = k == 2 || k == 4, rims = k == 0 && mfx_rim_amount() > 0.0f, frees = mfx_rim_amount() > 0.0f && mfx_uncovered_amount() > 0.0f;
            MTLFunctionConstantValues *v = [MTLFunctionConstantValues new];
            [v setConstantValue:&packs type:MTLDataTypeBool atIndex:0];
            [v setConstantValue:&rims type:MTLDataTypeBool atIndex:1];
            [v setConstantValue:&frees type:MTLDataTypeBool atIndex:2];
            id<MTLFunction> f = [lib newFunctionWithName:k > 2 ? @"rim_finish" : k ? @"calm_hold" : @"calm_find" constantValues:v error:&e];
            if (f) pso[k] = [device newComputePipelineStateWithFunction:f error:&e];
            if (!pso[k]) fprintf(stderr, "winmac_metal: WINMAC_METALFX_CALM: %s\n", e.localizedDescription.UTF8String ?: "?");
        }
    });
    return pso[i];
}

// The last frame's picture and sums, this one's, what the search tells the hold and the finish, and what it told them in the last
// frame; 0 when they cannot be made. `*fresh` is set when there is no last frame's.
struct mfx_calm_tex { __unsafe_unretained id<MTLTexture> hist, dst, state, state_dst, guide, rim, guide_was, rim_was; };
static int mfx_calm_textures(NSUInteger w, NSUInteger h, NSMutableArray *cb_retain, struct mfx_calm_tex *t, int *fresh)
{
    static __strong id<MTLTexture> tex[8];
    static u64 tw[8], th[8], tf[8], tu[8];
    static int now;
    id<MTLTexture> before = tex[0];
    for (int i = 0; i < (mfx_rim_amount() > 0.0f ? 8 : 6); i++)
        if (!mfx_ensure_private_tex(&tex[i], &tw[i], &th[i], &tf[i], &tu[i], i < 2 ? w : (w + 1) / 2, i < 2 ? h : (h + 1) / 2,
                                    i < 6 ? MTLPixelFormatRGBA16Float : mfx_uncovered_amount() > 0.0f ? MTLPixelFormatRGBA8Unorm : MTLPixelFormatRG8Unorm,
                                    MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite, cb_retain)) return 0;
    if (tex[0] != before) *fresh = 1;
    int last = now; now ^= 1;
    *t = (struct mfx_calm_tex){ tex[last], tex[now], tex[2 + last], tex[2 + now], tex[4 + now], tex[6 + now], tex[4 + last], tex[6 + last] };
    return 1;
}
