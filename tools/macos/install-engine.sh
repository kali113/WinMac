#!/bin/bash
# Installs the ready-built engine: Wine, WinMac and the Metal bridges, in a few minutes and without developer tools.
#   tools/macos/install-engine.sh [--archive <WinMac-engine-v….tar.xz>] [--dmg <Game Porting Toolkit .dmg>] [--replace]
# WinMac.app runs this from Setup. Without --archive it downloads the engine of this version from the release on GitHub
# and checks it against the release's checksum. Apple's files come from the .dmg you downloaded yourself.
# Everything is unpacked beside the old engine and changes places at the end, so a run that stops changes nothing.
# A Wine that setup.sh built here is only replaced with --replace, and is kept as target/built-from-source.
# STEP and PROGRESS lines are for the app. setup.sh builds the same from source, and needs an hour.
set -euo pipefail
cd "$(dirname "$0")/../.."
root=$PWD archive= dmg=${GPTK_DMG:-} replace=no
while [ $# -gt 0 ]; do
    case $1 in
        --archive) archive=$2; shift 2 ;;
        --dmg) dmg=$2; shift 2 ;;
        --replace) replace=yes; shift ;;
        *) sed -n '2,4p' "$0" >&2; exit 2 ;;
    esac
done
fail() { echo "error: $*" >&2; exit 1; }
step() { echo "STEP $1 5 $2"; }
version=$(awk -F'"' '/^version = "/ {print $2; exit}' Cargo.toml)

step 1 "Checking this Mac"
[ "$(uname -m)" = arm64 ] || fail "WinMac needs a Mac with Apple Silicon."
[ "$(sw_vers -productVersion | cut -d. -f1)" -ge 15 ] || fail "WinMac needs macOS 15 or newer."
arch -x86_64 /usr/bin/true 2>/dev/null || fail "Rosetta 2 is missing. Install it with: softwareupdate --install-rosetta"
! pgrep -f 'winmac[.]exe run' >/dev/null || fail "Quit the game first."
free=$(df -Pk "$root" | awk 'NR == 2 {print int($4 / 1048576)}')
[ "$free" -ge 4 ] || fail "The engine needs 4 GB of free space, and this disk has $free GB."
if [ -z "$dmg" ]; then dmg=$(ls -t "$HOME"/Downloads/Game_Porting_Toolkit*.dmg 2>/dev/null | head -1 || true); fi
[ -f "$dmg" ] || fail "Download Apple's Game Porting Toolkit first, and leave the .dmg in your Downloads folder."
[ ! -L target ] || fail "target is a link here: build with setup.sh instead."
mkdir -p target
if [ -e target/wine-cx ] && [ ! -f target/engine/engine.json ] && [ $replace = no ]; then
    fail "This folder has an engine that was built from source. Add --replace to use the ready-built one instead; the old one is kept."
fi

work=$(mktemp -d "$root/target/engine-new.XXXXXX")
outer=$(mktemp -d)
inner=$(mktemp -d)
cleanup() {
    hdiutil detach -quiet "$inner" 2>/dev/null || true
    hdiutil detach -quiet "$outer" 2>/dev/null || true
    rmdir "$inner" "$outer" 2>/dev/null || true
    rm -rf "${work:?}"
}
trap cleanup EXIT

step 2 "Checking the engine"
# The test version brings its engine along and downloads nothing.
if [ -z "$archive" ] && [ -z "${WINMAC_ENGINE_URL:-}" ]; then
    archive=$root/WinMac-test-engine.tar.xz
    [ -f "$archive" ] || fail "WinMac-test-engine.tar.xz is missing from this folder. Unpack the whole download again."
fi
if [ -z "$archive" ]; then
    name=WinMac-engine-v$version.tar.xz
    base=${WINMAC_ENGINE_URL:-https://github.com/sahib453/WinMac/releases/download/v$version}
    cache="$HOME/Library/Caches/WinMac Test"
    archive=$cache/$name
    mkdir -p "$cache"
    want=$(curl -fsSL --retry 3 "$base/$name.sha256" | cut -c1-64) ||
        fail "The ready-built engine of v$version could not be reached. Check your connection, or build from source."
    [ ${#want} = 64 ] || fail "The checksum of the engine could not be read."
    have() { [ -f "$archive" ] && [ "$(shasum -a 256 "$archive" | cut -c1-64)" = "$want" ]; }
    if ! have; then
        size=$(curl -fsSLI "$base/$name" | tr -d '\r' | awk 'tolower($1) == "content-length:" {n = $2} END {print n + 0}')
        # Goes on where a stopped download was. The percentage is read from the file as it grows.
        curl -fsSL --retry 3 -C - -o "$archive.part" "$base/$name" &
        pid=$!
        while kill -0 $pid 2>/dev/null; do
            sleep 1
            now=$(stat -f %z "$archive.part" 2>/dev/null || echo 0)
            [ "$size" -le 0 ] || echo "PROGRESS $((now * 100 / size))"
        done
        wait $pid || fail "The download stopped. Start again, it goes on where it was."
        mv -f "$archive.part" "$archive"
        have || { rm -f "${archive:?}"; fail "The download does not match its checksum. Start again."; }
    fi
elif [ -f "$archive.sha256" ]; then
    [ "$(shasum -a 256 "$archive" | cut -c1-64)" = "$(cut -c1-64 "$archive.sha256")" ] || fail "The archive does not match its checksum."
fi
[ -f "$archive" ] || fail "No engine at $archive."

step 3 "Unpacking"
tar -xf "$archive" -C "$work" || fail "The engine could not be unpacked."
new=$work/target
[ -f "$new/engine/engine.json" ] && [ -x "$new/wine-cx/bin/wine" ] || fail "This is not a WinMac engine."
got=$(plutil -extract version raw -o - "$new/engine/engine.json")
[ "$got" = "$version" ] || fail "This engine is for WinMac v$got, and this is v$version."

step 4 "Adding Apple's graphics files"
hdiutil attach -quiet -nobrowse -readonly -mountpoint "$outer" "$dmg" || fail "$(basename "$dmg") could not be opened. It may be an incomplete download."
image=$(ls "$outer"/Evaluation*.dmg 2>/dev/null | head -1)
[ -n "$image" ] || fail "$(basename "$dmg") is not Apple's Game Porting Toolkit."
hdiutil attach -quiet -nobrowse -readonly -mountpoint "$inner" "$image" || fail "The image inside $(basename "$dmg") could not be opened."
[ -d "$inner/redist/lib/external/D3DMetal.framework" ] || fail "This Game Porting Toolkit is laid out differently. Download the newest one."
ditto "$inner/redist/lib/" "$new/wine-cx/lib/" || fail "Apple's files could not be copied."

step 5 "First start"
# As new as this moment: the scripts build a part again when its source looks newer.
find "$new" -type f -exec touch -h {} +
find "$new" -path '*/arm64-unix/*' -type f -exec touch -h {} +
built=no
if [ -e target/wine-cx ] && [ ! -f target/engine/engine.json ]; then built=yes; fi
old=$work/old
mkdir "$old"
parts="wine-cx engine metal metal-speaker-trial prewarm-window"
swapped=
for p in $parts; do
    [ -e "$new/$p" ] || continue
    [ ! -e "target/$p" ] || mv "target/$p" "$old/$p"
    mv "$new/$p" "target/$p"
    swapped="$swapped $p"
done
[ -f winmac.toml ] || cp winmac.example.toml winmac.toml
if ! tools/macos/winmac.sh --version; then
    mkdir "$work/failed"
    for p in $swapped; do
        mv "target/$p" "$work/failed/$p"
        [ ! -e "$old/$p" ] || mv "$old/$p" "target/$p"
    done
    fail "The engine did not start on this Mac. Nothing was changed. The lines above say more."
fi
if [ $built = yes ]; then
    kept=target/built-from-source
    [ ! -e $kept ] || kept=$kept-$(date +%Y%m%d-%H%M%S)
    mv "$old" "$kept"
    echo "The engine you built is kept in $kept."
fi
echo "The engine of WinMac v$version is ready."
