#!/bin/bash
# Builds "WinMac Test.app" in this checkout and runs the app's own tests:
#   tools/macos/tester/app.sh <folder for the build's own files, which must not be there yet>
set -euo pipefail
cd "$(dirname "$0")/../../.."
build=$1
bash "./Build Launcher.command"
mv target "$build"
app="WinMac Test.app"
[ "$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist")" = com.kali113.winmac.test ] || { echo "app: the identifier of a normal WinMac" >&2; exit 1; }
lipo "$app/Contents/MacOS/WinMac" -verify_arch arm64
codesign --verify --strict "$app"

failed=
test_with() { # test_with <name> <launcher files, comma separated> <test file>
    local files=() f
    for f in ${2//,/ }; do files+=("tools/macos/launcher/$f.swift"); done
    swiftc -module-cache-path "$build/launcher-cache" "${files[@]}" "tools/macos/tests/$3.swift" -o "$build/test-$1" && "$build/test-$1" || failed="$failed $1"
}
test_with tester Launch,CommunityModel,BenchmarkModel,TestModel TesterTests
test_with launcher Launch Launcher
test_with bindings Bindings BindingTests
test_with catalogue Launch,CommunityModel,Catalogue,ConfigFacts CatalogueTests
test_with engine Launch,Engine EngineTests
test_with benchmark Launch,CommunityModel,BenchmarkModel BenchmarkTests
sh tools/macos/tests/saves-folder.sh || failed="$failed saves-folder"
[ -z "$failed" ] || { echo "app: failed:$failed" >&2; exit 1; }
echo "app: PASS"
