// What each render pass of a submission holds, noted while the stream's budgets are counted before encoding, so that
// a pass start does not walk the pass's commands again to ask. Plain C, checked against the walk it replaces by
// tools/macos/tests/pass-scan.sh. Under submit_lock.

// Whether a barrier inside the pass splits it: one among fragment stages behind a draw, with more of the pass after it.
static int mtl4_pass_has_inpass_split(const u64 *w, u64 from, u64 words)
{
    int saw_draw = 0;
    for (u64 i = from; i < words;) {
        u64 h = w[i], k = h & 0xffff, l = (h >> 16) & 0xffff;
        if (!l || l > words - i) break;
        if (k == K_END_PASS || k == K_PASS) break;
        if (k == K_DRAW || k == K_DRAW_INDEXED || k == K_DRAW_MESH || k == K_DRAW_GEOMETRY
            || (k == K_INDIRECT && l == 17 && w[i + 1] != 2)) {
            saw_draw = 1;
        } else if (k == K_BARRIER && saw_draw) {
            u64 bf = (l == 2) ? w[i + 1] : (0x0fULL | (0x0fULL << 4) | (1ULL << 8));
            if (!((bf & 8ULL) && (bf & 128ULL))) { i += l; continue; }
            u64 j = i + l;
            while (j < words && (w[j] & 0xffff) == K_BARRIER) {
                u64 jl = (w[j] >> 16) & 0xffff;
                if (!jl || jl > words - j) break;
                j += jl;
            }
            if (j < words) {
                u64 nk = w[j] & 0xffff;
                if (nk != K_END_PASS && nk != K_PASS) return 1;
            }
        }
        i += l;
    }
    return 0;
}

enum {
    PASS_SPLITS = 1,   // mtl4_pass_has_inpass_split
    PASS_INDIRECT = 2, // an indirect draw with records to clamp
    PASS_RECTS = 4,    // an indirect rectangle list to expand
    PASS_UNKNOWN = 8,  // past the table: ask the stream
    PASS_SCAN_MAX = 2048,
};

struct pass_scan {
    u64 passes;
    int open, drew, barred;
    uint8_t has[PASS_SCAN_MAX];
};

static inline void pass_scan_begin(struct pass_scan *s)
{
    s->passes = 0;
    s->open = s->drew = s->barred = 0;
}

// One command of the stream, in order: its kind `k`, its words `l` and its operands `o`.
static inline void pass_scan_step(struct pass_scan *s, u64 k, u64 l, const u64 *o)
{
    if (k == K_PASS) {
        s->open = s->passes < PASS_SCAN_MAX;
        if (s->open) s->has[s->passes] = 0;
        s->passes++;
        s->drew = s->barred = 0;
        return;
    }
    if (!s->open) return;
    if (k == K_END_PASS) { s->open = 0; return; }
    if (k == K_BARRIER) {
        u64 bf = (l == 2) ? o[0] : (0x0fULL | (0x0fULL << 4) | (1ULL << 8));
        if (s->drew && (bf & 8ULL) && (bf & 128ULL)) s->barred = 1;
        return;
    }
    uint8_t *has = &s->has[s->passes - 1];
    if (s->barred) *has |= PASS_SPLITS;
    if (k == K_DRAW || k == K_DRAW_INDEXED || k == K_DRAW_MESH || k == K_DRAW_GEOMETRY) {
        s->drew = 1;
    } else if (k == K_INDIRECT && l == 17 && o[0] != 2) {
        s->drew = 1;
        if (o[1] && o[4]) *has |= PASS_INDIRECT;
    } else if (k == K_EXPAND_RECTS_INDIRECT && l >= 9) {
        *has |= PASS_RECTS;
    }
}

static inline unsigned pass_scan_has(const struct pass_scan *s, u64 pass)
{
    return pass < s->passes && pass < PASS_SCAN_MAX ? s->has[pass] : PASS_UNKNOWN | PASS_INDIRECT | PASS_RECTS;
}
