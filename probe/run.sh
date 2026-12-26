#!/bin/bash
# Which Metal 4 pipelines end the process on this macOS, in an x86_64 and an arm64 process.
cd "$(dirname "$0")"
sw_vers; xcodebuild -version; uname -m
for a in arm64 x86_64; do clang -fobjc-arc -O1 -arch $a -framework Foundation -framework Metal -I../fix/tools/metal/bridge case.m -o case-$a || exit 1; done
for a in arm64 x86_64; do
  echo "=== $a"; ./case-$a about; ./case-$a names; ./case-$a scan
  for k in 3 4; do for i in $(seq 0 17); do printf '%s metal%s shape %s:' $a $k $i; ./case-$a $k $i; r=$?; [ $r = 0 ] || echo "   exit $r"; done; done
done
echo "=== with the handler, x86_64"
for i in $(seq 0 17); do printf 'x86_64 metal4 shape %s:' $i; ./case-x86_64 4 $i fix; r=$?; [ $r = 0 ] || echo "   exit $r"; done
echo "=== many at once"
for a in arm64 x86_64; do for c in 1 8 1 8; do printf '%s ' $a; perl -e 'alarm 60; exec @ARGV' ./case-$a stress $c fix; r=$?; [ $r = 0 ] || echo "   exit $r"; done; done
cat > /tmp/l.txt <<L
b main
run
image lookup -r -s adjustPixelFormatForiOSDevice
disassemble -n _ZL29adjustPixelFormatForiOSDevice14MTLPixelFormatRK18MTLPixelFormatInfoPmS3_Phbb -c 60
L
timeout 120 lldb --batch -s /tmp/l.txt ./case-x86_64 || true
