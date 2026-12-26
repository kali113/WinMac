#!/bin/bash
# Builds the graphics crate's tests for Windows with the compiler of the Mac build and runs the memory saver's under the
# Wine of WinMac's release, checked by its checksum. The tests' imports of d3d12 and dxgi get empty stand-ins.
set -uo pipefail
arch -x86_64 /usr/bin/true 2>/dev/null || { echo "SKIPPED: no Rosetta 2 here"; exit 0; }
w=$(cd "$(mktemp -d)" && pwd -P); brew=$(brew --prefix)
curl -fsSL --retry 3 -o "$w/e.tar.xz" https://github.com/sahib453/WinMac/releases/download/v0.1.18/WinMac-engine-v0.1.18.tar.xz || exit 1
echo "2c23fd7ee5374b7949a4ca4fa43c50b088261d6d090acd9c1e3c047a454a043d  $w/e.tar.xz" | shasum -a 256 -c || exit 1
tar -xf "$w/e.tar.xz" -C "$w"; wine=$w/target/wine-cx/bin
rustup target add x86_64-pc-windows-gnullvm
exe=$(cargo test --no-run --locked -p winmac-gpu --lib --target x86_64-pc-windows-gnullvm --message-format=json | python3 -c 'import sys,json
for l in sys.stdin:
    d=json.loads(l) if l.startswith("{") else {}
    if d.get("executable"): print(d["executable"])' | tail -1)
[ -n "$exe" ] || { echo "the tests did not build"; exit 1; }
mkdir "$w/run"; cp "$exe" "$w/run/t.exe"
"$brew/opt/llvm/bin/llvm-readobj" --coff-imports "$w/run/t.exe" > "$w/imports"
for dll in d3d12 dxgi; do
    awk -v want="$dll.dll" 'tolower($0) ~ /^ *name:/ {on = (tolower($2) == want)} on && /^ *Symbol:/ {print $2}' "$w/imports" | sort -u > "$w/n"
    [ -s "$w/n" ] || continue
    awk '{print "__declspec(dllexport) int " $1 "(void) { return -1; }"}' "$w/n" > "$w/s.c"
    "$brew/bin/x86_64-w64-mingw32-gcc" -shared -w -fno-builtin -o "$w/run/$dll.dll" "$w/s.c"
done
export WINEPREFIX=$w/prefix WINEDEBUG=-all WINEDLLOVERRIDES="mscoree,mshtml=;winedbg.exe=d;d3d12,dxgi=n"
limit() { perl -e 'alarm shift; exec @ARGV' "$@"; }
cd "$w/run"; limit 300 "$wine/wine" t.exe --list heap_keep; ok=0; hang=0; bad=0
for i in $(seq 20); do
    limit 60 "$wine/wine" t.exe heap_keep --test-threads=4 > "$w/log" 2>&1; c=$?
    case $c in 0) ok=$((ok + 1)) ;; 142) hang=$((hang + 1)); "$wine/wineserver" -k ;; *) bad=$((bad + 1)); tail -5 "$w/log" ;; esac
done
grep "test result" "$w/log"
echo "heap_keep on this Mac: $ok pass, $hang hang, $bad fail"
echo "::notice::heap_keep on this Mac: $ok pass, $hang hang, $bad fail"
"$wine/wineserver" -k; [ $hang = 0 ] && [ $bad = 0 ]
