#!/bin/sh
# Which render passes WINMAC_METAL_TILE16 gives 16x16 tiles, and that both command paths ask. Runs anywhere with a C compiler.
set -eu
root="$(cd "$(dirname "$0")/../../.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/winmac-small-tiles.XXXXXX")"
trap 'rm -f "$tmp/check.c" "$tmp/check"; rmdir "$tmp"' EXIT

cat > "$tmp/check.c" <<'C'
#undef NDEBUG
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include "small-tiles.h"
int main(int argc, char **argv)
{
    (void)argv;
    assert(small_tiles_max(NULL) == 0 && small_tiles_max("") == 0 && small_tiles_max("0") == 0);
    assert(small_tiles_max("on") == 0 && small_tiles_max("-4") == 0 && small_tiles_max("1x") == 0);
    assert(small_tiles_max("1") == 65536 && small_tiles_max("8160") == 8160);
    int on = argc > 1;
    // The grids and small steps, up to 65,536 pixels.
    assert(small_tiles(36, 23) == on && small_tiles(120, 68) == on && small_tiles(240, 136) == on && small_tiles(256, 256) == on);
    assert(!small_tiles(257, 256) && !small_tiles(640, 360) && !small_tiles(1920, 1080));
    assert(!small_tiles(0, 0) && !small_tiles(0, 68) && !small_tiles(16384, 16384) && !small_tiles(~0ull, ~0ull));
    return 0;
}
C
"${CC:-cc}" -Wall -Werror -I"$root/tools/metal/bridge" "$tmp/check.c" -o "$tmp/check"
env -u WINMAC_METAL_TILE16 "$tmp/check"
WINMAC_METAL_TILE16=0 "$tmp/check"
WINMAC_METAL_TILE16=1 "$tmp/check" on 2>/dev/null
for file in tools/macos/metal-bridge.sh tools/metal/bridge/mtl4-cmd-submit.h; do
    grep -q 'if (small_tiles(o\[48\], o\[49\])) pass.tileWidth = pass.tileHeight = 16;' "$root/$file" || { echo "$file does not ask small_tiles" >&2; exit 1; }
done
echo "small tiles: ok"
