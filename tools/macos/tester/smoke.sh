#!/bin/bash
# Starts the packed engine once, on a Mac without Apple's Game Porting Toolkit:
#   tools/macos/tester/smoke.sh <WinMac-test-engine.tar.xz>
# winmac.exe names Apple's d3d12.dll and dxgi.dll among its imports. Empty stand-ins take their place here, so this shows
# that Wine, winmac.exe and the native half start and are this build. It draws nothing and plays nothing.
set -euo pipefail
archive=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
arch -x86_64 /usr/bin/true 2>/dev/null || { echo "smoke: SKIPPED, this Mac has no Rosetta 2"; exit 0; }
work=$(cd "$(mktemp -d)" && pwd -P)
wine=$work/target/wine-cx/bin
export WINEPREFIX=$work/prefix WINEDEBUG=-all WINEDLLOVERRIDES="mscoree,mshtml=;winedbg.exe=d;d3d12,dxgi=n"
trap '"$wine/wineserver" -k 2>/dev/null || true; rm -rf "${work:?}"' EXIT
tar -xf "$archive" -C "$work"
exe=$work/target/engine/x86_64-pc-windows-gnullvm/release/winmac.exe
brew=$(brew --prefix)
"$brew/opt/llvm/bin/llvm-readobj" --coff-imports "$exe" > "$work/imports"
for dll in d3d12 dxgi; do
    awk -v want="$dll.dll" 'tolower($0) ~ /^ *name:/ {on = (tolower($2) == want)} on && /^ *Symbol:/ {print $2}' "$work/imports" | sort -u > "$work/$dll.names"
    [ -s "$work/$dll.names" ] || { echo "smoke: no imports of $dll.dll found" >&2; exit 1; }
    awk '{print "__declspec(dllexport) int " $1 "(void) { return -1; }"}' "$work/$dll.names" > "$work/$dll.c"
    "$brew/bin/x86_64-w64-mingw32-gcc" -shared -w -fno-builtin -o "$(dirname "$exe")/$dll.dll" "$work/$dll.c"
done
echo "== the native half";  "$work/target/engine/release/winmac" --version
echo "== under Wine"
limit() { perl -e 'alarm shift; exec @ARGV' "$@"; }
limit 300 "$wine/wine" "$exe" --version | tee "$work/said"
grep -q "$(plutil -extract version raw -o - "$work/target/engine/engine.json")" "$work/said" || { echo "smoke: winmac.exe did not say its version" >&2; exit 1; }
echo "smoke: PASS"
