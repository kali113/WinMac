#!/bin/bash
# The FSR 4 installer on a Mac without Homebrew. It ended there without a word, before it had looked at anything.
set -euo pipefail
repo=$(cd "$(dirname "$0")/../../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "${tmp:?}"' EXIT
root=$tmp/WinMac
mkdir -p "$root/tools/macos/fsr4" "$tmp/bin" "$tmp/home"
cp "$repo/tools/macos/fsr4/install.sh" "$root/tools/macos/fsr4/"
try() { env -i HOME="$tmp/home" PATH="$tmp/bin:/usr/bin:/bin:/usr/sbin:/sbin" WINMAC_FSR4_ROOT=relative \
    sh "$root/tools/macos/fsr4/install.sh" 2>&1 || true; }
stub() { printf '#!/bin/sh\nexit %s\n' "$2" > "$tmp/bin/$1"; chmod +x "$tmp/bin/$1"; }
stub pgrep 1

stub xcrun 1
try | grep -q "Metal toolchain is missing" || { echo "FAIL: no word about the missing toolchain"; exit 1; }
stub xcrun 0
try | grep -q "no Windows compiler" || { echo "FAIL: no word about the missing compiler"; exit 1; }
# The ready-built engine has the Windows file, so no compiler is asked for: it comes as far as the folder's check.
mkdir -p "$root/target/metal/x86_64-windows"
echo x > "$root/target/metal/x86_64-windows/winmac_metal.dll"
try | grep -q "must be an absolute path" || { echo "FAIL: a ready-built engine still needs a compiler"; exit 1; }
echo "PASS fsr4-install-tools"
