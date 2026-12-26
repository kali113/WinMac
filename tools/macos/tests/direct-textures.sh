#!/bin/sh
# Textures that lie on a shared buffer's own bytes (WINMAC_DIRECT_TEXTURES, tools/metal/bridge/direct-textures.h), on
# this Mac's GPU: do the blocks lie where winmac-formats says, both ways; does a texture turned in place through a second
# mapping of the pages show the same texels as an ordinary private one, at every level; do its neighbours' bytes stay;
# can another texture take the same bytes; is a texture safe after its buffer is let go. Takes a few seconds.
set -e
root=$(cd "$(dirname "$0")/../../.." && pwd)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
clang -fobjc-arc -O1 -Wall -Wno-unused-function -framework Foundation -framework Metal "$root/tools/metal/direct-textures/direct.m" -o "$dir/direct"
"$dir/direct"
