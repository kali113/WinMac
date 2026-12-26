#!/bin/sh
# Checks the kept render passes (tools/metal/bridge/pass-table.h): a hit is always the same pass, and a texture that is
# let go is named by none. Plain C: runs on any system. `sh pass-table.sh time` also times the look-ups of a frame.
set -eu
root=$(cd "$(dirname "$0")/../../.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/winmac-pass-table.XXXXXX")
trap 'rm -f "$work/check"; rmdir "$work"' EXIT
"${CC:-cc}" -std=gnu11 -O2 -Wall -Werror -iquote "$root/tools/metal/bridge" -x c - -o "$work/check" <<'C'
#include <assert.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
typedef unsigned long long u64;
#include "pass-table.h"

static struct pass_table t;
static struct { int full; u64 flags, words[PASS_WORDS]; } desc[PASS_SLOTS]; // stands for the descriptors
static void gone(int slot) { desc[slot].full = 0; }
static u64 state = 88172645463325252ull;
static u64 next(u64 n) { state ^= state << 13; state ^= state >> 7; state ^= state << 17; return state % n; }
static u64 handle(u64 i) { return 0x600000000000ull + i * 1024; }

static int ask(const u64 *o, u64 flags)
{
    int kept = 0, slot = pass_table_slot(&t, o, flags, &kept);
    if (kept) assert(desc[slot].full && desc[slot].flags == flags && !memcmp(desc[slot].words, o, sizeof desc[slot].words));
    desc[slot].full = 1;
    desc[slot].flags = flags;
    memcpy(desc[slot].words, o, sizeof desc[slot].words);
    return kept;
}

int main(int argc, char **argv)
{
    unsigned hits = 0, drops = 0;
    for (int round = 0; round < 400000; round++) {
        if (!next(16)) {
            u64 h = handle(next(60));
            if (pass_table_may_name(&t, h)) { pass_table_drop(&t, h, gone); drops++; }
            for (int s = 0; s < PASS_SLOTS; s++)
                for (int i = 0; desc[s].full && i < 10; i++) assert(desc[s].words[pass_target_word(i)] != h);
            continue;
        }
        u64 o[PASS_WORDS] = {0};
        u64 colours = next(3);
        for (u64 i = 0; i < colours; i++) { o[5 * i] = handle(next(8) * 2 + i); o[5 * i + 2] = next(2); }
        if (next(2)) { o[40] = handle(20 + next(40)); o[42] = next(2); }
        o[48] = 1280; o[49] = 720;
        hits += (unsigned)ask(o, next(4) ? 0 : 2);
    }
    assert(hits > 1000 && drops > 1000);
    // One word apart, or other flags, is another pass; the same again is the same.
    u64 o[PASS_WORDS] = {0};
    o[0] = handle(5000);
    ask(o, 0);
    assert(ask(o, 0) && !ask(o, 1) && ask(o, 0));
    for (int i = 1; i < PASS_WORDS; i++) { o[i]++; assert(!ask(o, 0)); o[i]--; }
    puts("Kept render passes are the same passes, and go with their textures");
    if (argc < 2) return 0;
    static u64 frame[250][PASS_WORDS];
    for (int p = 0; p < 250; p++) {
        for (int i = 0; i < 4; i++) frame[p][5 * i] = handle(1000 + p * 5 + i);
        frame[p][40] = handle(1000 + p * 5 + 4);
    }
    memset(&t, 0, sizeof t);
    unsigned kept = 0;
    struct timespec a, b;
    for (int f = 0; f < 101; f++) {
        if (f == 1) clock_gettime(CLOCK_MONOTONIC, &a);
        for (int p = 0; p < 250; p++) { int k; pass_table_slot(&t, frame[p], 0, &k); kept += f && k; }
    }
    clock_gettime(CLOCK_MONOTONIC, &b);
    printf("250 passes: %.1f us a frame, %.1f %% kept\n",
           ((b.tv_sec - a.tv_sec) * 1e9 + (b.tv_nsec - a.tv_nsec)) / 1e5, kept / 250.0);
    return 0;
}
C
"$work/check" "$@"
