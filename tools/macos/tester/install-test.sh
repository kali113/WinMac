#!/bin/bash
# Installs the packed engine into a copy of the folder as the app does, with an empty stand-in for Apple's toolkit:
#   tools/macos/tester/install-test.sh <unpacked folder> <WinMac-test-engine.tar.xz>
# Shows that nothing outside that folder and the test version's own folders is made or changed.
set -euo pipefail
from=$1 engine=$2
tmp=$(cd "$(mktemp -d)" && pwd -P)
trap 'rm -rf "${tmp:?}"' EXIT
fail() { echo "FAIL install-test: $*" >&2; exit 1; }
arch -x86_64 /usr/bin/true 2>/dev/null || { echo "install-test: SKIPPED, no Rosetta 2"; exit 0; }
export HOME=$tmp/home
normal="$HOME/Library/Application Support/WinMac/Saves/7952987A/saves"
mkdir -p "$HOME/Downloads" "$normal" "$HOME/Library/Caches/winmac-macos/target" "$tmp/in/redist/lib/external/D3DMetal.framework" "$tmp/in/redist/lib/wine/x86_64-windows" "$tmp/outer"
echo mine > "$normal/0"
brew=$(brew --prefix)
# What Apple's files are imported for is not called by --version.
mkdir "$tmp/probe"
tar -xf "$engine" -C "$tmp/probe" target/engine
"$brew/opt/llvm/bin/llvm-readobj" --coff-imports "$tmp/probe/target/engine/x86_64-pc-windows-gnullvm/release/winmac.exe" > "$tmp/imports"
for dll in d3d12 dxgi; do
    awk -v want="$dll.dll" 'tolower($0) ~ /^ *name:/ {on = (tolower($2) == want)} on && /^ *Symbol:/ {print $2}' "$tmp/imports" | sort -u |
        awk '{print "__declspec(dllexport) int " $1 "(void) { return -1; }"}' > "$tmp/$dll.c"
    "$brew/bin/x86_64-w64-mingw32-gcc" -shared -w -fno-builtin -o "$tmp/in/redist/lib/wine/x86_64-windows/$dll.dll" "$tmp/$dll.c"
    # Wine only takes a file from its own folder as built in when it says so after the DOS header.
    printf 'Wine builtin DLL\0' | dd of="$tmp/in/redist/lib/wine/x86_64-windows/$dll.dll" bs=1 seek=64 conv=notrunc 2>/dev/null
done
hdiutil create -quiet -srcfolder "$tmp/in" -volname inner "$tmp/outer/Evaluation environment.dmg"
hdiutil create -quiet -srcfolder "$tmp/outer" -volname outer "$HOME/Downloads/Game_Porting_Toolkit_test.dmg"
cp -R "$from" "$tmp/WinMac-Test"
cp "$engine" "$tmp/WinMac-Test/"
sums() { (cd "$HOME" && find . -type f ! -path './Library/Application Support/WinMac Test/*' -exec shasum {} + | sort); }
sums > "$tmp/before"
"$tmp/WinMac-Test/tools/macos/install-engine.sh" > "$tmp/log" 2>&1 || { tail -30 "$tmp/log"; fail "the engine was not installed"; }
grep -q 'is ready' "$tmp/log" || fail "no last line"
[ "$("$tmp/WinMac-Test/tools/macos/saves-folder.sh" path)" = "$HOME/Library/Application Support/WinMac Test/Saves" ] || fail "the saves folder"
[ "$(cat "$HOME/Library/Application Support/WinMac Test/Saves/7952987A/saves/0")" = mine ] || fail "the saves were not copied"
"$tmp/WinMac-Test/target/wine-cx/bin/wineserver" -k 2>/dev/null || true
WINEPREFIX="$tmp/WinMac-Test/target/wineprefix-play" "$tmp/WinMac-Test/target/wine-cx/bin/wineserver" -k 2>/dev/null || true
sums > "$tmp/after"
diff "$tmp/before" "$tmp/after" || fail "something outside the test version's own folders changed"
grep -E 'winmac|WinMac' "$tmp/log" | head -5
echo "PASS install-test"
