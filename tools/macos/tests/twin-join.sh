#!/bin/sh
# Test which copies between depth textures and their twins WINMAC_METAL_TWIN_JOIN runs as one group, without a Metal
# device or game files: the plain C half of tools/metal/bridge/twin-join.h.
set -eu
root="$(cd "$(dirname "$0")/../../.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/winmac-twin-join.XXXXXX")"
trap 'rm -f "$tmp/check.c" "$tmp/check"; rmdir "$tmp"' EXIT
cat > "$tmp/check.c" <<'C'
#include <assert.h>
#include <stdint.h>
#include <string.h>
typedef uint64_t u64;
#include "twin-join.h"

static int textures[64];
static struct twin_place at(int texture, u64 level, u64 slice)
{
    return (struct twin_place){ .texture = &textures[texture], .level = level, .slice = slice };
}
static struct twin_copy copy(u64 mode, struct twin_place from, struct twin_place to, u64 w, u64 h)
{
    return (struct twin_copy){ .mode = mode, .w = w, .h = h, .from = from, .to = to };
}
// The scratch parts lie one behind the other, each big enough and aligned as a blit needs.
static void parts(const struct twin_run *r)
{
    u64 end = 0;
    for (unsigned i = 0; i < r->n; i++) {
        const struct twin_copy *c = &r->copy[i];
        assert(c->offset == end && c->offset % 256 == 0 && c->pitch % 256 == 0);
        u64 texel = c->mode == 4 ? 1 : (c->mode == 0 && !c->widen ? 2 : 4);
        assert(c->pitch >= c->w * texel && c->bytes == c->pitch * c->h);
        end += c->bytes;
    }
    assert(end == r->bytes);
}

int main(void)
{
    static struct twin_run r;
    const struct twin_run none = {0};
#define NEW() (r = none)

    // Four slices of a shadow map, 16 bits: one wait in place of seven.
    NEW();
    for (u64 s = 0; s < 4; s++) assert(twin_run_add(&r, copy(0, at(1, 0, s), at(0, 0, s), 1024, 1024)));
    parts(&r);
    assert(r.n == 4 && r.bytes == 4 * 2048 * 1024 && !twin_run_two_steps(&r));
    assert(twin_run_saved(&r, 1) == 6 && twin_run_saved(&r, 0) == 0);
    // Levels of one texture have places of their own.
    assert(twin_run_add(&r, copy(0, at(1, 1, 0), at(0, 1, 0), 512, 512)));
    parts(&r);

    // The same target twice, or a target another copy of the group reads: a new group.
    assert(!twin_run_add(&r, copy(0, at(2, 0, 0), at(0, 0, 2), 1024, 1024)));
    assert(!twin_run_add(&r, copy(0, at(0, 0, 1), at(3, 0, 0), 1024, 1024)));
    assert(!twin_run_add(&r, copy(0, at(4, 0, 0), at(1, 0, 3), 1024, 1024)));
    // Textures on the same bytes of a heap: the last copy has to win. Beside each other they are as any two.
    {
        static int heap;
        struct twin_place a = at(10, 0, 0), b = at(11, 0, 0), next = at(12, 0, 0);
        a.heap = b.heap = next.heap = &heap;
        a.end = 4096; b.begin = 2048; b.end = 6144; next.begin = 6144; next.end = 8192;
        static struct twin_run p;
        assert(twin_run_add(&p, copy(0, at(13, 0, 0), a, 64, 64)));
        assert(!twin_run_add(&p, copy(0, at(14, 0, 0), b, 64, 64)));
        assert(twin_run_add(&p, copy(0, at(14, 0, 0), next, 64, 64)));
        assert(!twin_run_add(&p, copy(0, b, at(15, 0, 0), 64, 64)));
        struct twin_place more = a;
        more.slice = 1;
        assert(twin_run_add(&p, copy(0, at(13, 0, 1), more, 64, 64)) && p.n == 3);
    }
    // The other direction too, and what is no copy.
    assert(!twin_run_add(&r, copy(1, at(5, 0, 0), at(6, 0, 0), 64, 64)));
    assert(!twin_run_add(&r, copy(6, at(5, 0, 0), at(6, 0, 0), 64, 64)));
    assert(!twin_run_add(&r, copy(0, at(5, 0, 0), at(6, 0, 0), 0, 64)));
    struct twin_copy lost = copy(0, at(5, 0, 0), at(6, 0, 0), 64, 64);
    lost.from.texture = NULL;
    assert(!twin_run_add(&r, lost));
    assert(r.n == 5);
    parts(&r);

    // Depth and stencil of one texture: both in, then depth out, a wait, stencil out.
    NEW();
    for (u64 s = 0; s < 2; s++) {
        assert(twin_run_add(&r, copy(2, at(1, 0, s), at(0, 0, s), 300, 200)));
        assert(twin_run_add(&r, copy(4, at(2, 0, s), at(0, 0, s), 300, 200)));
    }
    parts(&r);
    assert(twin_run_two_steps(&r) && twin_run_saved(&r, 1) == 7 - 2);
    assert(!twin_run_add(&r, copy(4, at(3, 0, 0), at(0, 0, 1), 300, 200)));
    NEW();
    assert(twin_run_add(&r, copy(4, at(2, 0, 0), at(0, 0, 0), 300, 200)));
    assert(!twin_run_two_steps(&r));

    // Out of depth textures: no scratch; the two planes of one texture may be read side by side.
    NEW();
    assert(twin_run_add(&r, copy(3, at(0, 0, 0), at(1, 0, 0), 300, 200)));
    assert(twin_run_add(&r, copy(5, at(0, 0, 0), at(2, 0, 0), 300, 200)));
    assert(!twin_run_add(&r, copy(5, at(3, 0, 0), at(2, 0, 0), 300, 200)));
    assert(!twin_run_add(&r, copy(2, at(4, 0, 0), at(5, 0, 0), 300, 200)));
    assert(r.bytes == 0 && twin_run_saved(&r, 1) == 1 && twin_run_saved(&r, 0) == 1);

    // Widened copies: Metal 3 changes encoder between each dispatch and its copy.
    NEW();
    for (int i = 0; i < 3; i++) {
        struct twin_copy c = copy(0, at(10 + i, 0, 0), at(20 + i, 0, 0), 100, 50);
        c.widen = 1;
        assert(twin_run_add(&r, c));
    }
    parts(&r);
    assert(r.copy[0].pitch == 512 && twin_run_saved(&r, 1) == 4 && twin_run_saved(&r, 0) == 4);
    assert(twin_run_add(&r, copy(0, at(13, 0, 0), at(23, 0, 0), 100, 50)) && r.copy[3].pitch == 256);
    parts(&r);
    assert(twin_run_saved(&r, 1) == 7 - 2);

    // A group ends at the scratch limit and at the most copies; one copy past the limit runs by itself.
    NEW();
    assert(twin_run_add(&r, copy(2, at(1, 0, 0), at(0, 0, 0), 4096, 4096)) && r.bytes > TWIN_JOIN_BYTES);
    assert(!twin_run_add(&r, copy(2, at(3, 0, 0), at(2, 0, 0), 64, 1)));
    NEW();
    assert(twin_run_add(&r, copy(2, at(1, 0, 0), at(0, 0, 0), 2048, 2048)));
    assert(!twin_run_add(&r, copy(2, at(1, 0, 1), at(0, 0, 1), 64, 1)) && r.bytes == TWIN_JOIN_BYTES);
    NEW();
    for (u64 s = 0; s < TWIN_JOIN_MOST; s++) assert(twin_run_add(&r, copy(0, at(1, 0, s), at(0, 0, s), 64, 64)));
    assert(!twin_run_add(&r, copy(0, at(1, 0, TWIN_JOIN_MOST), at(0, 0, TWIN_JOIN_MOST), 64, 64)));
    parts(&r);
    assert(twin_run_saved(&none, 1) == 0);

    // Any order of copies: joined, no two writes meet and no read meets a write.
    uint32_t seed = 1;
    for (int round = 0; round < 20000; round++) {
        NEW();
        for (int k = 0; k < 40; k++) {
            uint32_t v[7];
            for (int i = 0; i < 7; i++) { seed = seed * 1664525u + 1013904223u; v[i] = seed >> 16; }
            struct twin_copy c = copy(v[0] % 6, at(v[1] % 5, v[2] % 2, v[3] % 3), at(v[4] % 5, v[5] % 2, v[6] % 3), 64 + v[0] % 500, 1 + v[1] % 90);
            c.widen = c.mode == 0 && v[2] & 4;
            if (!twin_run_add(&r, c)) break;
        }
        if (r.n && twin_into_depth(r.copy[0].mode)) parts(&r);
        for (unsigned i = 0; i < r.n; i++)
            for (unsigned j = 0; j < r.n; j++) {
                const struct twin_copy *a = &r.copy[i], *b = &r.copy[j];
                assert((a->mode & 1) == (b->mode & 1));
                if (i == j) continue;
                assert(!twin_same_place(&a->to, &b->from));
                assert(!twin_same_place(&a->to, &b->to) || (a->mode == 4) != (b->mode == 4));
            }
    }
    return 0;
}
C
cc -std=c11 -O1 -Wall -Wextra -Werror -Wno-unused-function -Wno-unused-variable -I"$root/tools/metal/bridge" "$tmp/check.c" -o "$tmp/check"
"$tmp/check"
echo "Depth twin copy grouping passed"
