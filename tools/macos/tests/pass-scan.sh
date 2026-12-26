#!/bin/sh
# Checks what the submission notes of its render passes (tools/metal/bridge/pass-scan.h) against walks of the same
# made-up streams. Plain C: runs on any system. `sh pass-scan.sh time` also times both on a frame's worth of draws.
set -eu
root=$(cd "$(dirname "$0")/../../.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/winmac-pass-scan.XXXXXX")
trap 'rm -f "$work/kinds.h" "$work/check"; rmdir "$work"' EXIT
sed -n '/^    K_DISPATCH = 1,/,/^};/p' "$root/tools/macos/metal-bridge.sh" | sed '1i\
enum {' > "$work/kinds.h"
"${CC:-cc}" -std=gnu11 -O2 -Wall -Werror -Wno-comment -I"$work" -iquote "$root/tools/metal/bridge" -x c - -o "$work/check" <<'C'
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
typedef unsigned long long u64;
#include "kinds.h"
#include "pass-scan.h"

static u64 w[1 << 18];
static struct pass_scan scan;
static u64 state = 88172645463325252ull;
static u64 next(u64 n) { state ^= state << 13; state ^= state >> 7; state ^= state << 17; return state % n; }

static u64 put(u64 at, u64 kind, u64 len)
{
    w[at] = kind | len << 16;
    for (u64 i = 1; i < len; i++) w[at + i] = next(3);
    return at + len;
}

static unsigned walked(u64 from, u64 words)
{
    unsigned has = mtl4_pass_has_inpass_split(w, from, words) ? PASS_SPLITS : 0;
    for (u64 i = from; i < words;) {
        u64 k = w[i] & 0xffff, l = (w[i] >> 16) & 0xffff;
        if (k == K_END_PASS || k == K_PASS) break;
        if (k == K_INDIRECT && l == 17 && w[i + 1] != 2 && w[i + 5] && w[i + 2]) has |= PASS_INDIRECT;
        if (k == K_EXPAND_RECTS_INDIRECT && l >= 9) has |= PASS_RECTS;
        i += l;
    }
    return has;
}

static void scan_all(u64 words)
{
    pass_scan_begin(&scan);
    for (u64 i = 0; i < words;) {
        u64 k = w[i] & 0xffff, l = (w[i] >> 16) & 0xffff;
        pass_scan_step(&scan, k, l, w + i + 1);
        i += l;
    }
}

int main(int argc, char **argv)
{
    static const u64 kinds[][2] = {
        {K_PASS, 53}, {K_END_PASS, 1}, {K_END_PASS, 2}, {K_BARRIER, 1}, {K_BARRIER, 2}, {K_BARRIER, 2}, {K_DRAW, 6},
        {K_DRAW_INDEXED, 9}, {K_DRAW_MESH, 7}, {K_DRAW_GEOMETRY, 11}, {K_INDIRECT, 17}, {K_ARGS, 6}, {K_RASTER, 8},
        {K_EXPAND_RECTS_INDIRECT, 9}, {K_EXPAND_RECTS_INDIRECT, 12}, {K_DISPATCH, 12}, {K_COPY, 6},
    };
    unsigned seen[8] = {0};
    for (int round = 0; round < 200000; round++) {
        u64 words = 0, commands = next(60);
        while (commands--) {
            const u64 *k = kinds[next(sizeof kinds / sizeof *kinds)];
            u64 at = words;
            words = put(words, k[0], k[1]);
            if (k[0] == K_BARRIER && k[1] == 2) w[at + 1] = next(512);
        }
        scan_all(words);
        u64 pass = 0;
        for (u64 i = 0; i < words; i += (w[i] >> 16) & 0xffff) {
            if ((w[i] & 0xffff) != K_PASS) continue;
            unsigned has = pass_scan_has(&scan, pass++);
            assert(has == walked(i + 53, words));
            seen[has]++;
        }
        assert(pass == scan.passes);
    }
    for (int i = 0; i < 8; i++) assert(seen[i]);
    // Past the table every question goes to the stream.
    u64 words = 0;
    for (int i = 0; i < PASS_SCAN_MAX + 1; i++) words = put(words, K_PASS, 53);
    words = put(words, K_DRAW, 6);
    scan_all(words);
    assert(pass_scan_has(&scan, PASS_SCAN_MAX - 1) == 0);
    assert(pass_scan_has(&scan, PASS_SCAN_MAX) & PASS_UNKNOWN);
    puts("What a submission notes of its passes matches the walks");

    if (argc < 2) return 0;
    // 12 submissions of 21 passes with 20 draws each: 5,040 draws, 250 passes.
    words = 0;
    u64 starts[21];
    for (int p = 0; p < 21; p++) {
        starts[p] = words = put(words, K_PASS, 53);
        for (int d = 0; d < 20; d++) {
            if (d & 1) words = put(words, K_RENDER_PIPELINE, 3);
            words = put(put(put(put(words, K_ARGS, 6), K_ARGS, 6), K_VERTEX_BUFFERS, 10), K_DRAW_INDEXED, 9);
        }
        words = put(words, K_END_PASS, 1);
    }
    static u64 frame[12][1 << 15];
    assert(words <= 1 << 15);
    for (int i = 0; i < 12; i++) memcpy(frame[i], w, words * 8);
    static char cold[64 << 20];
    double took[2] = {0};
    volatile unsigned keep = 0;
    for (int round = 0; round < 40; round++) {
        for (int which = 0; which < 2; which++) {
            memset(cold, round, sizeof cold);
            for (int s = 0; s < 12; s++) {
                const u64 *f = frame[s];
                struct timespec a, b;
                clock_gettime(CLOCK_MONOTONIC, &a);
                // The budgets' walk, as the submission has it, with the notes taken in it or the walks after it.
                u64 args = 0, indirect = 0, rects = 0, builds = 0;
                pass_scan_begin(&scan);
                for (u64 i = 0; i < words;) {
                    u64 k = f[i] & 0xffff, l = (f[i] >> 16) & 0xffff;
                    if (!l || l > words - i) break;
                    if (which) pass_scan_step(&scan, k, l, f + i + 1);
                    if (k == K_DISPATCH && l == 12) args += f[i + 5];
                    else if (k == K_ARGS && l == 6) args += f[i + 3];
                    else if (k == K_AMBIENT && l == 10) args += f[i + 9];
                    else if (k == K_INDIRECT && l == 17) indirect++;
                    else if (k == K_EXPAND_RECTS_INDIRECT && l >= 9) rects++;
                    else if ((k == K_BUILD_BOTTOM && l >= 6) || (k == K_BUILD_TOP && l == 9)) builds++;
                    i += l;
                }
                keep += (unsigned)(args + indirect + rects + builds);
                for (u64 p = 0; p < 21; p++)
                    keep += which ? (int)pass_scan_has(&scan, p) : mtl4_pass_has_inpass_split(f, starts[p], words);
                clock_gettime(CLOCK_MONOTONIC, &b);
                took[which] += (b.tv_sec - a.tv_sec) * 1e6 + (b.tv_nsec - a.tv_nsec) / 1e3;
            }
        }
    }
    printf("a frame: walks %.1f us, noted %.1f us (both with the budgets)\n", took[0] / 40, took[1] / 40);
    return 0;
}
C
"$work/check" "$@"
