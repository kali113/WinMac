// The render pass descriptors kept by WINMAC_MTL4_PASS_REUSE: which slot holds the pass of the same words, and which
// texture handles the slots name. Plain C, checked by tools/macos/tests/pass-table.sh. The caller locks.

enum { PASS_WORDS = 52, PASS_SETS = 256, PASS_WAYS = 4, PASS_SLOTS = PASS_SETS * PASS_WAYS, PASS_NAMED = 65536 };

struct pass_table {
    u64 clock;
    u64 used[PASS_SLOTS]; // 0: empty
    u64 flags[PASS_SLOTS];
    u64 words[PASS_SLOTS][PASS_WORDS];
    // A bit for each handle a slot names, by its hash. Bits of passes put out stay until the next search for one.
    _Atomic u64 named[PASS_NAMED / 64];
};

static inline u64 pass_mix(u64 h)
{
    h ^= h >> 32; h *= 0x9e3779b97f4a7c15ull;
    return h ^ h >> 29;
}

// The words of a K_PASS that hold a texture: eight colours, depth, stencil.
static inline int pass_target_word(int i) { return i < 8 ? 5 * i : i == 8 ? 40 : 44; }

static inline void pass_name(_Atomic u64 *named, const u64 *o)
{
    for (int i = 0; i < 10; i++) {
        u64 h = o[pass_target_word(i)];
        if (!h) continue;
        u64 bit = pass_mix(h) % PASS_NAMED;
        atomic_fetch_or_explicit(&named[bit / 64], 1ull << bit % 64, memory_order_relaxed);
    }
}

// The slot of the pass of words `o` and `flags`; `*kept` 1 when it holds that pass already. Otherwise the slot is given
// to it, and what the caller kept there belongs to another.
static int pass_table_slot(struct pass_table *t, const u64 *o, u64 flags, int *kept)
{
    u64 h = flags;
    for (int i = 0; i < PASS_WORDS; i++) h = (h ^ o[i]) * 0x9e3779b97f4a7c15ull, h ^= h >> 32;
    int at = (int)(h % PASS_SETS) * PASS_WAYS, pick = at;
    for (int i = at; i < at + PASS_WAYS; i++) {
        if (t->used[i] && t->flags[i] == flags && !memcmp(t->words[i], o, sizeof t->words[i])) {
            t->used[i] = ++t->clock;
            *kept = 1;
            return i;
        }
        if (t->used[i] < t->used[pick]) pick = i;
    }
    t->used[pick] = ++t->clock;
    t->flags[pick] = flags;
    memcpy(t->words[pick], o, sizeof t->words[pick]);
    pass_name(t->named, o);
    *kept = 0;
    return pick;
}

// Whether a slot may name `handle`: no lock needed, since nobody records a texture that is being let go.
static inline int pass_table_may_name(struct pass_table *t, u64 handle)
{
    u64 bit = pass_mix(handle) % PASS_NAMED;
    return (int)(atomic_load_explicit(&t->named[bit / 64], memory_order_relaxed) >> bit % 64 & 1);
}

// Empties every slot that names `handle`, telling the caller each through `gone`, and forgets the bits of passes put out.
static void pass_table_drop(struct pass_table *t, u64 handle, void (*gone)(int slot))
{
    static _Atomic u64 fresh[PASS_NAMED / 64]; // the caller's lock holds it too
    memset((void *)fresh, 0, sizeof fresh);
    for (int s = 0; s < PASS_SLOTS; s++) {
        if (!t->used[s]) continue;
        int names = 0;
        for (int i = 0; i < 10; i++) names |= t->words[s][pass_target_word(i)] == handle;
        if (names) { t->used[s] = 0; gone(s); }
        else pass_name(fresh, t->words[s]);
    }
    for (int i = 0; i < PASS_NAMED / 64; i++)
        atomic_store_explicit(&t->named[i], atomic_load_explicit(&fresh[i], memory_order_relaxed), memory_order_relaxed);
}
