#!/bin/sh
# For an M1 or M2: is a mesh program faster as compute work with a plain draw after it? No game is needed.
#   sh tools/macos/mesh-test.sh
# Run ./setup.sh first and quit the title: the GPU is timed. The first run builds the tests, which takes a while.
# It runs two tests of crates/winmac-gpu/src/metal/tests.rs with all they need (the bridge, Apple's shader converter and
# D3DMetal's DXC, each from what setup.sh installed), once for the picture and three times for the cost, and prints the
# answer between two lines. Everything the tests said is in bench-logs/mesh-test.log.
set -eu
cd "$(dirname "$0")/../.."
ROOT="$PWD"
stop() { echo "mesh-test: $*" >&2; exit 1; }
[ "$(uname)" = Darwin ] || stop "this needs a Mac"
[ "${WINMAC_WINE_ARM64:-0}" != 1 ] || stop "this runs with Rosetta's Wine only: leave out WINMAC_WINE_ARM64=1"

if [ -z "${WINE:-}" ]; then
    WINE="$ROOT/target/wine-cx/bin/wine"
    [ -x "$WINE" ] || WINE="$HOME/Library/Caches/winmac-macos/target/wine-cx/bin/wine"
fi
[ -x "$WINE" ] || stop "no Wine at $WINE: run ./setup.sh first"
export WINE
apple="$(cd "$(dirname "$WINE")/.." && pwd)/lib/external/D3DMetal.framework/Versions/A/Resources"
export WINMAC_MSC_LIB="${WINMAC_MSC_LIB:-$apple/libmetalirconverter.dylib}"
export DXC_LIB="${DXC_LIB:-$apple/libdxcompiler.dylib}"
for lib in "$WINMAC_MSC_LIB" "$DXC_LIB"; do
    [ -f "$lib" ] || stop "$lib is missing: run ./setup.sh first"
done

# Both are kept under target/, as winmac.sh and setup.sh keep them, and built again when their source is newer.
if [ -z "${WINMAC_HELPER_DXC:-}" ]; then
    WINMAC_HELPER_DXC="$ROOT/target/dxc-d3dmetal"
    if [ ! -x "$WINMAC_HELPER_DXC" ] || [ tools/macos/dxc-d3dmetal.sh -nt "$WINMAC_HELPER_DXC" ]; then
        sh tools/macos/dxc-d3dmetal.sh "$WINMAC_HELPER_DXC"
    fi
fi
export WINMAC_HELPER_DXC
bridge="$ROOT/target/metal"
so="$bridge/x86_64-unix/winmac_metal.so"
dll="$bridge/x86_64-windows/winmac_metal.dll"
stale=
[ -s "$so" ] && [ -s "$dll" ] || stale=1
for source in tools/macos/metal-bridge.sh tools/metal/bridge/*; do
    if [ "$source" -nt "$so" ] || [ "$source" -nt "$dll" ]; then stale=1; fi
done
if [ -n "$stale" ]; then
    echo "mesh-test: building the Metal bridge"
    cc="$(brew --prefix 2> /dev/null || echo /opt/homebrew)/bin/x86_64-w64-mingw32-gcc"
    [ -x "$cc" ] || stop "no $cc: brew install mingw-w64"
    sh tools/macos/metal-bridge.sh target/metal "$cc"
fi
WINMAC_METAL_DLL="Z:$(printf '%s' "$dll" | tr '/' '\\')"
export WINMAC_METAL_DLL WINEDLLPATH="$bridge${WINEDLLPATH:+:$WINEDLLPATH}"

mkdir -p bench-logs
log="$ROOT/bench-logs/mesh-test.log"
: > "$log"
# A test that could not start its work passes too, and says SKIPPED: only "1 passed" without that is an answer.
run() {
    printf '\n== %s\n' "$*" >> "$log"
    said="$(tools/macos/test-wine.sh -p winmac-gpu --lib -- "$@" --nocapture --test-threads=1 2>&1)" && ended=0 || ended=$?
    printf '%s\n' "$said" >> "$log"
    why="$(printf '%s\n' "$said" | sed -n 's/^.*\(SKIPPED .*\)$/\1/p' | head -n 1)"
    [ -z "$why" ] || stop "the test did not run: $why"
}
echo "mesh-test: building and running the picture test"
run meshes_draw_the_same_from_memory
if [ "$ended" = 0 ]; then
    case "$said" in
        *"1 passed"*) picture="the same both ways" ;;
        *) stop "the picture test was not in the build; see $log" ;;
    esac
else
    # A failed build has no line of the test's own.
    case "$said" in
        *"0 passed; 1 failed"*) ;;
        *) printf '%s\n' "$said" | tail -n 20 >&2; stop "the tests did not build or start; see $log" ;;
    esac
    picture="the test FAILED: $(printf '%s\n' "$said" | grep -m 1 -A 1 'panicked at' | tail -n 1 | tr -d '\r')"
fi
echo "mesh-test: timing it, three times"
times=
for n in 1 2 3; do
    run mesh_from_memory_cost --ignored
    line="$(printf '%s\n' "$said" | grep -o '[0-9][0-9]* meshes of .*' | head -n 1 | tr -d '\r')"
    [ -n "$line" ] || line="no time (see $log)"
    times="$times
$n: $line"
done
chip="$(sysctl -n machdep.cpu.brand_string)"
echo
echo "---- mesh test: send the lines from here ----"
echo "$chip, macOS $(sw_vers -productVersion)"
echo "picture: $picture$times"
echo "---- to here ----"
case "$chip" in
    *M1*|*M2*) ;;
    *) echo "mesh-test: only an M1 or M2 answers the question; this chip runs mesh programs itself" ;;
esac
