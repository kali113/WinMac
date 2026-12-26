#!/bin/sh
# The copies between depth textures and their writable twins on this Mac's GPU, as a Metal 3 submission makes them: one
# by one, and as groups (WINMAC_METAL_TWIN_JOIN=1). The code is the bridge's own, cut out of
# tools/macos/metal-bridge.sh; every texel of every slice and level is compared. Then a pass that does not load its
# targets (what WINMAC_METAL_DISCARD_LOADS makes) and draws into all of them, texel by texel too. Metal's validation is
# on, and stops the test at a mistake. Takes a few seconds.
set -eu
root="$(cd "$(dirname "$0")/../../.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/winmac-twin-metal.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
bridge="$root/tools/macos/metal-bridge.sh"
sed -n '/^static const char \*SYNC_DEPTH_SOURCE =/,/;$/p
        /^static id<MTLComputePipelineState> sync_depth_pipeline(/,/^}/p
        /^static id<MTLBuffer> sync_depth_scratch_buf(/,/^}/p' "$bridge" > "$tmp/bridge-programs.h"
sed -n '/^            case K_SYNC_DEPTH: {/,/^            }/p' "$bridge" > "$tmp/bridge-case.h"
grep -q 'TWIN_JOIN_M3()' "$tmp/bridge-case.h"
clang -fobjc-arc -O1 -Wall -Wno-unused-function -Wno-unused-variable -Wno-deprecated-declarations \
    -I "$tmp" -I "$root/tools/metal/bridge" -framework Foundation -framework Metal \
    "$root/tools/metal/twin-join/run.m" -o "$tmp/run"
export MTL_DEBUG_LAYER=1
env -u WINMAC_METAL_TWIN_JOIN "$tmp/run"
WINMAC_METAL_TWIN_JOIN=1 "$tmp/run"
