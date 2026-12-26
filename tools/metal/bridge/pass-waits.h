// WINMAC_MTL4_PASS_WAITS (Metal 4 path): which stages of a render pass wait for the work before it.
//
// An Apple GPU runs a pass in two halves: the vertex, object and mesh programs of all its draws, then the pixels, tile
// by tile. The first half of a pass can run beside the pixels of the pass before it, or beside compute work. Without
// the switch every pass waits as a whole for all compute work before it, and as a whole for the passes before it as soon
// as the title states any barrier between two passes, which it does for every target it goes on to read. Most of those
// barriers are for pixel programs only.
//
// With it the pixels wait as before. The first half waits only when something named it since it last did:
//   - a barrier whose work after may be a vertex, mesh, index or indirect read (every barrier without PW_FRAGMENT_ONLY;
//     crates/winmac-gpu/src/metal/pass_waits.rs sets that flag);
//   - work of WinMac's own: copies, uploads, fills, depth twins, clamped indirect arguments, expanded rectangles.
// The first pass of each submission waits as a whole: D3D12 needs no barrier between two ExecuteCommandLists calls.
// The first half waits through a queue barrier, which also holds the first half of every later pass behind the same work. So a pass
// that waits for nothing new cannot get ahead of what an earlier pass waited for.
//
// Plain C but for pass_waits_report, so that tools/macos/tests/pass-waits.sh runs the rules without a Mac.

#define PW_FRAGMENT_ONLY (1ull << 9) // K_BARRIER flag: nothing after it is read before the pixels
#define PW_VERTEX_ALL (1ull << 10)   // K_BARRIER flag: the first half waits for everything before, whatever the stages
#define PW_COMPUTE 1u                // the first half has yet to wait for compute, copy and build work
#define PW_RENDER 2u                 // ... for what earlier passes wrote

static unsigned pass_waits_need;
// passes; whose first half waited for neither, for compute work, for passes; barriers that named it, WinMac's own work
static _Atomic u64 pass_waits_n[6];

static int pass_waits_on(void)
{
    static int on = -1;
    if (on < 0) {
        const char *e = getenv("WINMAC_MTL4_PASS_WAITS");
        on = e && (!strcmp(e, "1") || !strcmp(e, "2"));
        if (on) fprintf(stderr, "winmac_metal: WINMAC_MTL4_PASS_WAITS=%s: vertex work waits for what barriers name for it\n", e);
    }
    return on;
}

// A submission starts.
static void pass_waits_start(void)
{
    pass_waits_need = PW_COMPUTE | PW_RENDER;
}

static void pass_waits_name(unsigned what, int own)
{
    pass_waits_need |= what;
    atomic_fetch_add_explicit(&pass_waits_n[own ? 5 : 4], 1, memory_order_relaxed);
}

// A command of the stream, before it is encoded.
static void pass_waits_note(u64 kind, u64 len, const u64 *o)
{
    switch (kind) {
    case K_BARRIER: {
        // One word is a barrier about everything. After compute, copy or build work alone the first half need not wait
        // for passes. After a pass it waits for compute work too, which the pass itself may not have waited for as a whole.
        u64 flags = len == 2 ? o[0] : 0;
        if (flags & PW_FRAGMENT_ONLY) return;
        pass_waits_name((flags & 7) && !(flags & (8 | PW_VERTEX_ALL)) ? PW_COMPUTE : PW_COMPUTE | PW_RENDER, 0);
        return;
    }
    // The title's own work: it says what waits for it.
    case K_DISPATCH: case K_INDIRECT:
    case K_BUILD_BOTTOM: case K_BUILD_TOP: case K_RT_DECODE: case K_RT_POSITIONS: case K_RT_COPY: case K_RT_SIZE:
    // A pass and what is in it.
    case K_PASS: case K_END_PASS: case K_RENDER_PIPELINE: case K_RASTER: case K_VIEWPORTS: case K_SCISSORS:
    case K_BLEND_COLOR: case K_STENCIL_REF: case K_DEPTH_BOUNDS: case K_ARGS: case K_VERTEX_BUFFERS: case K_EXPAND_RECTS_INDIRECT:
    case K_DRAW: case K_DRAW_INDEXED: case K_DRAW_MESH: case K_DRAW_GEOMETRY:
        return;
    default:
        pass_waits_name(PW_COMPUTE | PW_RENDER, 1);
    }
}

// What the first half of the pass at w[from - 1] waits for (PW_ bits); then nothing is due. A barrier inside the pass
// that may name the first half makes the whole pass wait from its start.
static unsigned pass_waits_take(const u64 *w, u64 from, u64 words)
{
    for (u64 i = from; i < words;) {
        u64 kind = w[i] & 0xffff, len = (w[i] >> 16) & 0xffff;
        if (!len || len > words - i || kind == K_END_PASS || kind == K_PASS) break;
        if (kind == K_BARRIER && !(len == 2 && (w[i + 1] & PW_FRAGMENT_ONLY))) pass_waits_need = PW_COMPUTE | PW_RENDER;
        i += len;
    }
    unsigned need = pass_waits_need;
    pass_waits_need = 0;
    atomic_fetch_add_explicit(&pass_waits_n[0], 1, memory_order_relaxed);
    if (!need) atomic_fetch_add_explicit(&pass_waits_n[1], 1, memory_order_relaxed);
    if (need & PW_COMPUTE) atomic_fetch_add_explicit(&pass_waits_n[2], 1, memory_order_relaxed);
    if (need & PW_RENDER) atomic_fetch_add_explicit(&pass_waits_n[3], 1, memory_order_relaxed);
    return need;
}

// WINMAC_METAL_CPU_TIMES=1: a line every 5 s.
static void pass_waits_report(u64 now)
{
    static u64 last;
    if (now - last < 5000000000ull) return;
    u64 n[6];
    for (int i = 0; i < 6; i++) n[i] = atomic_exchange(&pass_waits_n[i], 0);
    if (last)
        fprintf(stderr, "winmac_metal: pass waits (5 s): passes %llu, vertex work free of any wait %llu, waited for compute %llu, "
                "for passes %llu | named by barriers %llu, by WinMac's own work %llu\n",
                n[0], n[1], n[2], n[3], n[4], n[5]);
    last = now;
}
