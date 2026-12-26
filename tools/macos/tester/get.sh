#!/bin/bash
# Gets Petre's WinMac test version and opens it:
#   curl -fsSL <address of this file> | bash
# It downloads one ZIP from the fork's own download page, checks it against the checksum below, unpacks it as
# ~/WinMac-Test and opens the app there. Nothing else on the Mac is changed, and it asks for no password.
# A folder from an earlier test version is kept beside it; its prepared shaders and results move over.
main() {
    set -euo pipefail
    local tag=@TAG@ sum=@SUM@ dir=$HOME/WinMac-Test old="" tmp
    say() { printf '%s\n' "$*"; }
    fail() { printf '%s\n' "$*" >&2; exit 1; }
    [ "$(uname -s)" = Darwin ] && [ "$(uname -m)" = arm64 ] || fail "This needs a Mac with Apple Silicon."
    [ "$(sw_vers -productVersion | cut -d. -f1)" -ge 15 ] || fail "This needs macOS 15 or later."
    ! pgrep -f 'winmac[.]exe run' >/dev/null || fail "Please quit the game first, then run this again."
    tmp=$(mktemp -d "$HOME/.winmac-test.XXXXXX")
    trap 'rm -rf "${tmp:?}"' EXIT
    say "Downloading WinMac Test ($tag)"
    curl -fL --retry 3 --progress-bar -o "$tmp/WinMac-Test.zip" "https://github.com/kali113/WinMac/releases/download/$tag/WinMac-Test.zip" ||
        fail "The download failed. Please try again."
    echo "$sum  $tmp/WinMac-Test.zip" | shasum -a 256 -c --quiet >/dev/null 2>&1 || fail "The download is damaged. Please try again."
    ditto -x -k "$tmp/WinMac-Test.zip" "$tmp/new"
    [ -d "$tmp/new/WinMac-Test/WinMac Test.app" ] || fail "The download is incomplete. Please try again."
    if [ -e "$dir" ]; then
        old=$dir-old-$(date +%Y%m%d-%H%M%S)
        mv "$dir" "$old"
        mkdir -p "$tmp/new/WinMac-Test/target"
        for part in target/wineprefix-play Results; do
            [ ! -e "$old/$part" ] || mv "$old/$part" "$tmp/new/WinMac-Test/$part"
        done
        say "Your earlier test version is now in $old. You can delete it."
    fi
    mv "$tmp/new/WinMac-Test" "$dir"
    say "Ready in $dir. Opening it now."
    open "$dir/WinMac Test.app"
}
main "$@"
