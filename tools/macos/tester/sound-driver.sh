#!/bin/zsh
# Builds Wine's CoreAudio driver alone, from CodeWeavers' CrossOver source with every patch of tools/macos/patches:
#   tools/macos/tester/sound-driver.sh <work folder without spaces> <winecoreaudio.so to write>
# For the ready-made test version (build-engine.sh): the rest of its Wine is the one of WinMac's own release, and the
# only patch that the tests add changes this file. The driver links no library of ours, so none is built.
set -eu
WORK="${1:?a work folder}" OUT="${2:?the file to write}"
[[ $WORK != *' '* ]] || { echo "sound-driver: the work folder has a space in it" >&2; exit 1; }
HERE="${0:A:h:h}"
VERSION=26.3.0
SUM=ac99c8ca4b3848f3e81784135f023df266b61c2345726ea55a50b3e030dd6872
BREW="${BREW:-/opt/homebrew}"
. "$HERE/native-build-tools.sh"
x86() { arch -x86_64 /usr/bin/env PATH="$NATIVE_TOOLS:$BREW/opt/bison/bin:$BREW/opt/flex/bin:$BREW/bin:/usr/bin:/bin:/usr/sbin:/sbin" "$@"; }
mkdir -p "$WORK/build"
tar="$WORK/crossover-sources-$VERSION.tar.gz"
[[ -f $tar ]] || curl -fsSL --retry 3 -o "$tar" "https://media.codeweavers.com/pub/crossover/source/crossover-sources-$VERSION.tar.gz"
echo "$SUM  $tar" | shasum -a 256 -c --quiet
tar -xzf "$tar" -C "$WORK" sources/wine
src="$WORK/sources/wine"
for p in "$HERE"/patches/*.patch; do patch -d "$src" -p1 -f -s < "$p"; done
cd "$WORK/build"
echo "configuring Wine for the sound driver"
CONFIG_SITE=/dev/null x86 "$src/configure" --enable-archs=x86_64 ac_cv_func_pipe2=no \
  CC="clang -arch x86_64" CXX="clang++ -arch x86_64" \
  CFLAGS="-g -O2 -Wno-error=incompatible-function-pointer-types -Wno-error=int-conversion" \
  LDFLAGS="-Wl,-rpath,@loader_path/../.." \
  --without-freetype --without-gnutls --without-sdl --without-gstreamer --without-cups --without-sane --without-krb5 \
  --without-netapi --without-pcap --without-usb --without-v4l2 --without-capi --without-gphoto --without-x \
  --without-wayland --without-pulse --without-alsa --without-oss --without-udev --without-inotify --without-vulkan \
  --without-opencl --without-ffmpeg > configure.log 2>&1 || { tail -30 configure.log; exit 1; }
echo "building the sound driver"
x86 make -j"$(sysctl -n hw.ncpu)" dlls/winecoreaudio.drv/winecoreaudio.so > make.log 2>&1 || { tail -40 make.log; exit 1; }
install -m 755 dlls/winecoreaudio.drv/winecoreaudio.so "$OUT"
echo "built $OUT"
