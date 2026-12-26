// WINMAC_METAL_BARRIER_CHAINS (Metal 4 path): a barrier also waits for what the stages before it already wait for.
//
// D3D12 barriers on one resource complete in order, so waits add up: a dispatch writes a texture, one barrier makes the
// pixels wait for it, the next makes compute work wait for the pixels. The second dispatch then waits for the first.
// The title states the second barrier with only the pixels before it. In an open compute encoder that has no pixels to
// wait for, so without the switch nothing is encoded, and when no pass came between the two dispatches may overlap.
//
// Here each stage of the open encoder has a note of what waits before it and since which barrier. When a barrier names
// that stage as the one before, the noted stages are waited for too, unless a barrier since did that already. The end of
// the encoder needs no note: whatever comes after waits for all of it.
//
// Plain C but for barrier_chains_report, so that tools/macos/tests/barrier-chains.sh runs the rules without a Mac.

static u64 barrier_chains_seq;
static u64 barrier_chains_from[4][4]; // [stage][before]: stage waits for `before` as of this barrier (0: does not)
static _Atomic u64 barrier_chains_n[2]; // barriers inside an open compute encoder, those that got a stage more

static int barrier_chains_on(void)
{
    static int on = -1;
    if (on < 0) {
        const char *e = getenv("WINMAC_METAL_BARRIER_CHAINS");
        on = e && (!strcmp(e, "1") || !strcmp(e, "2"));
        if (on) fprintf(stderr, "winmac_metal: WINMAC_METAL_BARRIER_CHAINS=%s: barriers wait for what the stages before them wait for\n", e);
    }
    return on;
}

// A compute encoder opens.
static void barrier_chains_reset(void)
{
    memset(barrier_chains_from, 0, sizeof(barrier_chains_from));
}

// The scope flags of a K_BARRIER inside an open compute encoder (bits 0-3 the stages before: dispatch, copy, build,
// render; 4-7 those after; 8 device visibility), with the stages that chain to it added.
static u64 barrier_chains(u64 flags)
{
    const u64 seq = ++barrier_chains_seq;
    u64 upto[4] = { 0 }; // of each stage, the last barrier whose earlier work this one waits for
    u64 add = 0;
    for (int b = 0; b < 4; b++) {
        if (!(flags >> b & 1)) continue;
        for (int x = 0; x < 4; x++)
            if (barrier_chains_from[b][x] > upto[x]) upto[x] = barrier_chains_from[b][x];
    }
    for (int x = 0; x < 4; x++)
        if (flags >> x & 1) upto[x] = seq;
    for (int s = 0; s < 4; s++) {
        if (!(flags >> (4 + s) & 1)) continue;
        for (int x = 0; x < 4; x++) {
            if (upto[x] <= barrier_chains_from[s][x]) continue; // it waits for that already
            barrier_chains_from[s][x] = upto[x];
            // Passes are not in this encoder, and a stage of a pass waits for the encoder's end.
            if (x < 3 && s < 3 && !(flags >> x & 1)) add |= 1ull << x;
        }
    }
    atomic_fetch_add_explicit(&barrier_chains_n[0], 1, memory_order_relaxed);
    if (!add) return flags;
    atomic_fetch_add_explicit(&barrier_chains_n[1], 1, memory_order_relaxed);
    return flags | add | 1ull << 8;
}

// WINMAC_METAL_CPU_TIMES=1: a line every 5 s.
static void barrier_chains_report(u64 now)
{
    static u64 last;
    if (now - last < 5000000000ull) return;
    u64 n[2] = { atomic_exchange(&barrier_chains_n[0], 0), atomic_exchange(&barrier_chains_n[1], 0) };
    if (last) fprintf(stderr, "winmac_metal: barrier chains (5 s): barriers between compute work %llu, with a wait added %llu\n", n[0], n[1]);
    last = now;
}
