#!/bin/sh
# Signs a benchmark scene (docs/scenes.md): sign-scene.sh <scene.json> <private SSH key>
# Writes <scene.json>.sig. The app plays a scene only when a key in tools/macos/launcher/release-signers.txt made it.
set -eu
[ $# -eq 2 ] && [ -f "$1" ] && [ -f "$2" ] || { sed -n '2,3p' "$0" | sed 's/^# //' >&2; exit 2; }
rm -f "$1.sig"
ssh-keygen -Y sign -q -f "$2" -n winmac-scene "$1"
echo "$1.sig"
