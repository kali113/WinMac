#!/bin/sh
# Test which render passes that follow one another count as mergeable (WINMAC_METAL_CPU_TIMES), without a Metal device
# or game files: tools/metal/bridge/pass-merge.h.
set -eu
root="$(cd "$(dirname "$0")/../../.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/winmac-pass-merge.XXXXXX")"
trap 'rm -f "$tmp/check.c" "$tmp/check"; rmdir "$tmp"' EXIT
cat > "$tmp/check.c" <<'C'
#include <assert.h>
#include <stdint.h>
#include <string.h>
typedef uint64_t u64;
#include "pass-merge.h"

int main(void)
{
    // Two colour targets, depth with stencil: a K_PASS's 52 words.
    u64 a[52] = {0}, b[52];
    a[0] = 0x1000; a[5] = 0x2000; a[40] = a[44] = 0x3000;
    a[48] = 1920; a[49] = 1080; a[50] = 1; a[51] = 1;
    // Another texture, level or slice, or another size, samples or layers: other targets. Not so another load or
    // store action or clear value.
    for (int i = 0; i < 52; i++) {
        memcpy(b, a, sizeof b);
        assert(pass_same_targets(b, a));
        b[i] ^= 0x100;
        int place = i < 40 ? i % 5 < 2 : (i < 48 ? i % 4 < 2 : 1);
        assert(pass_same_targets(b, a) == !place);
    }
    // A clear counts where there is a target; load and "don't care" (2) are none, whatever the store action says.
    assert(!pass_clears(a));
    for (int i = 2; i < 48; i += i < 37 ? 5 : (i == 37 ? 5 : 4)) {
        memcpy(b, a, sizeof b);
        b[i] = 1 | 1 << 8;
        assert(pass_clears(b) == (i == 2 || i == 7 || i == 42 || i == 46));
        b[i] = 2;
        assert(!pass_clears(b));
        b[i] = 1 << 8;
        assert(!pass_clears(b));
    }
    return 0;
}
C
cc -std=c11 -O1 -Wall -Wextra -Werror -I"$root/tools/metal/bridge" "$tmp/check.c" -o "$tmp/check"
"$tmp/check"
echo "Pass merge comparison passed"
