#!/bin/sh
# The options for the title's HDR10 picture (tools/metal/bridge/hdr-options.h, hdr-picture.h). The bridge's own shader text runs
# here as C++ on the processor, so this needs no Mac, no HDR screen and no title. On a Mac the text is also given to Metal.
set -eu
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
BRIDGE=$ROOT/tools/metal/bridge
TMP=$(mktemp -d "${TMPDIR:-/tmp}/hdr-picture.XXXXXX")
trap 'rm -rf "$TMP"' EXIT
CXX=${CXX:-c++} CC=${CC:-cc}

# The shader text, out of its Objective-C strings.
{
    echo '#include <stdio.h>'
    sed -n '/^static NSString \*const OUT_COLOUR_SOURCE/,/";$/p' "$BRIDGE/hdr.h"
    sed -n '/^static NSString \*const HDR_PICTURE_MATHS/,/";$/p' "$BRIDGE/hdr-picture.h"
    echo 'int main(void) { fputs(OUT_COLOUR_SOURCE, stdout); fputs(HDR_PICTURE_MATHS, stdout); }'
} | sed 's/^static NSString \*const \([A-Z_]*\) = @$/static const char \1[] =/' > "$TMP/text.c"
"$CC" "$TMP/text.c" -o "$TMP/text"
"$TMP/text" > "$TMP/shader.h"

# As much of Metal's language as that text uses.
cat > "$TMP/metal_stdlib" <<'CPP'
#include <math.h>
namespace metal {
struct float3 {
    float r, g, b;
    float3() : r(0), g(0), b(0) {}
    explicit float3(float v) : r(v), g(v), b(v) {}
    float3(float x, float y, float z) : r(x), g(y), b(z) {}
};
struct bool3 { bool r, g, b; };
#define EACH(op) \
    inline float3 operator op(float3 a, float3 b) { return float3(a.r op b.r, a.g op b.g, a.b op b.b); } \
    inline float3 operator op(float3 a, float b) { return a op float3(b); } \
    inline float3 operator op(float a, float3 b) { return float3(a) op b; }
EACH(+) EACH(-) EACH(*) EACH(/)
inline float3 &operator*=(float3 &a, float b) { return a = a * b; }
inline bool3 operator>(float3 a, float3 b) { return { a.r > b.r, a.g > b.g, a.b > b.b }; }
inline float max(float a, float b) { return fmaxf(a, b); }
inline float min(float a, float b) { return fminf(a, b); }
inline float pow(float a, float b) { return powf(a, b); }
inline float3 max(float3 a, float3 b) { return float3(max(a.r, b.r), max(a.g, b.g), max(a.b, b.b)); }
inline float3 max(float3 a, float b) { return max(a, float3(b)); }
inline float3 pow(float3 a, float b) { return float3(pow(a.r, b), pow(a.g, b), pow(a.b, b)); }
inline float3 saturate(float3 a) { return float3(min(max(a.r, 0), 1), min(max(a.g, 0), 1), min(max(a.b, 0), 1)); }
inline float3 select(float3 a, float3 b, bool3 c) { return float3(c.r ? b.r : a.r, c.g ? b.g : a.g, c.b ? b.b : a.b); }
inline float dot(float3 a, float3 b) { return a.r * b.r + a.g * b.g + a.b * b.b; }
}
CPP
sed 's/^enum hdr_option_id/enum hdr_option_id : int/; s/#include <stdatomic.h>/#include <atomic>/; s/_Atomic int/std::atomic<int>/; s/_Atomic uint32_t/std::atomic<uint32_t>/; s/memory_order_/std::memory_order_/g' \
    "$BRIDGE/hdr-options.h" > "$TMP/options.h"
cat > "$TMP/test.cpp" <<'CPP'
#include <assert.h>
#include <initializer_list>
#include <stdio.h>
#include "options.h"
#define constant const
#define HDR_OUT 0
#define LAYER_SCALE (100.0f / 203.0f)
#define PAPER_WHITE 203.0f
#include "shader.h"

static int code10(float v) { return (int)lrintf(v * 1023); }
static float3 shown(float3 c, const HdrPicture &h) { return hdr_pq(hdr_fit(hdr_light(c), h)); }
static float most(float3 v) { return max(v.r, max(v.g, v.b)); }
static float nits(float code) { return hdr_light(float3(code)).r * 10000; }      // of the title's picture
static float on_screen(float code) { return nits(code) / LAYER_SCALE; }          // a code of the layer, in the title's nits
static HdrPicture of(const struct hdr_picture &h)
{
    static_assert(sizeof(struct hdr_picture) == sizeof(HdrPicture), "the bridge's constants are the shader's");
    HdrPicture s;
    memcpy(&s, &h, sizeof(s));
    return s;
}
// Every grey a 10-bit picture has, then colours: 33 steps a channel.
template <class F> static void every(F f)
{
    for (int i = 0; i < 1024; i++) f(float3(i / 1023.0f));
    for (int r = 0; r < 33; r++) for (int g = 0; g < 33; g++) for (int b = 0; b < 33; b++) f(float3(r / 32.0f, g / 32.0f, b / 32.0f));
}
// One factor for the three channels: what is left of a colour's hue and depth after `h`.
static bool same_colour(float3 in, float3 out)
{
    float3 a = hdr_light(in), b = hdr_light(out);
    float ma = most(a), mb = most(b);
    if (mb < 1e-6f) return true;
    float3 x = a / ma, y = b / mb;
    return fabsf(x.r - y.r) < 0.004f && fabsf(x.g - y.g) < 0.004f && fabsf(x.b - y.b) < 0.004f;
}

int main(void)
{
    setvbuf(stdout, NULL, _IOLBF, 0);
    struct hdr_picture h;
    // Nothing set: nothing asked, and the bridge keeps its own pipelines.
    for (int i = 0; i < HDR_OPTIONS; i++) unsetenv(hdr_options[i].name);
    assert(!hdr_picture_now(&h, 2.5f, 203, 1000));
    // Were the shader used all the same, it would change nothing, to the last bit.
    HdrPicture none = of(h);
    every([&](float3 c) {
        float3 a = shown(c, none), b = out_colour(c);
        assert(a.r == b.r && a.g == b.g && a.b == b.b);
    });

    // Numbers.
    assert(hdr_option_parse(HDR_CAP, "1") == 1 && hdr_option_parse(HDR_CAP, "0") == 0 && hdr_option_parse(HDR_CAP, "7") == 1);
    for (const char *wrong : { "", "on", "1x", "-1", "nan", "inf" }) assert(isnan(hdr_option_parse(HDR_CAP, wrong)));
    assert(isnan(hdr_option_parse(HDR_CAP, NULL)));

    // The cap, for a screen at 1.0, 2.5 and 8 times SDR white, and with nothing known of it yet.
    struct hdr_picture cap = {};
    for (float headroom : { 1.0f, 2.5f, 8.0f }) {
        cap.cap = headroom * 203 / 10000;
        HdrPicture s = of(cap);
        long left = 0, held = 0;
        every([&](float3 c) {
            float3 a = shown(c, s), b = out_colour(c);
            if (most(hdr_light(c)) <= s.cap) { // under it: untouched, to the last bit
                assert(a.r == b.r && a.g == b.g && a.b == b.b);
                left++;
            } else { // over it: as bright as the screen goes, in the same colour
                assert(abs(code10(most(a)) - code10(hdr_pq(float3(s.cap)).r)) <= 1 && same_colour(c, a));
                held++;
            }
        });
        printf("cap at %.0f nits: %ld colours as they were, %ld held to it\n", headroom * 203, left, held);
    }
    // The headroom as it moves.
    float eased = 0;
    assert((eased = hdr_ease(0, 1.2f, 0)) == 1.2f); // the first answer counts at once
    for (int i = 0; i < 200; i++) { // then it follows, without passing the goal
        float next = hdr_ease(eased, 8, 1 / 30.0);
        assert(next >= eased && next <= 8);
        eased = next;
    }
    assert(eased == 8 && hdr_ease(8, 2, 10) == 2 && hdr_ease(8, 0, 1) == 0 && hdr_ease(8, 2, 1 / 30.0) < 8);

    // The tone mapper: 1000 nits into 400, 507 (2.5 times SDR white) and 203.
    for (float to : { 400.0f, 507.5f, 203.0f }) {
        struct hdr_picture t = {};
        t.tone = 0.1f;
        t.peak = to / 10000;
        HdrPicture s = of(t);
        float before = -1, knee = 0;
        int steps = 0, last = -1;
        for (int i = 0; i <= 4096; i++) {
            float c = i / 4096.0f, n = nits(c), out = shown(float3(c), s).r;
            assert(out >= before - 1e-5f && on_screen(out) <= to * 1.003f); // never darker for more light, never over the screen
            if (code10(out) == code10(out_colour(float3(c)).r)) knee = n;
            if (n >= to && n <= 1000) steps += code10(out) != last; // bright clouds: a cap makes one flat white of all of this
            last = code10(out);
            before = out;
        }
        assert(steps >= 10);
        every([&](float3 c) { assert(same_colour(c, shown(c, s))); });
        printf("tone mapping 1000 to %.0f nits: as it was up to %.0f nits, %d steps left for what the screen cannot show\n", to, knee, steps);
    }
    struct hdr_picture room = {}; // a screen with room for all of it: untouched
    room.tone = 0.1f, room.peak = 0.16f;
    every([&](float3 c) { float3 a = shown(c, of(room)), b = out_colour(c); assert(a.r == b.r && a.g == b.g && a.b == b.b); });
    puts("hdr picture: ok");
}
CPP
"$CXX" -std=c++17 -O2 -Wall -Wno-unused-function -I "$TMP" "$TMP/test.cpp" -o "$TMP/test"
"$TMP/test"

# How the variables work together. Each is read once a run, so each case is a run of its own.
cat > "$TMP/set.c" <<'C'
#include <stdio.h>
#include "hdr-options.h"
int main(void)
{
    setvbuf(stdout, NULL, _IOLBF, 0);
    struct hdr_picture h;
    const char *headroom = getenv("HEADROOM");
    int asked = hdr_picture_now(&h, headroom ? strtof(headroom, NULL) : 2.5f, 203, 1000);
    printf("%d cap=%.0f", asked, h.cap * 10000);
    printf(" tone=%.0f to %.0f", h.tone * 10000, h.peak * 10000);
    puts("");
}
C
"$CC" -std=gnu11 -O1 -Wall -Wno-unused-function -I "$BRIDGE" "$TMP/set.c" -lm -o "$TMP/set"
check() {
    want=$1
    shift
    got=$(env "$@" "$TMP/set")
    case $got in "$want"*) echo "$* : $got" ;; *) echo "$*: got '$got', want '$want'" >&2; exit 1 ;; esac
}
check '0 cap=0' WINMAC_HDR=1
check '1 cap=508' WINMAC_HDR_CAP=1
check '1 cap=1624' WINMAC_HDR_CAP=1 HEADROOM=8
check '1 cap=0' WINMAC_HDR_CAP=1 HEADROOM=0
check '0 cap=0' WINMAC_HDR_CAP=0
check '1 cap=0 tone=1000 to 508' WINMAC_HDR_TONE_MAP=1


[ "$(uname)" = Darwin ] || exit 0
# The whole text through Metal's own compiler, with the present shaders it is added to.
{
    cat <<'OBJC'
#import <AppKit/AppKit.h>
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>
#include <dlfcn.h>
#include <math.h>
#include <pthread.h>
typedef unsigned long long u64; typedef int NTSTATUS;
static id<MTLDevice> device;
static void *metal_view;
static u64 now_ns(void) { return clock_gettime_nsec_np(CLOCK_UPTIME_RAW); }
static struct { void (*on_main_thread)(dispatch_block_t); } *macdrv;
#pragma clang diagnostic ignored "-Wunused-function"
#include "hdr.h"
OBJC
    sed -n '/^static NSString \*const PRESENT_SOURCE/,/^    "}\\n";/p' "$BRIDGE/layer-hud.h"
    cat <<'OBJC'
#include "hdr-picture.h"
int main(void) { @autoreleasepool {
    device = MTLCreateSystemDefaultDevice();
    if (!hdr_picture_ready()) return 1;
    puts("hdr picture: Metal takes the shaders");
} }
OBJC
} > "$TMP/metal.m"
rm "$TMP/metal_stdlib" # the stand-in above: Metal looks for the real one beside the program first
xcrun clang -fobjc-arc -O1 -I "$BRIDGE" -framework AppKit -framework Metal -framework QuartzCore -framework CoreGraphics "$TMP/metal.m" -o "$TMP/metal"
"$TMP/metal"
