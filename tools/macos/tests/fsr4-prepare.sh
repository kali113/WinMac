#!/bin/sh
# WINMAC_FSR4_PREPARE (tools/macos/fsr4/build.sh): the first FSR 4 frame of a session that prepared it takes less time than
# one that did not, and its pixels are the same. No window, no game. Needs the FSR 4 bridge (tools/macos/fsr4/install.sh).
set -eu
cd "$(dirname "$0")/../../.."
kit=target/metal-fsr4
[ -s "$kit/fsr4/winmac_fsr4.o" ] || { echo "fsr4-prepare: no FSR 4 bridge here, skipped"; exit 0; }
WINMAC_FSR4_ROOT="${WINMAC_FSR4_ROOT:-$(cat "$kit/fsr4-root")}"; export WINMAC_FSR4_ROOT WINMAC_FSR4=1
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
arch=$(lipo -archs "$kit/fsr4/winmac_fsr4.o")
/usr/bin/clang++ -arch "$arch" -std=c++17 -fobjc-arc -mmacosx-version-min=26.0 -O2 -I"$kit/fsr4" -framework Foundation -framework Metal \
    -framework MetalFX "$kit/fsr4/winmac_fsr4.o" -x objective-c++ - -o "$tmp/probe" <<'PROBE'
#include "winmac_fsr4.h"
#include <cstdio>
#include <cstring>
#include <vector>
#include <time.h>
#define CHECK(test) do { if (!(test)) { fprintf(stderr, "failed line %d: %s\n", __LINE__, #test); return 1; } } while (0)
static double ms() { return clock_gettime_nsec_np(CLOCK_UPTIME_RAW) / 1e6; }
int main(int, char **argv) {
    @autoreleasepool {
        id<MTLDevice> d = MTLCreateSystemDefaultDevice();
        id<MTL4CommandQueue> q = [d newMTL4CommandQueue];
        id<MTL4CommandAllocator> alloc = [d newCommandAllocator];
        CHECK(q && alloc);
        // With a file name: what a session does at its start.
        winmac_fsr4_prepare(d, @(argv[1]));
        const int W = 1536, H = 960, OW = 2304, OH = 1440;
        auto tex = [&](MTLPixelFormat f, int w, int h) {
            auto t = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:f width:w height:h mipmapped:NO];
            t.storageMode = MTLStorageModeShared;
            t.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
            return [d newTextureWithDescriptor:t];
        };
        id<MTLTexture> color = tex(MTLPixelFormatRGBA16Float, W, H), depth = tex(MTLPixelFormatR32Float, W, H),
                       motion = tex(MTLPixelFormatRG16Float, W, H), out = tex(MTLPixelFormatRGBA16Float, OW, OH);
        std::vector<uint16_t> px(W * H * 4, 0x3c00);
        for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) px[(y * W + x) * 4 + (x / 16 + y / 16) % 3] = 0x3000 + ((x * 7 + y * 13) & 255);
        [color replaceRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0 withBytes:px.data() bytesPerRow:W * 8];
        std::vector<float> z(W * H, 0.5f);
        [depth replaceRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0 withBytes:z.data() bytesPerRow:W * 4];
        std::vector<uint32_t> none(W * H);
        [motion replaceRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0 withBytes:none.data() bytesPerRow:W * 4];
        auto rd = [MTLResidencySetDescriptor new];
        id<MTLResidencySet> set = [d newResidencySetWithDescriptor:rd error:nil];
        for (id<MTLTexture> t in @[color, depth, motion, out]) [set addAllocation:t];
        [set commit]; [set requestResidency]; [q addResidencySet:set];
        uint64_t sum = 1469598103934665603ull;
        for (int n = 0; n < 3; n++) {
            WinMacFSR4Frame f = {};
            f.owner = (__bridge const void *)d;
            f.color = color; f.depth = depth; f.motion = motion; f.output = out;
            f.inWidth = W; f.inHeight = H; f.outWidth = OW; f.outHeight = OH;
            f.mvScaleX = f.mvScaleY = f.preExposure = 1;
            f.jitterX = n ? 0.25f : -0.25f; f.jitterY = -f.jitterX;
            f.reset = n == 0; f.depthReversed = 1; f.autoExposure = 1;
            id<MTL4CommandBuffer> cb = [d newCommandBuffer];
            [cb beginCommandBufferWithAllocator:alloc];
            double t = ms();
            CHECK(winmac_fsr4_encode_mtl4(cb, q, d, &f));
            if (n == 0) printf("first %.1f\n", ms() - t);
            [cb endCommandBuffer];
            dispatch_semaphore_t done = dispatch_semaphore_create(0);
            __block NSError *why = nil;
            auto o = [MTL4CommitOptions new];
            [o addFeedbackHandler:^(id<MTL4CommitFeedback> fb) { why = fb.error; dispatch_semaphore_signal(done); }];
            [q commit:&cb count:1 options:o];
            dispatch_semaphore_wait(done, DISPATCH_TIME_FOREVER);
            if (why) fprintf(stderr, "%s\n", why.localizedDescription.UTF8String);
            CHECK(!why);
            std::vector<uint16_t> r(OW * OH * 4);
            [out getBytes:r.data() bytesPerRow:OW * 8 fromRegion:MTLRegionMake2D(0, 0, OW, OH) mipmapLevel:0];
            for (uint16_t h : r) sum = (sum ^ h) * 1099511628211ull;
        }
        [NSThread sleepForTimeInterval:0.3]; // the kind of frame is written aside
        printf("pixels %016llx\n", sum);
    }
}
PROBE
/usr/bin/codesign --force --sign - "$tmp/probe" 2>/dev/null
run() { WINMAC_FSR4_PREPARE=$1 "$tmp/probe" "$tmp/fsr4-frame.key" 2>"$tmp/err" || { cat "$tmp/err" >&2; exit 1; }; }
run 0 >/dev/null    # Metal's own cache is warm for both from here on
plain=$(run 0)
run 1 >/dev/null    # leaves its kind of frame
[ -s "$tmp/fsr4-frame.key" ]
ahead=$(run 1); grep -q 'prepared ahead for 1536x960 -> 2304x1440' "$tmp/err"
printf 'fsr4-prepare: first frame encoded in %s ms without, %s ms with it\n' "$(echo "$plain" | awk '/first/{print $2}')" "$(echo "$ahead" | awk '/first/{print $2}')"
[ "$(echo "$plain" | grep pixels)" = "$(echo "$ahead" | grep pixels)" ]
echo "fsr4-prepare: ok"
