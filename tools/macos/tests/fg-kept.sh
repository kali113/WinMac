#!/bin/sh
# WINMAC_METALFX_FG_KEEP_FLOW: what the motion search may take over from the made frame before. The presents of a drive in
# random order (made, seeded, none, by the other presenter, another size), as mtl4-fx.h swaps its two pictures: whatever is
# taken over must be what would have been made again. Runs anywhere; no Metal, no Wine, no title files.
set -eu
cd "$(dirname "$0")/../../.."
root=$(mktemp -d "${TMPDIR:-/tmp}/winmac-fg-kept.XXXXXX")
trap 'rm -rf "$root"' EXIT
cat > "$root/kept.c" <<'C'
#include <assert.h>
#include <stdio.h>
#include "tools/metal/bridge/fg-kept.h"
static unsigned long long state = 88172645463325252ull;
static unsigned roll(unsigned n) { state ^= state << 13; state ^= state >> 7; state ^= state << 17; return (unsigned)(state % n); }
int main(void)
{
    int picture[2] = {0, 0}, *cur = &picture[0], *old = &picture[1]; // what each of the two textures shows, by number
    int small[2] = {0, 0}, shown = 0, ready = 0, made = 0, taken = 0;  // the small copies: of which picture
    FGFlowKept kept = {0};
    for (unsigned long long frame = 1; frame < 200000; ++frame) {
        unsigned r = roll(100);
        if (r < 6) { ready = 0; continue; }                        // no frame generation in this present
        if (r < 8) { kept = (FGFlowKept){0}; ready = 0; }          // another size: the small copies are made anew
        if (r < 10) { int *t = cur; cur = old; old = t; *old = ++shown; continue; } // the other presenter
        if (!ready || r < 16) { *old = ++shown; ready = 1; continue; } // a seed
        *cur = ++shown;
        if (r >= 22) {                                              // else MetalFX made it, without a flow
            if (fg_flow_same(&kept, old, frame)) { small[1] = small[0]; ++taken; }
            else small[1] = *old;
            small[0] = *cur;
            kept = (FGFlowKept){cur, frame};
            assert(small[0] == *cur && small[1] == *old);
            ++made;
        }
        int *t = cur; cur = old; old = t;
    }
    assert(taken > made / 2);
    assert(!fg_flow_same(&(FGFlowKept){0}, 0, 1));
    printf("%d of %d older pictures taken over\n", taken, made);
    return 0;
}
C
cc -std=c11 -Wall -Werror -I. "$root/kept.c" -o "$root/kept"
"$root/kept"
# The kernel for one picture counts the newer one exactly as the kernel for two does.
count() { sed -n "/kernel void $1(/,/^    @\"}/p" tools/metal/bridge/fg-settle-source.h | grep -e 'uint r =' -e 'cur.read(p)'; }
[ -n "$(count histo)" ] && [ "$(count histo)" = "$(count histo_new)" ] || { echo "histo and histo_new count differently" >&2; exit 1; }
echo 'Frame generation reuse checks passed'
