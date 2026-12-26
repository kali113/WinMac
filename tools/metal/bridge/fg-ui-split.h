#pragma once

// Single-plane Frame Generation UI composite pass recognition and tail safety.
// Included by tools/macos/metal-bridge.sh after command stream `enum` definitions.

// Only synchronization, readback, and pure buffer-to-buffer copies after the draw.
// A buffer-only K_COPY cannot write a private MTLTexture backbuffer (matching
// fg_tail_target_write_op for subsequent submissions).
static BOOL fg_read_only_tail(const u64 *w, u64 at, u64 count)
{
    while (at < count) {
        u64 kind = w[at] & 0xffff, len = (w[at] >> 16) & 0xffff;
        if (!len || len > count - at) return NO;
        if (!((kind == K_BARRIER && (len == 1 || len == 2)) || (kind == K_DRAIN && len == 2)
              || (kind == K_COPY && len == 6) || (kind == K_DOWNLOAD && len == 14))) return NO;
        at += len;
    }
    return YES;
}

// A conservative hint: one non-indexed, six-vertex triangle draw into a
// single loaded colour attachment. Never alter the pass or the real frame.
// `why`, if given, takes what did not match.
static u64 fg_composite_check(const u64 *pass, const u64 *w, u64 at, u64 count, const char **why)
{
#define NOT(reason) do { if (why) *why = (reason); return 0; } while (0)
    if (!pass[0] || pass[1]) NOT("no first target, or not its first level");
    if (pass[2]) NOT("its target is not loaded and stored");
    if (pass[40] || pass[44]) NOT("it has a depth or stencil target");
    if (pass[50] > 1 || pass[51] > 1) NOT("it is multisampled or layered");
    for (int i = 1; i < 8; ++i) if (pass[5 * i]) NOT("it has more than one colour target");
    u64 pipe = 0;
    BOOL drew = NO;
    while (at < count) {
        u64 kind = w[at] & 0xffff, len = (w[at] >> 16) & 0xffff;
        if (!len || len > count - at) NOT("a command of a wrong length");
        const u64 *o = w + at + 1;
        switch (kind) {
        case K_RENDER_PIPELINE:
            if (len != 3 || !o[0]) NOT("no pipeline");
            if (pipe) NOT("more than one pipeline");
            pipe = o[0];
            break;
        case K_DRAW:
            if (len != 6 || !pipe) NOT("a draw without a pipeline");
            if (drew) NOT("more than one draw");
            if (o[0] != MTLPrimitiveTypeTriangle || o[1] || o[2] != 6 || o[3] != 1 || o[4])
                NOT("its draw is not one of six vertices");
            drew = YES;
            break;
        case K_END_PASS:
            if (len != 1 || !drew) NOT("no draw");
            if (!fg_read_only_tail(w, at + len, count)) NOT("more work after it in the same submission");
            return pipe;
        case K_RASTER: if (len != 8) NOT("raster state"); break;
        case K_BLEND_COLOR: case K_STENCIL_REF: if (len != 3) NOT("blend or stencil state"); break;
        case K_DEPTH_BOUNDS: if (len != 2) NOT("depth bounds"); break;
        case K_ARGS: if (len != 6) NOT("arguments"); break;
        case K_VIEWPORTS: if (len != 5 || o[0] != 1) NOT("more than one viewport"); break;
        case K_SCISSORS: if (len != 4 || o[0] != 1) NOT("more than one scissor"); break;
        case K_VERTEX_BUFFERS: if (len < 2 || o[0] > 32 || len != 2 + 4 * o[0]) NOT("vertex buffers"); break;
        default: NOT("another command in the pass (an indexed, indirect or mesh draw)");
        }
        at += len;
    }
    NOT("the pass does not end in its submission");
#undef NOT
}

static u64 fg_composite_pipeline(const u64 *pass, const u64 *w, u64 at, u64 count)
{
    return fg_composite_check(pass, w, at, count, NULL);
}

// Returns 0 if the command stream [at, count) cannot write `target`,
// otherwise returns the first opcode kind that may modify `target`.
static unsigned fg_tail_target_write_op(id<MTLTexture> target, const u64 *w, u64 at, u64 count)
{
    __unsafe_unretained id<MTLTexture> tbase = target ? (target.parentTexture ?: target) : nil;
    while (at < count) {
        u64 kind = w[at] & 0xffff, len = (w[at] >> 16) & 0xffff;
        if (!len || len > count - at) return (unsigned)(kind ?: 0xffffu);
        const u64 *o = w + at + 1;
        switch (kind) {
        case K_BARRIER:
            if (len != 1 && len != 2) return (unsigned)kind;
            break;
        case K_DRAIN:
            if (len != 2) return (unsigned)kind;
            break;
        case K_DOWNLOAD:
            if (len != 14) return (unsigned)kind;
            break;
        // Pure buffer / acceleration-structure ops cannot modify a private MTLTexture.
        case K_COPY:
            if (len != 6) return (unsigned)kind;
            break;
        case K_FILL:
            if (len != 5) return (unsigned)kind;
            break;
        case K_RT_DECODE:
        case K_RT_POSITIONS:
        case K_RT_COPY:
        case K_RT_SIZE:
        case K_BUILD_BOTTOM:
        case K_BUILD_TOP:
            break;
        // Explicit texture writes: safe only when destination base texture != target base.
        case K_UPLOAD: {
            if (len != 14 || !o[4]) return (unsigned)kind;
            __unsafe_unretained id<MTLTexture> dt = OBJ(o[4]);
            if (!dt || (dt.parentTexture ?: dt) == tbase) return (unsigned)kind;
            break;
        }
        case K_COPY_TEXTURE: {
            if (len != 16 || !o[10]) return (unsigned)kind;
            __unsafe_unretained id<MTLTexture> dt = OBJ(o[10]);
            if (!dt || (dt.parentTexture ?: dt) == tbase) return (unsigned)kind;
            break;
        }
        case K_RESOLVE: {
            if (len != 7 || !o[3]) return (unsigned)kind;
            __unsafe_unretained id<MTLTexture> dt = OBJ(o[3]);
            if (!dt || (dt.parentTexture ?: dt) == tbase) return (unsigned)kind;
            break;
        }
        case K_CLEAR_RECT: {
            if (len != 10 || !o[0]) return (unsigned)kind;
            __unsafe_unretained id<MTLTexture> dt = OBJ(o[0]);
            if (!dt || (dt.parentTexture ?: dt) == tbase) return (unsigned)kind;
            break;
        }
        default:
            return (unsigned)kind;
        }
        at += len;
    }
    return 0;
}

// Why a presented picture came without a separate HUD: the last render pass into each large 8 or 10 bit target of this
// frame, and what did not match. Said once for each reason, up to eight. Under submit_lock. `tex` is compared only.
struct fg_ui_note { const void *tex; const char *why; u64 pipe, format, blend; unsigned draws, late; };
static struct fg_ui_note fg_ui_notes[16];
static unsigned fg_ui_note_next, fg_ui_said, fg_ui_looked;
static const char *fg_ui_said_why[8];

static BOOL fg_ui_noting(void) { return fg_scene_enabled && fg_ui_split_enabled && fg_ui_said < 8 && fg_ui_looked < 20000; }

// In play now: what was said at the title's first screens is asked again, and the frame's other large 8 bit targets are
// listed once each, for a HUD drawn into a layer of its own (its alpha would tell the HUD's place exactly).
static BOOL fg_ui_in_play;
static void fg_ui_note_play(void)
{
    if (fg_ui_in_play) return;
    fg_ui_in_play = YES;
    fg_ui_said = fg_ui_looked = 0;
}
static void fg_ui_note_layer(id<MTLTexture> t, u64 actions, const u64 *w, u64 at, u64 count)
{
    static u64 said[12];
    static unsigned n;
    MTLPixelFormat f = t.pixelFormat;
    if (!fg_ui_in_play || n >= 12 || (f != MTLPixelFormatRGBA8Unorm && f != MTLPixelFormatRGBA8Unorm_sRGB
                                      && f != MTLPixelFormatBGRA8Unorm && f != MTLPixelFormatBGRA8Unorm_sRGB)) return;
    unsigned draws = 0;
    for (u64 k = at; k < count;) {
        u64 op = w[k] & 0xffff, size = (w[k] >> 16) & 0xffff;
        if (!size || size > count - k || op == K_END_PASS) break;
        draws += op == K_DRAW || op == K_DRAW_INDEXED;
        k += size;
    }
    u64 key = (u64)f << 48 | (u64)t.width << 32 | (u64)t.height << 16 | (actions & 0x7fff) << 1 | (draws > 8);
    for (unsigned i = 0; i < n; ++i) if (said[i] == key) return;
    said[n++] = key;
    fprintf(stderr, "winmac_metal: FG HUD layer? %lux%lu format=%lu actions=0x%llx draws=%u\n",
            (unsigned long)t.width, (unsigned long)t.height, (unsigned long)f, (unsigned long long)actions, draws);
}

static struct fg_ui_note *fg_ui_note_of(const void *tex, BOOL add)
{
    for (unsigned i = 0; i < 16; ++i) if (fg_ui_notes[i].tex == tex) return fg_ui_notes + i;
    if (!add) return NULL;
    struct fg_ui_note *n = fg_ui_notes + fg_ui_note_next++ % 16;
    *n = (struct fg_ui_note){.tex = tex};
    return n;
}

static void fg_ui_note_stream(const u64 *w, u64 count)
{
    if (!fg_ui_noting()) return;
    for (u64 at = 0; at < count;) {
        u64 kind = w[at] & 0xffff, len = (w[at] >> 16) & 0xffff;
        if (!len || len > count - at) return;
        const u64 *o = w + at + 1;
        at += len;
        if (kind != K_PASS || len != 53 || !o[0]) continue;
        __unsafe_unretained id<MTLTexture> t = OBJ(o[0]);
        MTLPixelFormat f = t.pixelFormat;
        if (t.width < 1280 || t.height < 720) continue;
        fg_ui_note_layer(t, o[2], w, at, count);
        if ((f != MTLPixelFormatRGBA8Unorm && f != MTLPixelFormatRGB10A2Unorm && f != MTLPixelFormatBGR10A2Unorm)) continue;
        const char *why = NULL;
        struct fg_ui_note n = {.tex = (__bridge const void *)(t.parentTexture ?: t), .format = f};
        n.pipe = fg_composite_check(o, w, at, count, &why);
        for (u64 k = at; k < count;) {
            u64 op = w[k] & 0xffff, size = (w[k] >> 16) & 0xffff;
            if (!size || size > count - k || op == K_END_PASS) break;
            if (op == K_RENDER_PIPELINE && size == 3 && w[k + 1])
                n.blend = [objc_getAssociatedObject(OBJ(w[k + 1]), &fg_ui_blend_key) unsignedLongLongValue];
            n.draws += op == K_DRAW || op == K_DRAW_INDEXED;
            k += size;
        }
        n.why = why ?: objc_getAssociatedObject(OBJ(n.pipe), &fg_composite_tag) ? why : "its blend state is not a HUD's";
        *fg_ui_note_of(n.tex, YES) = n;
    }
}

// A HUD pass that was found, and that a later command `op` may have drawn over.
static void fg_ui_note_late(id<MTLTexture> target, unsigned op)
{
    if (!fg_ui_noting() || !target) return;
    struct fg_ui_note *n = fg_ui_note_of((__bridge const void *)(target.parentTexture ?: target), YES);
    n->why = "found, but later work may write its target";
    n->late = op;
}

static void fg_ui_note_present(id<MTLTexture> src, BOOL split)
{
    if (fg_ui_noting() && src) {
        ++fg_ui_looked;
        struct fg_ui_note *n = split ? NULL : fg_ui_note_of((__bridge const void *)(src.parentTexture ?: src), NO);
        const char *why = split ? NULL : !n ? "no render pass drew it in this frame (a compute program or a copy)"
            : n->why ?: "found, but without this frame's motion or its copy";
        for (unsigned i = 0; why && i < fg_ui_said; ++i) if (fg_ui_said_why[i] == why) why = NULL;
        if (why) {
            fg_ui_said_why[fg_ui_said++] = why;
            fprintf(stderr, "winmac_metal: FG HUD pass not found (present %u): %s; format=%lu blend=0x%llx draws=%u later_op=%u\n",
                    fg_ui_looked, why, (unsigned long)src.pixelFormat, n ? n->blend : 0ull, n ? n->draws : 0, n ? n->late : 0);
        }
    }
    memset(fg_ui_notes, 0, sizeof fg_ui_notes);
}
