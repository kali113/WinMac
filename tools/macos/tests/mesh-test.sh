#!/bin/bash
# What tools/macos/mesh-test.sh makes of the tests' output, and that it gives them all they need. No Mac, Wine or GPU:
# the builds, the test runner and the Mac's own commands are stand-ins.
set -euo pipefail
cd "$(dirname "$0")/../../.."
root=$(cd "$(mktemp -d)" && pwd -P)
trap 'rm -rf "$root"' EXIT
apple="$root/target/wine-cx/lib/external/D3DMetal.framework/Versions/A/Resources"
mkdir -p "$root/tools/macos" "$root/tools/metal/bridge" "$root/bin" "$root/brew/bin" "$apple" "$root/target/wine-cx/bin"
cp tools/macos/mesh-test.sh "$root/tools/macos/"
echo h > "$root/tools/metal/bridge/a.h"
touch "$apple/libmetalirconverter.dylib" "$apple/libdxcompiler.dylib"
stub() { cat > "$1"; chmod +x "$1"; }
stub "$root/bin/uname" <<< 'echo Darwin'
stub "$root/bin/sw_vers" <<< 'echo 26.4'
stub "$root/bin/sysctl" <<< 'echo "${CHIP:-Apple M1 Pro}"'
stub "$root/bin/brew" <<< "echo $root/brew"
stub "$root/brew/bin/x86_64-w64-mingw32-gcc" <<< 'exit 0'
stub "$root/target/wine-cx/bin/wine" <<< 'exit 0'
stub "$root/tools/macos/dxc-d3dmetal.sh" <<< 'echo dxc >> built; echo > "$1"; chmod +x "$1"'
stub "$root/tools/macos/metal-bridge.sh" <<'STUB'
echo bridge >> built
mkdir -p "$1/x86_64-unix" "$1/x86_64-windows"; echo > "$1/x86_64-unix/winmac_metal.so"; echo > "$1/x86_64-windows/winmac_metal.dll"
STUB
stub "$root/tools/macos/test-wine.sh" <<'STUB'
#!/bin/bash
for f in "$WINMAC_HELPER_DXC" "$DXC_LIB" "$WINMAC_MSC_LIB" "$WINE" "$WINEDLLPATH/x86_64-unix/winmac_metal.so"; do [ -f "$f" ] || exit 9; done
[[ $WINMAC_METAL_DLL == 'Z:\'*'\target\metal\x86_64-windows\winmac_metal.dll' ]] || exit 9
case "$SAY $*" in
    build*) echo 'error: could not compile'; exit 101 ;;
    skip*) echo 'test metal::tests::x ... SKIPPED x: no Metal bridge'; echo 'test result: ok. 1 passed; 0 failed' ;;
    none*) echo 'test result: ok. 0 passed; 0 failed; 9 filtered out' ;;
    differ*same_from*) printf "thread 'x' panicked at tests.rs:1153:9:\npixels of the first pass\n"; echo 'test result: FAILED. 0 passed; 1 failed'; exit 101 ;;
    *same_from*) echo 'test result: ok. 1 passed; 0 failed' ;;
    *cost*--ignored*) printf 'test x ... 20000 meshes of 32 vertices: by the mesh program 2ms, from memory 1ms\r\n'; echo 'test result: ok. 1 passed' ;;
esac
STUB
run() { (cd / && PATH="$root/bin:$PATH" WINE= WINEDLLPATH= SAY="$1" sh "$root/tools/macos/mesh-test.sh" 2>&1); }

out=$(run good)
[[ $out == *'Apple M1 Pro, macOS 26.4'*'picture: the same both ways'*'1: 20000 meshes'*'2: 20000'*'3: 20000 meshes of 32 vertices: by the mesh program 2ms, from memory 1ms'* ]]
[[ $out != *'only an M1 or M2'* && $out != *$'\r'* ]]
[[ $(tr '\n' ' ' < "$root/built") == 'dxc bridge ' ]]
run good > /dev/null; [[ $(wc -l < "$root/built") -eq 2 ]]      # what is there and new enough is left alone
touch -t 203001010000 "$root/tools/metal/bridge/a.h"
run good > /dev/null; [[ $(tail -n 1 "$root/built") == bridge ]]
[[ $(CHIP='Apple M4' run good) == *'only an M1 or M2'* ]]
[[ $(run differ) == *'picture: the test FAILED: pixels of the first pass'*'1: 20000 meshes'* ]]
# No answer is never taken for a good one.
if out=$(run skip); then exit 1; fi; [[ $out == *'did not run: SKIPPED x: no Metal bridge'* ]]
if out=$(run none); then exit 1; fi; [[ $out == *'not in the build'* ]]
if out=$(run build); then exit 1; fi; [[ $out == *'did not build'* ]]
rm "$apple/libdxcompiler.dylib"
if out=$(run good); then exit 1; fi; [[ $out == *'run ./setup.sh first'* ]]
echo 'Mesh test script tests passed'
