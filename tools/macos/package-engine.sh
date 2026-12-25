#!/bin/bash
# Packs the ready-built engine that WinMac.app installs in place of an hour of building (tools/macos/install-engine.sh):
#   tools/macos/package-engine.sh [--from <checkout set up with setup.sh>] [--dmg <Game Porting Toolkit .dmg>] [--sources]
# It holds Wine, winmac.exe, the native shader preparation, the Metal bridges and the progress window, for the version in
# Cargo.toml, as target/engine-assets/WinMac-engine-v<version>.tar.xz with its .sha256. For the maintainer: it needs the
# developer tools setup.sh installs. Upload both files to the release of the same version.
#
# Nothing of Apple's goes in. The .dmg is only read for the list of files it supplies: those are left out, and the
# installer takes them from the player's own copy. Debug data and the paths of this Mac go too, and the packing stops
# when one is left. --sources also copies Wine's source archive beside it, which has to be offered with the binaries
# (LGPL-2.1-or-later); SOURCES.txt in the package says where the rest is.
set -euo pipefail
cd "$(dirname "$0")/../.."
root=$PWD from=$PWD dmg= sources=no
while [ $# -gt 0 ]; do
    case $1 in
        --from) from=$(cd "$2" && pwd); shift 2 ;;
        --dmg) dmg=$2; shift 2 ;;
        --sources) sources=yes; shift ;;
        *) sed -n '2,5p' "$0" >&2; exit 2 ;;
    esac
done
fail() { echo "package-engine: $*" >&2; exit 1; }
version=$(awk -F'"' '/^version = "/ {print $2; exit}' Cargo.toml)
wine=$from/target/wine-cx
[ -x "$wine/bin/wine" ] || fail "no built Wine in $from/target/wine-cx: run setup.sh there first"
[ -n "$dmg" ] || dmg=$(ls -t "$HOME"/Downloads/Game_Porting_Toolkit*.dmg 2>/dev/null | head -1)
[ -f "$dmg" ] || fail "name Apple's Game Porting Toolkit with --dmg"
[ "$(cat "$wine/.winmac-patches" 2>/dev/null)" = "$(tools/macos/build-crossover-wine.sh --stamp)" ] ||
    fail "that Wine was built with other patches than this checkout has: run setup.sh there again"
llvm=$(brew --prefix)/opt/llvm/bin
[ -x "$llvm/llvm-strip" ] || fail "no llvm-strip: brew install llvm"

# 1. WinMac, with the paths of this Mac left out of its messages.
export PATH="$(brew --prefix)/opt/rustup/bin:$PATH"
export DXC_LIB="$wine/lib/external/D3DMetal.framework/Versions/A/Resources/libdxcompiler.dylib"
if [ -z "${WINMAC_HELPER_DXC:-}" ]; then
    export WINMAC_HELPER_DXC="$root/target/dxc-d3dmetal"
    [ -x "$WINMAC_HELPER_DXC" ] || { mkdir -p target; sh tools/macos/dxc-d3dmetal.sh "$WINMAC_HELPER_DXC"; }
fi
export RUSTFLAGS="--remap-path-prefix=$root=/winmac --remap-path-prefix=$HOME/.cargo=/cargo --remap-path-prefix=$(rustc --print sysroot)=/rust"
echo "building WinMac v$version"
cargo build --quiet --release -p winmac --target x86_64-pc-windows-gnullvm --target-dir target/engine-build
cargo build --quiet --release -p winmac --target-dir target/engine-build

# 2. The Metal bridges.
mingw=$(brew --prefix)/bin/x86_64-w64-mingw32-gcc
echo "building the Metal bridges"
fresh() {
    [ -s "$1/arm64-unix/winmac_metal.dylib" ] &&
        [ -z "$(find tools/macos/metal-bridge.sh tools/metal -newer "$1/arm64-unix/winmac_metal.dylib" -type f | head -1)" ]
}
# metal-bridge.sh builds the speaker bridge under its usual name only, so both go where a build from source has them.
fresh target/metal || sh tools/macos/metal-bridge.sh target/metal "$mingw" >/dev/null
fresh target/metal-speaker-trial || sh tools/macos/metal-bridge.sh target/metal-speaker-trial "$mingw" --speaker-trial >/dev/null

mkdir -p target/engine-assets
stage=$(mktemp -d "$root/target/engine-stage.XXXXXX")
outer=$(mktemp -d)
inner=$(mktemp -d)
cleanup() {
    hdiutil detach -quiet "$inner" 2>/dev/null || true
    hdiutil detach -quiet "$outer" 2>/dev/null || true
    rmdir "$inner" "$outer" 2>/dev/null || true
    rm -rf "${stage:?}"
}
trap cleanup EXIT
t=$stage/target
mkdir -p "$t"/engine/release "$t"/engine/x86_64-pc-windows-gnullvm/release "$t"/wine-cx/bin "$t"/wine-cx/lib

# 3. Wine without what only builds programs, and without every file Apple's toolkit supplies.
echo "collecting Wine"
cp "$wine/bin/wine" "$wine/bin/wineserver" "$t/wine-cx/bin/"
cp "$wine/.winmac-patches" "$t/wine-cx/"
cp "$wine"/lib/*.dylib "$t/wine-cx/lib/"
hdiutil attach -quiet -nobrowse -readonly -mountpoint "$outer" "$dmg" || fail "could not open $dmg"
hdiutil attach -quiet -nobrowse -readonly -mountpoint "$inner" "$outer"/Evaluation*.dmg || fail "no evaluation image in $dmg"
[ -d "$inner/redist/lib/external/D3DMetal.framework" ] || fail "$dmg is not the toolkit"
# rsync leaves files out while it copies, so nothing has to be deleted afterwards.
(cd "$inner/redist/lib/wine" && find . \( -type f -o -type l \) | sed 's|^\./|/|') > "$stage/apple-names"
rsync -a --exclude-from="$stage/apple-names" --exclude='aarch64-*' --exclude='*.a' --exclude='wine.unsigned' "$wine/lib/wine/" "$t/wine-cx/lib/wine/"
rsync -a --exclude='man' "$wine/share/" "$t/wine-cx/share/"

cp target/engine-build/x86_64-pc-windows-gnullvm/release/winmac.exe "$t/engine/x86_64-pc-windows-gnullvm/release/"
cp target/engine-build/release/winmac "$t/engine/release/"
for name in metal metal-speaker-trial; do
    rsync -a --exclude='*.dSYM' --exclude='*-test' --exclude='*.tmp*' --exclude='*.h' "target/$name/" "$t/$name/"
done
swiftc -swift-version 5 -O tools/macos/prewarm-window.swift -o "$t/prewarm-window"

# 4. No debug data, no path of this Mac, and libraries that find each other wherever the folder is.
echo "stripping"
find "$t" -type f -print0 | xargs -0 file -N -0 | python3 -c '
import sys
for line in sys.stdin.buffer.read().split(b"\n"):
    path, _, kind = line.partition(b"\0")
    if b"PE32" in kind: sys.stdout.buffer.write(path + b"\0")' |
    xargs -0 -n 20 -P 6 "$llvm/llvm-strip" --strip-debug
for lib in "$t"/wine-cx/lib/*.dylib; do
    install_name_tool -id "@rpath/${lib##*/}" "$lib" 2>/dev/null
    otool -L "$lib" | awk 'NR > 1 {print $1}' | { grep '^/Users/' || true; } | while IFS= read -r ref; do
        install_name_tool -change "$ref" "@loader_path/${ref##*/}" "$lib" 2>/dev/null
    done
done
# The folders Wine was built in are compiled into it, and it needs them: it works out where its libraries are from how
# its bin and lib folders lie to each other. So only the front, this Mac's home folder, is replaced, at the same length.
python3 - "$t" "$HOME" <<'P'
import os, subprocess, sys
top, home = sys.argv[1], sys.argv[2].encode()
stand_in = b'/winmac'.ljust(len(home), b'_')[:len(home)]
for folder, _, files in os.walk(top):
    for name in files:
        path = os.path.join(folder, name)
        if os.path.islink(path):
            continue
        mach = open(path, 'rb').read(4) in (b'\xcf\xfa\xed\xfe', b'\xca\xfe\xba\xbe')
        if mach:
            subprocess.run(['strip', '-S', path], stderr=subprocess.DEVNULL)
        data = open(path, 'rb').read()
        new = data.replace(home, stand_in)
        if new != data:
            mode = os.stat(path).st_mode
            with open(path, 'wb') as f:
                f.write(new)
            os.chmod(path, mode)
        if mach:
            subprocess.run(['codesign', '-f', '-s', '-', path], check=True, stderr=subprocess.DEVNULL)
P
left=$(grep -rlaF "$HOME" "$t" || true)
[ -z "$left" ] || fail "paths of this Mac are left in: $left"

# 5. Nothing of Apple's, by content as well as by name.
(cd "$inner/redist/lib" && find . -type f -exec shasum -a 256 {} +) | cut -c1-64 | sort -u > "$stage/apple"
(cd "$t" && find . -type f -exec shasum -a 256 {} +) | cut -c1-64 | sort -u > "$stage/ours"
[ -z "$(comm -12 "$stage/apple" "$stage/ours")" ] || fail "a file of Apple's toolkit is in the package"
[ -z "$(find "$t" -iname '*D3DMetal*' -o -iname '*metalirconverter*' -o -iname 'libdxcompiler*')" ] || fail "a file of Apple's is in the package"

# 6. What it is, and where its sources are.
commit=$(git rev-parse HEAD)
crossover=${CROSSOVER_VERSION:-26.3.0}
cat > "$t/engine/SOURCES.txt" <<T
WinMac engine v$version, built from commit $commit of https://github.com/sahib453/WinMac (GPL-3.0-or-later).

Wine (LGPL-2.1-or-later) in target/wine-cx is CodeWeavers' CrossOver Wine $crossover:
  https://media.codeweavers.com/pub/crossover/source/crossover-sources-$crossover.tar.gz
with the patches in tools/macos/patches of that commit, built by tools/macos/build-crossover-wine.sh. The same source
archive is attached to the release. FreeType, GnuTLS, Nettle, GMP and SDL2 beside it are built by
tools/macos/build-deps.sh, which names their sources. You may replace any of them: each is a library of its own.

Apple's Game Porting Toolkit is not in this package. tools/macos/install-engine.sh takes its files from your own copy.
T
[ ! -f "$from/target/crossover/sources/wine/COPYING.LIB" ] || cp "$from/target/crossover/sources/wine/COPYING.LIB" "$t/engine/WINE-LICENSE.txt"
cp LICENSE "$t/engine/LICENSE.txt"
printf '{"version": "%s", "commit": "%s", "format": 1}\n' "$version" "$commit" > "$t/engine/engine.json"

name=WinMac-engine-v$version.tar.xz
echo "packing"
tar -C "$stage" --no-mac-metadata --uid 0 --gid 0 --uname root --gname wheel -cJf "target/engine-assets/$name" --options xz:compression-level=6,xz:threads=0 target
(cd target/engine-assets && shasum -a 256 "$name" > "$name.sha256")
if [ $sources = yes ]; then
    cp -c "$from"/target/crossover/crossover-sources-*.tar.gz target/engine-assets/ || fail "Wine's source archive is missing"
fi
du -sh "$t" | awk '{print "unpacked: " $1}'
ls -lh target/engine-assets | awk 'NR > 1 {print $5, $9}'
