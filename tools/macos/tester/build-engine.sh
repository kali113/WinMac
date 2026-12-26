#!/bin/bash
# Packs the ready-built engine of the test version, on a Mac without Apple's Game Porting Toolkit:
#   tools/macos/tester/build-engine.sh <folder to write to>
# package-engine.sh does the same for WinMac's own releases, from a Wine built by setup.sh. Here Wine is the one that
# WinMac's release already holds, checked by its checksum, so that a run with every switch off is as close to a normal
# WinMac as it can be. Built here from this commit: winmac.exe, the native shader preparation, the Metal bridges, the
# progress window and Wine's sound driver, whose patch is the only one that the tests add.
# Nothing of Apple's is in it, and nothing of Apple's is on the Mac that builds it.
set -euo pipefail
out=${1:?the folder to write to}
mkdir -p "$out"
out=$(cd "$out" && pwd)
cd "$(dirname "$0")/../../.."
root=$PWD
fail() { echo "build-engine: $*" >&2; exit 1; }
version=$(awk -F'"' '/^version = "/ {print $2; exit}' Cargo.toml)

# The release that Wine comes from.
base=0.1.18
base_commit=62e2c02fb9830cd98b2443c3f3a3ed62775a48ef
base_sum=2c23fd7ee5374b7949a4ca4fa43c50b088261d6d090acd9c1e3c047a454a043d
[ "$version" = "$base" ] || fail "this is v$version and Wine is taken from v$base: name the newer release here"

brew=$(brew --prefix)
llvm=$brew/opt/llvm/bin
mingw=$brew/bin/x86_64-w64-mingw32-gcc
[ -x "$llvm/llvm-strip" ] && [ -x "$mingw" ] || fail "brew install llvm lld mingw-w64 bison flex first"
[ -d "$brew/opt/rustup/bin" ] && export PATH="$brew/opt/rustup/bin:$PATH"
stage=$(mktemp -d "${TMPDIR:-/tmp}/winmac-engine.XXXXXX")
trap 'rm -rf "${stage:?}"' EXIT

echo "== Wine of WinMac v$base"
curl -fsSL --retry 3 -o "$stage/base.tar.xz" "https://github.com/sahib453/WinMac/releases/download/v$base/WinMac-engine-v$base.tar.xz"
echo "$base_sum  $stage/base.tar.xz" | shasum -a 256 -c --quiet || fail "the engine of v$base is not the known one"
mkdir "$stage/base"
tar -xf "$stage/base.tar.xz" -C "$stage/base"
t=$stage/target
mkdir -p "$t/engine/release" "$t/engine/x86_64-pc-windows-gnullvm/release"
mv "$stage/base/target/wine-cx" "$t/wine-cx"
mv "$stage/base/target/engine/WINE-LICENSE.txt" "$t/engine/"

stamp=$(tools/macos/build-crossover-wine.sh --stamp)
driver="Wine's sound driver is the release's too."
if [ "$(cat "$t/wine-cx/.winmac-patches")" != "$stamp" ]; then
    # Everything that the patches change beyond the release's has to be in the one file that is built again.
    git cat-file -e "$base_commit" 2>/dev/null || fail "the commit of v$base is not in this checkout: fetch the whole history"
    changed=$(git diff --name-only "$base_commit" HEAD -- tools/macos/patches)
    other=$(for p in $changed; do [ -f "$p" ] || { echo "$p is gone"; continue; }; awk '/^\+\+\+ / {sub(/^b\//, "", $2); print $2}' "$p"; done |
        grep -v -x 'dlls/winecoreaudio.drv/coreaudio.c' || true)
    [ -z "$other" ] || fail "the patches change more than the sound driver, so Wine has to be built whole: $other"
    echo "== Wine's sound driver"
    zsh tools/macos/tester/sound-driver.sh "$stage/wine" "$stage/winecoreaudio.so"
    so=$t/wine-cx/lib/wine/x86_64-unix/winecoreaudio.so
    names() { nm -gU "$1" | awk '{print $NF}' | sort; }
    [ "$(names "$so")" = "$(names "$stage/winecoreaudio.so")" ] || fail "the new sound driver offers other functions than the old one"
    install -m 755 "$stage/winecoreaudio.so" "$so"
    echo "$stamp" > "$t/wine-cx/.winmac-patches"
    driver="lib/wine/x86_64-unix/winecoreaudio.so is built from the same source with the patches of this commit
(tools/macos/tester/sound-driver.sh)."
fi

echo "== WinMac"
export RUSTFLAGS="--remap-path-prefix=$root=/winmac --remap-path-prefix=$HOME/.cargo=/cargo --remap-path-prefix=$(rustc --print sysroot)=/rust"
cargo build --quiet --release --locked -p winmac --target x86_64-pc-windows-gnullvm --target-dir target/engine-build
cargo build --quiet --release --locked -p winmac --target-dir target/engine-build
cp target/engine-build/x86_64-pc-windows-gnullvm/release/winmac.exe "$t/engine/x86_64-pc-windows-gnullvm/release/"
cp target/engine-build/release/winmac "$t/engine/release/"

echo "== Metal bridges"
sh tools/macos/metal-bridge.sh target/metal "$mingw" > "$stage/bridge.log" 2>&1 || { tail -40 "$stage/bridge.log"; fail "the Metal bridge"; }
sh tools/macos/metal-bridge.sh target/metal-speaker-trial "$mingw" --speaker-trial > "$stage/bridge.log" 2>&1 || { tail -40 "$stage/bridge.log"; fail "the speaker bridge"; }
for name in metal metal-speaker-trial; do
    rsync -a --exclude='*.dSYM' --exclude='*-test' --exclude='*.tmp*' --exclude='*.h' "target/$name/" "$t/$name/"
done
swiftc -swift-version 5 -target arm64-apple-macosx15.0 -O tools/macos/prewarm-window.swift -o "$t/prewarm-window"

echo "== strip and sign"
find "$t/engine" "$t/metal" "$t/metal-speaker-trial" "$t/prewarm-window" "$t/wine-cx/lib/wine/x86_64-unix/winecoreaudio.so" -type f -print0 |
    while IFS= read -r -d '' f; do
        case "$(file -b "$f")" in
            PE32*) "$llvm/llvm-strip" --strip-debug "$f" ;;
            Mach-O*) strip -S "$f" 2>/dev/null; codesign -f -s - "$f" 2>/dev/null ;;
        esac
    done
left=$(grep -rlaF "$HOME/" "$t" || true)
[ -z "$left" ] || echo "note: the build machine's folder is named in: $left"
[ -z "$(find "$t" -iname '*D3DMetal*' -o -iname '*metalirconverter*' -o -iname 'libdxcompiler*')" ] || fail "a file of Apple's is in the package"

commit=$(git rev-parse HEAD)
cat > "$t/engine/SOURCES.txt" <<T
Engine of Petre's WinMac test version, built from commit $commit of https://github.com/kali113/WinMac
(GPL-3.0-or-later). It is a changed version of WinMac v$base by sahib453 and is not a release of theirs. The whole
source of this commit is in the folder that this file came in.

Wine (LGPL-2.1-or-later) in target/wine-cx is the one of WinMac v$base: CodeWeavers' CrossOver Wine 26.3.0,
  https://media.codeweavers.com/pub/crossover/source/crossover-sources-26.3.0.tar.gz
with the patches in tools/macos/patches of commit $base_commit.
$driver
The same source archive is attached to the download page of this version. FreeType, GnuTLS, Nettle, GMP and SDL2 beside
it are built by tools/macos/build-deps.sh, which names their sources. You may replace any of them: each is a library of
its own.

Apple's Game Porting Toolkit is not in this package. tools/macos/install-engine.sh takes its files from your own copy.
T
cp LICENSE "$t/engine/LICENSE.txt"
python3 tools/macos/tester/crate-licenses.py > "$t/engine/RUST-LICENSES.txt"
printf '{"version": "%s", "commit": "%s", "format": 1}\n' "$version" "$commit" > "$t/engine/engine.json"

echo "== pack"
name=WinMac-test-engine.tar.xz
tar -C "$stage" --no-mac-metadata --uid 0 --gid 0 --uname root --gname wheel -cJf "$out/$name" --options xz:compression-level=6,xz:threads=0 target
(cd "$out" && shasum -a 256 "$name" > "$name.sha256")
ls -lh "$out"
