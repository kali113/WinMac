#!/bin/sh
# The rules of WINMAC_METAL_BARRIER_CHAINS (tools/metal/bridge/barrier-chains.h). Needs no Mac.
set -eu
root=$(cd "$(dirname "$0")/../../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cat > "$tmp/check.c" <<'C'
#include <assert.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
typedef unsigned long long u64;
#include "barrier-chains.h"

enum { D = 1, B = 2, A = 4, R = 8, VIS = 256 };
#define TO(before, after) ((u64)(before) | (u64)(after) << 4)

int main(void)
{
    assert(barrier_chains_on() == (getenv("ON") != NULL));
    // Written by a dispatch, for the pixels, then for a dispatch: it waits for the first one.
    barrier_chains_reset();
    assert(barrier_chains(TO(D, R) | VIS) == (TO(D, R) | VIS));
    assert(barrier_chains(TO(R, D)) == (TO(R | D, D) | VIS));
    // It does now: no second wait for the same work.
    assert(barrier_chains(TO(R, D)) == TO(R, D));
    // Newer work for the pixels is newer work to wait for.
    assert(barrier_chains(TO(D, R)) == TO(D, R));
    assert(barrier_chains(TO(R, D)) == (TO(R | D, D) | VIS));
    // A plain barrier since did it.
    assert(barrier_chains(TO(D, R)) == TO(D, R));
    assert(barrier_chains(TO(D, D)) == TO(D, D));
    assert(barrier_chains(TO(R, D)) == TO(R, D));
    // Copies are another stage, and do not wait yet.
    assert(barrier_chains(TO(R, B)) == (TO(R | D, B) | VIS));
    // Through two stages.
    barrier_chains_reset();
    assert(barrier_chains(TO(A, R)) == TO(A, R));
    assert(barrier_chains(TO(R, B)) == (TO(R | A, B) | VIS));
    assert(barrier_chains(TO(B, D)) == (TO(B | A, D) | VIS));
    // Passes wait for the encoder's end; barriers of passes only, and a new encoder.
    barrier_chains_reset();
    assert(barrier_chains(TO(D, B)) == TO(D, B));
    assert(barrier_chains(TO(B, R)) == TO(B, R));
    assert(barrier_chains(TO(R, R)) == TO(R, R));
    barrier_chains_reset();
    assert(barrier_chains(TO(R, D)) == TO(R, D));
    // A barrier about everything stays one.
    assert(barrier_chains(0x1ff) == 0x1ff);
    assert(barrier_chains(TO(R, D)) == TO(R, D));
    assert(barrier_chains(0) == 0);
    barrier_chains_report(1);
    barrier_chains_report(6000000001ull);
    puts("barrier-chains: passed");
    return 0;
}
C
${CC:-cc} -std=gnu11 -Wall -Werror -I"$root/tools/metal/bridge" "$tmp/check.c" -o "$tmp/check"
"$tmp/check"
for off in "" 0 yes; do WINMAC_METAL_BARRIER_CHAINS=$off "$tmp/check" >/dev/null; done
for on in 1 2; do ON=1 WINMAC_METAL_BARRIER_CHAINS=$on "$tmp/check" >/dev/null 2>&1; done
