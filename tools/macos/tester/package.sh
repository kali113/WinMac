#!/bin/bash
# Makes the ready-made test version, one ZIP to download:
#   tools/macos/tester/package.sh <folder with WinMac-test-engine.tar.xz> <folder to write to>
# It holds the committed source, the app and the engine of build-engine.sh. No game file and nothing of Apple's.
set -euo pipefail
engine=$(cd "$1" && pwd)/WinMac-test-engine.tar.xz
mkdir -p "$2"
out=$(cd "$2" && pwd)
cd "$(dirname "$0")/../../.."
root=$PWD
fail() { echo "package: $*" >&2; exit 1; }
(cd "$(dirname "$engine")" && shasum -a 256 -c --quiet WinMac-test-engine.tar.xz.sha256) || fail "the engine does not match its checksum"
work=$(mktemp -d "${TMPDIR:-/tmp}/winmac-package.XXXXXX")
trap 'rm -rf "${work:?}"' EXIT
name=WinMac-Test
git archive --format=tar --prefix=$name/ HEAD | tar -xf - -C "$work"
cd "$work/$name"
tar -xOf "$engine" target/engine/engine.json > "$work/engine.json"
version=$(awk -F'"' '/^version = "/ {print $2; exit}' Cargo.toml)
[ "$(plutil -extract version raw -o - "$work/engine.json")" = "$version" ] || fail "the engine is of another version"
built=$(plutil -extract commit raw -o - "$work/engine.json")
# The engine may be older than the app, but only when nothing it is made of has changed since.
(cd "$root" && git diff --quiet "$built" HEAD -- crates apps tools/metal tools/macos/metal-bridge.sh tools/macos/patches tools/macos/prewarm-window.swift Cargo.toml Cargo.lock) ||
    fail "the engine was built from ${built:0:9}, and its sources have changed since"

bash tools/macos/tester/app.sh "$work/build"
app="WinMac Test.app"
bash tools/macos/tests/install-engine.sh
bash tools/macos/tester/install-test.sh "$PWD" "$engine"

cp tools/macos/tester/guide.txt "READ ME FIRST.txt"
rm "START HERE.txt"
cp "$engine" .
for bad in target winmac.toml bench-logs Results .git; do [ ! -e "$bad" ] || fail "$bad is in the package"; done
[ -z "$(find . -iname '*.rpf' -o -iname '*D3DMetal*' -o -iname '*.dmg' -o -iname '*metalirconverter*' -o -iname 'libdxcompiler*')" ] || fail "a file is in the package that must not be"
cd "$work"
ditto -c -k --norsrc --noextattr --noqtn --keepParent $name $name.zip
ditto -x -k $name.zip unpacked
codesign --verify --strict "unpacked/$name/$app"
test -x unpacked/$name/setup.sh && test -x unpacked/$name/tools/macos/install-engine.sh && test -f unpacked/$name/LICENSE && test -f unpacked/$name/NOTICE
shasum -a 256 $name.zip > $name.zip.sha256
mv $name.zip $name.zip.sha256 "$out/"
ls -lh "$out"
