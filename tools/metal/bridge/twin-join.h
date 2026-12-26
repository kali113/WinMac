// WINMAC_METAL_TWIN_JOIN=1: the copies between depth textures and their writable twins (K_SYNC_DEPTH) that stand
// together in the stream run as one group.
//
// A copy into a depth texture goes through a scratch buffer. By itself each copy uses the buffer from its start, so
// the next one waits for it, and a copy of four shadow maps is four times "into the buffer, wait, out of it, wait".
// Joined, every copy has its own part of the buffer: all go in, one wait, all come out. Copies out of depth
// textures are dispatches, and joined ones run with no wait between them.
//
// The first part decides what may be joined, in plain C (tools/macos/tests/twin-join.sh); the second encodes it.
#ifndef WINMAC_TWIN_JOIN_H
#define WINMAC_TWIN_JOIN_H

// More copies, or more scratch bytes, than this start a group of their own.
#define TWIN_JOIN_MOST 32u
#define TWIN_JOIN_BYTES (16ull << 20)
// Words of a K_SYNC_DEPTH command with its header: mode, source, target, width, height.
#define TWIN_JOIN_WORDS 6u

// One level and slice of a texture that is no view. One placed in a heap (WINMAC_METAL_ALIAS_SHARE) has its bytes there:
// another texture may lie on the same.
struct twin_place { const void *texture; u64 level, slice; const void *heap; u64 begin, end; };

struct twin_copy {
    u64 mode;                    // as K_SYNC_DEPTH: even into the depth texture (4: its stencil), odd out of it
    u64 w, h;
    struct twin_place from, to;
    int widen;                   // a dispatch, not a copy, fills the scratch buffer (16-bit texels into 32-bit depth)
    u64 pitch, bytes, offset;    // its part of the scratch buffer
};

struct twin_run {
    unsigned n, widened, stencils;
    u64 bytes;
    struct twin_copy copy[TWIN_JOIN_MOST];
};

static inline int twin_into_depth(u64 mode) { return !(mode & 1); }

static inline int twin_same_place(const struct twin_place *a, const struct twin_place *b)
{
    return a->texture == b->texture && a->level == b->level && a->slice == b->slice;
}

static inline int twin_shared_bytes(const struct twin_place *a, const struct twin_place *b)
{
    return a->heap && a->heap == b->heap && a->texture != b->texture && a->begin < b->end && b->begin < a->end;
}

// Takes `c` into the group if it can run beside every copy in it: 1 if it did. The first always can.
static inline int twin_run_add(struct twin_run *run, struct twin_copy c)
{
    if (c.mode > 5 || !c.w || !c.h || !c.from.texture || !c.to.texture || run->n == TWIN_JOIN_MOST) return 0;
    int into = twin_into_depth(c.mode);
    for (unsigned i = 0; i < run->n; i++) {
        const struct twin_copy *o = &run->copy[i];
        // One direction a group, and nothing another copy of it writes: read by this one, or written twice. A depth
        // texture's stencil is written by a copy of its own, which waits for the depth copies.
        if (twin_into_depth(o->mode) != into) return 0;
        if (twin_same_place(&o->to, &c.from) || twin_same_place(&o->from, &c.to)) return 0;
        if (twin_same_place(&o->to, &c.to) && (!into || (o->mode == 4) == (c.mode == 4))) return 0;
        if (twin_shared_bytes(&o->to, &c.to) || twin_shared_bytes(&o->to, &c.from) || twin_shared_bytes(&o->from, &c.to)) return 0;
    }
    c.pitch = c.bytes = c.offset = 0;
    if (into) {
        u64 texel = c.mode == 4 ? 1 : (c.mode == 0 && !c.widen ? 2 : 4);
        c.pitch = (c.w * texel + 255ull) & ~255ull;
        c.bytes = c.pitch * c.h;
        c.offset = run->bytes;
        if (run->n && run->bytes + c.bytes > TWIN_JOIN_BYTES) return 0;
        run->bytes += c.bytes;
        run->widened += c.widen != 0;
        run->stencils += c.mode == 4;
    }
    run->copy[run->n++] = c;
    return 1;
}

// Whether the copies out of the scratch buffer go in two steps: depth, then stencil.
static inline int twin_run_two_steps(const struct twin_run *run)
{
    return run->stencils && run->stencils != run->n;
}

// Waits between the group's own commands that running it one by one would have made and running it joined does not.
// Metal 4: a barrier before and after each step. Metal 3: a barrier after each dispatch out of depth, else a change of
// encoder between dispatches and copies (copies in one encoder have none).
static inline unsigned twin_run_saved(const struct twin_run *run, int metal4)
{
    unsigned alone = 0, joined = 0, copies = run->n - run->widened;
    if (!run->n) return 0;
    if (!twin_into_depth(run->copy[0].mode)) return run->n - 1;
    if (metal4) {
        alone = 2 * run->n - 1;
        joined = (run->widened != 0) + (copies != 0) + twin_run_two_steps(run);
    } else {
        for (unsigned i = 0; i < run->n; i++)
            if (run->copy[i].widen) alone += 1 + (i != 0);
        joined = run->widened != 0;
    }
    return alone > joined ? alone - joined : 0;
}

static _Atomic u64 twin_join_copies, twin_join_runs, twin_join_saved, twin_join_pixels, twin_join_alone;

#ifdef __OBJC__

static int twin_join_on(void)
{
    static int on = -1;
    if (on < 0) {
        const char *e = getenv("WINMAC_METAL_TWIN_JOIN");
        on = e && !strcmp(e, "1");
        if (on) fprintf(stderr, "winmac_metal: WINMAC_METAL_TWIN_JOIN=1: copies between depth textures and their twins that stand together run as one group\n");
    }
    return on;
}

static struct twin_place twin_place_of(__unsafe_unretained id<MTLTexture> t)
{
    u64 level = 0, slice = 0;
    while (t.parentTexture) {
        level += t.parentRelativeLevel;
        slice += t.parentRelativeSlice;
        t = t.parentTexture;
    }
    struct twin_place place = { .texture = (__bridge const void *)t, .level = level, .slice = slice };
    __unsafe_unretained id<MTLHeap> heap = t.heap;
    if (heap) {
        place.heap = (__bridge const void *)heap;
        place.begin = t.heapOffset;
        place.end = place.begin + t.allocatedSize;
    }
    return place;
}

// Reads the K_SYNC_DEPTH commands from word `at` on into `run`; `kind` is K_SYNC_DEPTH's number.
static void twin_run_read(struct twin_run *run, const u64 *w, u64 at, u64 words, u64 kind)
{
    run->n = run->widened = run->stencils = 0;
    run->bytes = 0;
    for (; at + TWIN_JOIN_WORDS <= words && w[at] == (kind | (u64)TWIN_JOIN_WORDS << 16); at += TWIN_JOIN_WORDS) {
        const u64 *o = w + at + 1;
        if (o[0] > 5 || !o[1] || !o[2]) break;
        __unsafe_unretained id<MTLTexture> from = OBJ(o[1]), to = OBJ(o[2]);
        __unsafe_unretained id<MTLTexture> depth = to.parentTexture ?: to;
        struct twin_copy c = { .mode = o[0], .w = o[3], .h = o[4], .from = twin_place_of(from), .to = twin_place_of(to),
                               .widen = o[0] == 0 && depth.pixelFormat != MTLPixelFormatDepth16Unorm };
        if (!twin_run_add(run, c)) break;
    }
}

static MTLBlitOption twin_blit_option(const struct twin_copy *c, __unsafe_unretained id<MTLTexture> depth)
{
    if (depth.pixelFormat != MTLPixelFormatDepth32Float_Stencil8) return MTLBlitOptionNone;
    return c->mode == 4 ? MTLBlitOptionStencilFromDepthStencil : MTLBlitOptionDepthFromDepthStencil;
}

static u64 twin_pipeline_of(u64 mode)
{
    return mode == 1 ? 1 : (mode == 3 ? 2 : 3);
}

// Whether every program the group needs was made (else each command is left to say so by itself).
static int twin_run_ready(const struct twin_run *run)
{
    if (run->n < 2) return 0;
    if (run->widened && !sync_depth_pipeline(0)) return 0;
    if (!twin_into_depth(run->copy[0].mode))
        for (unsigned i = 0; i < run->n; i++)
            if (!sync_depth_pipeline(twin_pipeline_of(run->copy[i].mode))) return 0;
    return 1;
}

static void twin_run_count(const struct twin_run *run, int metal4)
{
    u64 pixels = 0;
    for (unsigned i = 0; i < run->n; i++) pixels += run->copy[i].w * run->copy[i].h;
    atomic_fetch_add(&twin_join_copies, run->n);
    atomic_fetch_add(&twin_join_runs, 1);
    atomic_fetch_add(&twin_join_saved, twin_run_saved(run, metal4));
    atomic_fetch_add(&twin_join_pixels, pixels);
}

// The copies, for both kinds of encoder: a blit encoder's (Metal 3) and a Metal 4 compute encoder's have the same
// methods. `ENCODER` copies every texture the group does not widen into the scratch buffer.
#define TWIN_RUN_IN(ENCODER, run, scratch) do { \
    for (unsigned _i = 0; _i < (run)->n; _i++) { \
        const struct twin_copy *_c = &(run)->copy[_i]; \
        if (_c->widen) continue; \
        [ENCODER copyFromTexture:(__bridge id<MTLTexture>)_c->from.texture sourceSlice:_c->from.slice sourceLevel:_c->from.level \
                    sourceOrigin:MTLOriginMake(0, 0, 0) sourceSize:MTLSizeMake(_c->w, _c->h, 1) \
                        toBuffer:(scratch) destinationOffset:_c->offset \
          destinationBytesPerRow:_c->pitch destinationBytesPerImage:_c->bytes]; \
    } \
} while (0)
// Out of it into the depth textures: their depth (`stencil` 0) or their stencil (1).
#define TWIN_RUN_OUT(ENCODER, run, scratch, stencil) do { \
    for (unsigned _i = 0; _i < (run)->n; _i++) { \
        const struct twin_copy *_c = &(run)->copy[_i]; \
        if ((_c->mode == 4) != (stencil)) continue; \
        __unsafe_unretained id<MTLTexture> _d = (__bridge id<MTLTexture>)_c->to.texture; \
        [ENCODER copyFromBuffer:(scratch) sourceOffset:_c->offset sourceBytesPerRow:_c->pitch sourceBytesPerImage:_c->bytes \
                     sourceSize:MTLSizeMake(_c->w, _c->h, 1) \
                      toTexture:_d destinationSlice:_c->to.slice destinationLevel:_c->to.level \
              destinationOrigin:MTLOriginMake(0, 0, 0) options:twin_blit_option(_c, _d)]; \
    } \
} while (0)

// Metal 3's case, with the submission's own macros and names (tools/macos/metal-bridge.sh). `at` moves to the group's
// last command.
#define TWIN_JOIN_M3() \
    if (twin_join_on()) { \
        struct twin_run run; \
        twin_run_read(&run, w, at, a->words, K_SYNC_DEPTH); \
        id<MTLBuffer> scratch = twin_run_ready(&run) && run.bytes ? sync_depth_scratch_buf(run.bytes, &cb_retain) : nil; \
        if (twin_run_ready(&run) && (scratch || !run.bytes)) { \
            int into = twin_into_depth(run.copy[0].mode); \
            if (!into || run.widened) { \
                COMPUTE \
                if (compute_dirty) [compute memoryBarrierWithScope:MTLBarrierScopeBuffers | MTLBarrierScopeTextures]; \
                if (enc_notes && enc_note.length < 512) [enc_note appendFormat:@" depth=%ux%llu@%llu", run.n, run.copy[0].mode, at]; \
                for (unsigned i = 0; i < run.n; i++) { \
                    const struct twin_copy *c = &run.copy[i]; \
                    const u64 *words_of = o + (u64)i * TWIN_JOIN_WORDS; \
                    if (into && !c->widen) continue; \
                    [compute setComputePipelineState:sync_depth_pipeline(into ? 0 : twin_pipeline_of(c->mode))]; \
                    [compute setTexture:OBJ(words_of[1]) atIndex:0]; \
                    if (into) { \
                        uint32_t stride = (uint32_t)(c->pitch / 4); \
                        [compute setBuffer:scratch offset:c->offset atIndex:0]; \
                        [compute setBytes:&stride length:sizeof(stride) atIndex:1]; \
                    } else { \
                        [compute setTexture:OBJ(words_of[2]) atIndex:1]; \
                    } \
                    [compute dispatchThreadgroups:MTLSizeMake((c->w + 7) / 8, (c->h + 7) / 8, 1) \
                            threadsPerThreadgroup:MTLSizeMake(8, 8, 1)]; \
                } \
                RESET_COMPUTE_CACHE(); \
                if (!into) [compute memoryBarrierWithScope:MTLBarrierScopeTextures]; \
            } \
            if (into) { \
                BLIT \
                TWIN_RUN_IN(blit, &run, scratch); \
                TWIN_RUN_OUT(blit, &run, scratch, 0); \
                TWIN_RUN_OUT(blit, &run, scratch, 1); \
            } \
            twin_run_count(&run, 0); \
            at += (u64)(run.n - 1) * TWIN_JOIN_WORDS; \
            break; \
        } \
        atomic_fetch_add(&twin_join_alone, 1); \
    }

// Metal 4's (mtl4-cmd-submit.h).
#define TWIN_JOIN_M4() \
    if (twin_join_on()) { \
        struct twin_run run; \
        twin_run_read(&run, w, at, a->words, K_SYNC_DEPTH); \
        id<MTLBuffer> scratch = twin_run_ready(&run) && run.bytes ? sync_depth_scratch_buf(run.bytes, &cb_retain) : nil; \
        if (twin_run_ready(&run) && (scratch || !run.bytes)) { \
            int into = twin_into_depth(run.copy[0].mode); \
            if (!into || run.widened) { \
                M4_PREP_DISPATCH(); \
                if (!ok) break; \
                if (compute_dirty) \
                    [ce4 barrierAfterEncoderStages:MTLStageDispatch beforeEncoderStages:MTLStageDispatch \
                                 visibilityOptions:MTL4VisibilityOptionDevice]; \
                M4_RESET_C(); \
                for (unsigned i = 0; i < run.n; i++) { \
                    const struct twin_copy *c = &run.copy[i]; \
                    const u64 *words_of = o + (u64)i * TWIN_JOIN_WORDS; \
                    if (into && !c->widen) continue; \
                    [ce4 setComputePipelineState:sync_depth_pipeline(into ? 0 : twin_pipeline_of(c->mode))]; \
                    __unsafe_unretained id<MTLTexture> from = OBJ(words_of[1]), to = OBJ(words_of[2]); \
                    [at_c setTexture:from.gpuResourceID atIndex:0]; \
                    if (into) { \
                        uint32_t stride = (uint32_t)(c->pitch / 4); \
                        [at_c setAddress:scratch.gpuAddress + c->offset atIndex:0]; \
                        [at_c setAddress:M4_TLAB(&stride, sizeof(stride)) atIndex:1]; \
                    } else { \
                        [at_c setTexture:to.gpuResourceID atIndex:1]; \
                    } \
                    [ce4 dispatchThreadgroups:MTLSizeMake((NSUInteger)((c->w + 7) / 8), (NSUInteger)((c->h + 7) / 8), 1) \
                        threadsPerThreadgroup:MTLSizeMake(8, 8, 1)]; \
                } \
                ce4_stages_dirty |= MTLStageDispatch; \
                if (!into) { \
                    [ce4 barrierAfterEncoderStages:MTLStageDispatch beforeEncoderStages:MTLStageDispatch \
                                 visibilityOptions:MTL4VisibilityOptionDevice]; \
                    compute_dirty = 0; \
                } \
            } \
            if (into) { \
                M4_PREP_BLIT(); \
                if (!ok) break; \
                if (ce4_stages_dirty & MTLStageBlit) M4_BLIT_BARRIER(); \
                TWIN_RUN_IN(ce4, &run, scratch); \
                if (run.widened != run.n) M4_BLIT_BARRIER(); \
                TWIN_RUN_OUT(ce4, &run, scratch, 0); \
                if (twin_run_two_steps(&run)) M4_BLIT_BARRIER(); \
                TWIN_RUN_OUT(ce4, &run, scratch, 1); \
                ce4_stages_dirty |= MTLStageBlit; \
                blit_untracked = 1; \
            } \
            twin_run_count(&run, 1); \
            at += (u64)(run.n - 1) * TWIN_JOIN_WORDS; \
            break; \
        } \
        atomic_fetch_add(&twin_join_alone, 1); \
    }

// With the bridge's other counters (WINMAC_METAL_CPU_TIMES).
static int twin_join_line(char *line, size_t left)
{
    if (!twin_join_on()) return 0;
    int n = snprintf(line, left, " | depth copies joined %llu in %llu groups, %llu waits saved, %llu Kpx, %llu alone",
                     atomic_exchange(&twin_join_copies, 0), atomic_exchange(&twin_join_runs, 0), atomic_exchange(&twin_join_saved, 0),
                     atomic_exchange(&twin_join_pixels, 0) / 1000, atomic_exchange(&twin_join_alone, 0));
    return n < 0 || (size_t)n >= left ? 0 : n;
}

#endif // __OBJC__
#endif // WINMAC_TWIN_JOIN_H
