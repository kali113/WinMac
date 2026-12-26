#!/bin/sh
# WINMAC_METAL_PIPELINE_STATS: the switch's value and the log line (any system), then on a Mac the compiler's figures
# for two made-up programs, one small and one with far more live values than registers.
set -eu
root=$(cd "$(dirname "$0")/../../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cat > "$tmp/line.c" <<'C'
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "pipeline-stats.h"
int main(void) {
    assert(ps_parse(NULL) == 0 && ps_parse("") == 0 && ps_parse("0") == 0 && ps_parse("off") == 0);
    assert(ps_parse("-3") == 0 && ps_parse("20x") == 0 && ps_parse(" 20") == 0);
    assert(ps_parse("20") == 20 && ps_parse("256") == 256 && ps_parse("99999999999999999999") == 256);
    char line[PS_LINE];
    struct ps_figures f = { 126, 40, 1600, PS_NONE, 5400, 0 };
    ps_format(line, sizeof line, 0xaaull, &f, NULL);
    assert(!strcmp(line, "winmac_metal: program stats fnv 00000000000000aa: 126 registers, 1600 spilled bytes, "
                         "5400 instructions, 40 shared registers, ? shared spilled bytes, 0 bytes of group memory"));
    long long big = 0x7fffffffffffffffll;
    f = (struct ps_figures){ big, big, big, big, big, big };
    ps_format(line, sizeof line, ~0ull, &f, NULL);
    assert(strstr(line, "bytes of group memory"));
    ps_format(line, sizeof line, 0xaaull, &f, "no");
    assert(!strcmp(line, "winmac_metal: program stats fnv 00000000000000aa: none (no)"));
    return 0;
}
C
cc -Wall -Wextra -Werror -I"$root/tools/metal/bridge" "$tmp/line.c" -o "$tmp/line"
"$tmp/line"
if [ "$(uname)" != Darwin ]; then
    echo 'pipeline-stats: the line passed; the figures need a Mac'
    exit 0
fi
cat > "$tmp/figures.m" <<'OBJC'
#import <Metal/Metal.h>
#include <os/lock.h>
typedef uint64_t u64;
static id<MTLDevice> device;
static void apply_compute_hints(id d, u64 x, u64 y, u64 z) { (void)d; (void)x; (void)y; (void)z; }
#include "pipeline-stats.h"

// Reads n words, then uses them in the opposite order, so all n are alive at once. The reads are volatile: Apple's
// compiler put plain ones off until each word was used (71 registers for 320 words on an M5 Pro, nothing spilled).
static id<MTLFunction> program(int n)
{
    NSMutableString *s = [NSMutableString stringWithString:@"#include <metal_stdlib>\nusing namespace metal;\n"
        "kernel void test(device const volatile uint *in [[buffer(0)]], device uint *out [[buffer(1)]], uint i [[thread_position_in_grid]]) {\n"];
    for (int k = 0; k < n; k++) [s appendFormat:@"uint v%d = in[i * %du + %du];\n", k, n, k];
    [s appendString:@"uint h = i;\n"];
    for (int k = n - 1; k >= 0; k--) [s appendFormat:@"h = (h ^ v%d) * 16777619u;\n", k];
    [s appendString:@"out[i] = h;\n}\n"];
    NSError *e = nil;
    id<MTLLibrary> l = [device newLibraryWithSource:s options:nil error:&e];
    if (!l) { fprintf(stderr, "%s\n", e.localizedDescription.UTF8String); exit(1); }
    return [l newFunctionWithName:@"test"];
}
int main(void) { @autoreleasepool {
    device = MTLCreateSystemDefaultDevice();
    if (!device) return 1;
    int size[2] = { 4, 320 };
    for (int k = 0; k < 2; k++) {
        ps_keep((u64)k + 1, (u64)k + 1, program(size[k]), 32, 1, 1);
        WMPipelineStatsSource *s = ps_take((u64)k + 1);
        if (!s || ps_take((u64)k + 1)) return 1;
        ps_measure(s);
    }
    ps_wanted(99);
    return 0;
} }
OBJC
/usr/bin/clang -fobjc-arc -Wall -Wno-unused-function -framework Foundation -framework Metal -I"$root/tools/metal/bridge" \
    "$tmp/figures.m" -o "$tmp/figures"
if "$tmp/figures" 2>"$tmp/off"; then exit 1; fi # off: nothing is kept, so there is nothing to take
test ! -s "$tmp/off"
WINMAC_METAL_PIPELINE_STATS=20 "$tmp/figures" 2>"$tmp/report"
cat "$tmp/report"
if grep -q ': none (' "$tmp/report"; then
    echo 'pipeline-stats: this macOS version does not give the figures' >&2
    exit 1
fi
spilled() { sed -n "s/.*fnv 000000000000000$1: .* registers, \([0-9]*\) spilled bytes.*/\1/p" "$tmp/report"; }
test "$(spilled 1)" = 0
test "$(spilled 2)" -gt 0
echo 'pipeline-stats: passed'
