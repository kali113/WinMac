#!/bin/bash
# WINMAC_PRO_LOOK=1 starts Series X, the player's own console wins, and a Mac under 24 GB is told what it is for.
set -eu
cd "$(dirname "$0")/../../.."
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
mkdir -p "$root/tools/macos" "$root/bin"
cp tools/macos/repro-native.sh "$root/tools/macos/"
echo 'echo "${WINMAC_PRO_LOOK:-_} $*"' > "$root/tools/macos/play-main-mac.sh"
printf '#!/bin/sh\necho $((GB * 1073741824))\n' > "$root/bin/sysctl"
chmod +x "$root/bin/sysctl"
launch() { env -i PATH="$root/bin:$PATH" "$@" bash "$root/tools/macos/repro-native.sh" test.exe 2> "$root/said"; }
test "$(launch GB=16)" = '_ test.exe --console series-s'
test "$(launch GB=16 WINMAC_PRO_LOOK=0)" = '0 test.exe --console series-s'
! grep -q 'PS5 Pro' "$root/said"
test "$(launch GB=24 WINMAC_PRO_LOOK=1)" = '1 test.exe --console series-x'
! grep -q 'PS5 Pro' "$root/said"
test "$(launch GB=24 WINMAC_PRO_LOOK=1 WINMAC_CONSOLE=series-s)" = '1 test.exe --console series-s'
test "$(launch GB=16 WINMAC_PRO_LOOK=1)" = '1 test.exe --console series-x'
grep -q '24 GB' "$root/said"
echo "pro-look.sh: passed"
