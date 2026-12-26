#!/bin/sh
# The raster state's setters by what changed (tools/metal/bridge/raster-diff.h). Plain C: runs without Metal.
set -eu
root=$(cd "$(dirname "$0")/../../.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/winmac-raster.XXXXXX")
trap 'rm -f "$work/check"; rmdir "$work"' EXIT
${CC:-cc} -O1 -Wall -Wextra -Werror -iquote "$root/tools/metal/bridge" -x c - -o "$work/check" <<'C'
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
typedef uint64_t u64;
#include "raster-diff.h"

int main(int argc, char **argv)
{
    (void)argv;
    int diff = argc > 1;
    assert(raster_diff_on() == diff);
    const unsigned of_word[7] = { RASTER_CULL, RASTER_WINDING, RASTER_FILL, RASTER_BIAS, RASTER_BIAS, RASTER_BIAS, RASTER_CLIP };
    u64 now[7];
    for (int i = 0; i < 7; i++) now[i] = 100 + (u64)i;
    for (unsigned words = 0; words < 128; words++) {
        u64 next[7];
        unsigned want = 0;
        for (int i = 0; i < 7; i++) {
            int change = words >> i & 1;
            // Also a change in a word's upper half alone.
            next[i] = now[i] ^ (change ? (i & 1 ? 1ull << 40 : 1ull) : 0);
            if (change) want |= of_word[i];
        }
        assert(raster_changed(1, now, next) == want);
        assert(raster_changed(0, now, next) == RASTER_ALL);
        assert(raster_to_set(1, now, next) == (diff ? want : want ? RASTER_ALL : 0));
        assert(raster_to_set(0, now, next) == RASTER_ALL);
    }
    puts(diff ? "raster-diff: on ok" : "raster-diff: off ok");
}
C
env -u WINMAC_METAL_RASTER_DIFF "$work/check"
WINMAC_METAL_RASTER_DIFF=0 "$work/check"
WINMAC_METAL_RASTER_DIFF=1 "$work/check" on
