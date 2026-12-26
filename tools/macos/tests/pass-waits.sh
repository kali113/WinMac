#!/bin/sh
# The rules of WINMAC_MTL4_PASS_WAITS (tools/metal/bridge/pass-waits.h), on streams written by hand. Needs no Mac.
set -eu
root=$(cd "$(dirname "$0")/../../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
kinds=$(sed -n '/^ *K_DISPATCH = 1,/,/^};/p' "$root/tools/macos/metal-bridge.sh")
{
    cat <<'C'
#include <assert.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
typedef unsigned long long u64;
C
    printf 'enum {\n%s\n' "$kinds"
    cat <<'C'
#include "pass-waits.h"

#define CMD(kind, len) ((u64)(kind) | (u64)(len) << 16)
enum { DISPATCH = 1, RENDER = 8, TO_COMPUTE = 16, TO_RENDER = 128, VIS = 256 };

// Runs a stream the way the submission loop does; out: per pass, what its first half waits for.
static int run(const u64 *w, u64 n, unsigned *out)
{
    int passes = 0;
    pass_waits_start();
    for (u64 at = 0; at < n;) {
        u64 kind = w[at] & 0xffff, len = (w[at] >> 16) & 0xffff;
        assert(len && len <= n - at);
        pass_waits_note(kind, len, w + at + 1);
        if (kind == K_PASS) out[passes++] = pass_waits_take(w, at + len, n);
        at += len;
    }
    return passes;
}

#define PASS CMD(K_PASS, 1), CMD(K_DRAW, 1), CMD(K_END_PASS, 1)
#define BAR(flags) CMD(K_BARRIER, 2), (flags)
#define CHECK(...) do { \
    const u64 w[] = { STREAM }; \
    const unsigned want[] = { __VA_ARGS__ }; \
    unsigned got[8] = { 0 }; \
    int n = run(w, sizeof(w) / sizeof(*w), got); \
    assert(n == (int)(sizeof(want) / sizeof(*want))); \
    for (int i = 0; i < n; i++) \
        if (got[i] != want[i]) { fprintf(stderr, "line %d, pass %d: %u, not %u\n", __LINE__, i, got[i], want[i]); return 1; } \
} while (0)

int main(void)
{
    const unsigned both = PW_COMPUTE | PW_RENDER;
    assert(pass_waits_on() == (getenv("ON") != NULL));
    // The first pass of a submission waits for everything, one after it with nothing between for nothing.
#define STREAM PASS, PASS
    CHECK(both, 0);
#undef STREAM
    // Compute work whose result only the pixels read; then one the vertices read, once.
#define STREAM PASS, CMD(K_DISPATCH, 1), BAR(DISPATCH | TO_RENDER | VIS | PW_FRAGMENT_ONLY), PASS, \
    CMD(K_DISPATCH, 1), BAR(DISPATCH | TO_RENDER | VIS), PASS, PASS
    CHECK(both, 0, PW_COMPUTE, 0);
#undef STREAM
    // A target the pixels, then the vertices read.
#define STREAM PASS, BAR(RENDER | TO_RENDER | VIS | PW_FRAGMENT_ONLY), PASS, BAR(RENDER | TO_RENDER | VIS), PASS
    CHECK(both, 0, both);
#undef STREAM
    // A barrier about everything; one from a read to a read by the vertices.
#define STREAM PASS, CMD(K_BARRIER, 1), PASS, BAR(DISPATCH | TO_RENDER | PW_VERTEX_ALL), PASS, BAR(PW_VERTEX_ALL), PASS
    CHECK(both, both, both, both);
#undef STREAM
    // A need stays due over a barrier for the pixels and over compute work.
#define STREAM PASS, BAR(DISPATCH | TO_RENDER), BAR(DISPATCH | TO_RENDER | PW_FRAGMENT_ONLY), CMD(K_DISPATCH, 1), PASS, PASS
    CHECK(both, PW_COMPUTE, 0);
#undef STREAM
    // WinMac's own copies, fills and uploads, and any command not known here.
#define STREAM PASS, CMD(K_COPY, 1), PASS, CMD(K_FILL, 1), PASS, CMD(K_UPLOAD, 1), PASS, CMD(0x7fff, 1), PASS, PASS
    CHECK(both, both, both, both, both, 0);
#undef STREAM
    // A barrier inside a pass holds that pass from its start, not the one after.
#define STREAM PASS, CMD(K_PASS, 1), CMD(K_DRAW, 1), BAR(PW_VERTEX_ALL), CMD(K_DRAW, 1), CMD(K_END_PASS, 1), PASS
    CHECK(both, both, both);
#undef STREAM
#define STREAM PASS, CMD(K_PASS, 1), BAR(RENDER | TO_RENDER | PW_FRAGMENT_ONLY), CMD(K_DRAW, 1), CMD(K_END_PASS, 1), PASS
    CHECK(both, 0, 0);
#undef STREAM
    pass_waits_report(1);
    pass_waits_report(6000000001ull);
    puts("pass-waits: passed");
    return 0;
}
C
} > "$tmp/check.c"
${CC:-cc} -std=gnu11 -Wall -Werror -I"$root/tools/metal/bridge" "$tmp/check.c" -o "$tmp/check"
"$tmp/check"
for off in "" 0 yes; do WINMAC_MTL4_PASS_WAITS=$off "$tmp/check" >/dev/null; done
for on in 1 2; do ON=1 WINMAC_MTL4_PASS_WAITS=$on "$tmp/check" >/dev/null 2>&1; done
# Rust and the bridge must agree on the two flags.
grep -q 'FRAGMENT_ONLY: u64 = 1 << 9;' "$root/crates/winmac-gpu/src/metal/pass_waits.rs"
grep -q 'VERTEX_ALL: u64 = 1 << 10;' "$root/crates/winmac-gpu/src/metal/pass_waits.rs"
grep -q 'PW_FRAGMENT_ONLY (1ull << 9)' "$root/tools/metal/bridge/pass-waits.h"
grep -q 'PW_VERTEX_ALL (1ull << 10)' "$root/tools/metal/bridge/pass-waits.h"
