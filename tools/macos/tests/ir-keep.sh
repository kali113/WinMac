#!/bin/sh
# The converted programs kept in memory (tools/metal/bridge/ir-keep.h): all of them unless WINMAC_METAL_IR_KEEP names
# how many, and then the last used and those with no file. No GPU.
set -eu
cd "$(dirname "$0")/../../.."
tmp=$(mktemp -d "${TMPDIR:-/tmp}/winmac-ir-keep.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
/usr/bin/clang -mmacosx-version-min=15.0 -O2 -fobjc-arc -Wall -Werror -framework Foundation -iquote tools/metal/bridge \
    tools/metal/bridge/test-ir-keep.m -o "$tmp/test"
mkdir "$tmp/all" "$tmp/some"
env -u WINMAC_METAL_IR_KEEP "$tmp/test" "$tmp/all"
WINMAC_METAL_IR_KEEP=16 "$tmp/test" "$tmp/some"
