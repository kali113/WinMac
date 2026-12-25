#!/bin/sh
# Which Metal bridges are built with the wired controller speaker (tools/macos/metal-bridge.sh). No compiler or GPU:
# only the script's own choice of flags runs.
set -eu
cd "$(dirname "$0")/../../.."
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
{
    sed -n '/^usb_flags=/,/^mkdir -p "\$out\/\$unix_dir"/p' tools/macos/metal-bridge.sh | sed '$d'
    # The part of the FSR 4 step that adds the flag, without its build.
    sed -n '/^if \[ "\${WINMAC_BUILD_FSR4:-0}" = 1 \]/,/WM_USB_SPEAKER/p' tools/macos/metal-bridge.sh
    echo 'fi'
    echo 'printf "%s\n" "$usb_flags"'
} > "$root/flags.sh"
has() { # arch, FSR 4, output folder, third argument: whether the speaker's flag is given (1 or 0)
    out=$3 bridge=. WINMAC_BRIDGE_ARCH=$1 WINMAC_BUILD_FSR4=$2 sh -eu "$root/flags.sh" "$3" none ${4:+"$4"} |
        tr ' ' '\n' | grep -q -- '^-DWM_USB_SPEAKER$' && echo 1 || echo 0
}
check() { # wanted, then has's arguments
    want=$1; shift
    got=$(has "$@")
    [ "$got" = "$want" ] || { echo "metal-bridge.sh $*: the speaker flag is $got, not $want" >&2; exit 1; }
}
check 0 x86_64 0 target/metal
check 1 x86_64 0 target/metal-speaker-trial --speaker-trial
check 0 x86_64 0 target/metal-usb-mode-trial --usb-audio-trial
check 1 x86_64 1 target/metal-fsr4
check 1 arm64 0 target/metal-arm64
check 1 arm64 1 target/metal-arm64-fsr4
echo "bridge speaker check passed"
