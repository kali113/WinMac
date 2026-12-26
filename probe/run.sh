#!/bin/bash
# Apple's own function, with the format of the reports, in an arm64 and an x86_64 process.
cd "$(dirname "$0")"
sw_vers; xcodebuild -version; uname -m
for a in arm64 x86_64; do clang -fobjc-arc -O1 -arch $a -framework Foundation -framework Metal -I../fix/tools/metal/bridge case.m -o case-$a || exit 1; done
echo "=== arm64"; ./case-arm64 direct; echo "exit $?"
echo "=== x86_64, nothing changed"; ./case-x86_64 direct; echo "exit $?"
echo "=== x86_64, with the handler"; ./case-x86_64 direct fix; echo "exit $?"
