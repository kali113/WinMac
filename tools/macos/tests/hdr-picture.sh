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
inline float exp(float a) { return expf(a); }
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
    assert(hdr_hud_factor() == 1 && h.hud == 0);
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
        cap.gain = cap.saturation = 1;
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
        t.gain = t.saturation = 1;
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
    room.gain = room.saturation = 1;
    every([&](float3 c) { float3 a = shown(c, of(room)), b = out_colour(c); assert(a.r == b.r && a.g == b.g && a.b == b.b); });

    // The HUD: 1 is 200 nits, the title draws it at its paper white, and it is only ever made darker.
    assert(hdr_option_parse(HDR_HUD, "1") == 200 && hdr_option_parse(HDR_HUD, "0") == 0 && hdr_option_parse(HDR_HUD, "5") == 40);
    assert(hdr_option_parse(HDR_TITLE_WHITE, "0") == 100);

    // Saturation: grey at 0, brightness as it was, no channel under 0, and no more than the colour can take.
    for (float saturation : { 0.0f, 0.5f, 1.2f, 2.0f }) {
        struct hdr_picture t = {};
        t.gain = 1, t.saturation = saturation;
        every([&](float3 c) {
            const float3 luma(0.2627f, 0.6780f, 0.0593f);
            float3 a = hdr_light(c), b = hdr_fit(a, of(t));
            assert(b.r >= 0 && b.g >= 0 && b.b >= 0 && fabsf(dot(a, luma) - dot(b, luma)) <= 1e-3f * dot(a, luma) + 1e-9f);
            if (saturation == 0) assert(most(b) - dot(b, luma) <= 1e-3f * most(b));
            // The same order of the channels, so the same hue family; a grey stays a grey.
            if (saturation > 0) assert((a.r >= a.g) == (b.r >= b.g) || fabsf(b.r - b.g) <= 1e-4f * most(b));
            if (c.r == c.g && c.g == c.b) assert(fabsf(b.r - b.b) <= 1e-5f * most(b));
        });
    }
    // Black level: black at the screen's darkest, no two darks in the wrong order, the bright parts as they were.
    for (float black : { 0.05f, 0.1f, 0.4f }) {
        struct hdr_picture t = {};
        t.gain = t.saturation = 1, t.black = black / 10000;
        HdrPicture s = of(t);
        float before = -1;
        assert(fabsf(hdr_fit(float3(0.0f), s).r * 10000 - black) < 0.01f * black);
        for (int i = 0; i <= 4096; i++) {
            float out = hdr_fit(hdr_light(float3(i / 4096.0f)), s).r;
            assert(out > before - 1e-9f);
            if (nits(i / 4096.0f) > 100) assert(abs(code10(hdr_pq(float3(out)).r) - code10(out_colour(float3(i / 4096.0f)).r)) <= 8);
            before = out;
        }
    }
    // Shadows: dark light goes up by the factor asked for, light over 40 nits (20 % of white) stays, black stays black, the
    // colour is kept and nothing darker ends up brighter.
    for (float lift : { 0.5f, 1.5f, 4.0f }) {
        struct hdr_picture t = {};
        t.gain = t.saturation = 1, t.shadows = lift;
        HdrPicture s = of(t);
        float before = -1;
        assert(most(hdr_fit(float3(0.0f), s)) == 0);
        for (int i = 1; i <= 4096; i++) {
            float c = i / 4096.0f, n = nits(c), out = hdr_fit(hdr_light(float3(c)), s).r * 10000;
            assert(out >= before * (1 - 1e-5f));
            if (n > 0.05f && n < 0.1f) assert(fabsf(out / n - 1 - lift) < 0.04f * (1 + lift));
            if (n > 40) assert(fabsf(out / n - 1) < 0.001f);
            before = out;
        }
        every([&](float3 c) { assert(same_colour(c, shown(c, s))); });
    }
    // Paper white 200 where the title's is 300: two thirds of all light.
    struct hdr_picture dim = {};
    dim.gain = 200 / 300.0f, dim.saturation = 1;
    every([&](float3 c) { assert(fabsf(most(hdr_fit(hdr_light(c), of(dim))) - most(hdr_light(c)) * dim.gain) <= 1e-6f); });
    // All of it together stays under the cap and off nothing.
    struct hdr_picture all = {};
    all.cap = all.peak = 0.04f, all.tone = 0.1f, all.gain = 1.5f, all.black = 0.00001f, all.saturation = 1.3f;
    every([&](float3 c) {
        float3 out = hdr_fit(hdr_light(c), of(all));
        assert(isfinite(out.r + out.g + out.b) && most(out) <= 0.04f * 1.0001f && out.r >= 0 && out.g >= 0 && out.b >= 0);
    });

    // Presets.
    assert(hdr_option_parse(HDR_PRESET, "xdr") == 1 && hdr_option_parse(HDR_PRESET, "oled") == 2 && hdr_option_parse(HDR_PRESET, "hdr400") == 3);
    assert(isnan(hdr_option_parse(HDR_PRESET, "bright")) && isnan(hdr_preset(0, HDR_CAP)) && isnan(hdr_preset(1, HDR_PEAK)));
    assert(isnan(hdr_preset(1, HDR_TONE)) && hdr_preset(2, HDR_PEAK) == 800 && hdr_preset(3, HDR_PEAK) == 400 && hdr_preset(3, HDR_TONE) == 1);
    puts("hdr picture: ok");
}
CPP
"$CXX" -std=c++17 -O2 -Wall -Wno-unused-function -I "$TMP" "$TMP/test.cpp" -o "$TMP/test"
"$TMP/test"

# How the variables work together. Each is read once a run, so each case is a run of its own.
cat > "$TMP/set.c" <<'C'
#include <assert.h>
#include <stdio.h>
#include "hdr-options.h"
int main(void)
{
    setvbuf(stdout, NULL, _IOLBF, 0);
    struct hdr_picture h;
    const char *headroom = getenv("HEADROOM"), *menu = getenv("MENU_HDR");
    // The menu's word wins over the launcher's.
    assert(hdr_asked() == (getenv("WINMAC_HDR") && strcmp(getenv("WINMAC_HDR"), "0")));
    if (menu) {
        atomic_store(&hdr_menu[HDR_OUTPUT], atoi(menu) * 1000 + 1);
        assert(hdr_asked() == atoi(menu) && hdr_shown_off() == !atoi(menu));
    }
    int asked = hdr_picture_now(&h, headroom ? strtof(headroom, NULL) : 2.5f, 203, 1000);
    printf("%d cap=%.0f", asked, h.cap * 10000);
    printf(" tone=%.0f to %.0f", h.tone * 10000, h.peak * 10000);
    printf(" hud=%.0f x%.3f", h.hud * 10000, hdr_hud_factor());
    printf(" gain=%.3f black=%.2f saturation=%.2f", h.gain, h.black * 10000, h.saturation);
    printf(" split=%.0f shadows=%.2f", h.split, h.shadows);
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
check '0 cap=0 tone=0 to 0 hud=200 x0.667' WINMAC_HDR_HUD=1
check '0 cap=0 tone=0 to 0 hud=500 x1.000' WINMAC_HDR_HUD=500
check '0 cap=0 tone=0 to 0 hud=200 x0.452' WINMAC_HDR_HUD=200 WINMAC_HDR_TITLE_WHITE=442
check '1 cap=400 ' WINMAC_HDR_PEAK=400
check '1 cap=508 ' WINMAC_HDR_PEAK=1000
check '1 cap=0 tone=0 to 0 hud=200 x1.000 gain=0.667' WINMAC_HDR_HUD=200 WINMAC_HDR_SCENE_WHITE=200
# A brighter picture's brightest is brighter too: rolled off from 1000 nits, a screen of 1100 would get up to 1333.
check '1 cap=0 tone=1333 to 1100 hud=0 x1.000 gain=1.333' WINMAC_HDR_TONE_MAP=1 WINMAC_HDR_SCENE_WHITE=400 HEADROOM=5.4187
check '1 cap=0 tone=667 to 508' WINMAC_HDR_TONE_MAP=1 WINMAC_HDR_SCENE_WHITE=200
check '1 cap=0 tone=0 to 0 hud=0 x1.000 gain=1.000 black=0.10 saturation=1.20' WINMAC_HDR_BLACK=0.1 WINMAC_HDR_SATURATION=120
check '1 cap=508 tone=0 to 0 hud=200 x0.667 gain=1.000 black=0.00 saturation=1.00' WINMAC_HDR_PRESET=xdr
check '1 cap=508 tone=1000 to 508 hud=200 x0.667' WINMAC_HDR_PRESET=oled
check '1 cap=400 tone=1000 to 400 hud=200 x0.667 gain=1.000 black=0.10' WINMAC_HDR_PRESET=hdr400
check '1 cap=600 tone=0 to 0 hud=0 ' WINMAC_HDR_PRESET=xdr WINMAC_HDR_HUD=0 WINMAC_HDR_PEAK=600 HEADROOM=4
check '1 cap=508 tone=0 to 0 hud=0 x1.000 gain=1.000 black=0.00 saturation=1.00 split=1' WINMAC_HDR_CAP=1 WINMAC_HDR_SPLIT=1
check '0 cap=0' WINMAC_HDR_SPLIT=1
check '1 cap=0 tone=0 to 0 hud=0 x1.000 gain=1.000 black=0.00 saturation=1.00 split=0 shadows=1.50' WINMAC_HDR_SHADOWS=1.5
check '1 cap=0 tone=0 to 0 hud=0 x1.000 gain=1.000 black=0.00 saturation=1.00 split=0 shadows=4.00' WINMAC_HDR_SHADOWS=9
# HDR turned off in the menu while the title draws HDR10: its white is SDR white, nothing is brighter, and the HUD stays with the scene.
check '1 cap=203 tone=437 to 203 hud=0 x1.000 gain=0.437 black=0.00 saturation=1.00 split=0 shadows=1.00' \
    MENU_HDR=0 WINMAC_HDR=1 WINMAC_HDR_TITLE_WHITE=465 WINMAC_HDR_HUD=100 WINMAC_HDR_SATURATION=150 WINMAC_HDR_SHADOWS=1 WINMAC_HDR_SPLIT=1
check '0 cap=0' MENU_HDR=1 WINMAC_HDR=0

check '1 cap=0 tone=0 to 0 hud=200 x0.667 gain=1.000 black=0.00 saturation=1.00 split=1' WINMAC_HDR_HUD=1 WINMAC_HDR_SPLIT=1

# The HUD's layer in the title's passes: hdr_hud_pass as it is, on made-up command streams, with a texture that is a plain struct.
{
    cat <<'CPP'
#include <assert.h>
#include <initializer_list>
#include <stdint.h>
#include <stdio.h>
typedef unsigned long long u64; typedef unsigned long NSUInteger; typedef bool BOOL;
enum { NO, YES, K_PASS = 1, K_END_PASS, K_DRAW, K_DRAW_INDEXED, K_OTHER };
enum MTLPixelFormat { MTLPixelFormatInvalid, MTLPixelFormatRGBA8Unorm = 70, MTLPixelFormatRGBA8Unorm_sRGB, MTLPixelFormatRGB10A2Unorm = 90, MTLPixelFormatRG11B10Float = 92 };
struct MTLTexture { NSUInteger width, height, sampleCount; MTLPixelFormat pixelFormat; const void *base; };
template <class T> struct id : T { id(T t = T()) : T(t) {} explicit operator bool() const { return this->width != 0; } };
static float factor = 0.5f;
static float hdr_hud_factor(void) { return factor; }
static const id<MTLTexture> nil;
#define __unsafe_unretained
#define OBJ(handle) (*(id<MTLTexture> *)(uintptr_t)(handle))
CPP
    sed -n '/^static BOOL fg_scene_one_draw(/,/^}/p; /^static BOOL fg_scene_layer_size(/,/^}/p' "$BRIDGE/fg-scene.h"
    sed -n '/^static NSUInteger hdr_hud_w/,/^static u64 hdr_hud_found/p; /^static void hdr_hud_next(/,/^}/p; /^static id<MTLTexture> hdr_hud_pass(/,/^}/p' "$BRIDGE/hdr-hud.h" |
        sed 's/(__bridge const void \*)(t.parentTexture ?: t)/t.base/'
    cat <<'CPP'
// One pass: its target, load action and draws; the words a real one has.
struct Pass { id<MTLTexture> *t; bool clear; int draws; };
static id<MTLTexture> frame(std::initializer_list<Pass> passes, int *times)
{
    static u64 w[4096];
    u64 n = 0, starts[32];
    int count = 0;
    for (const Pass &p : passes) {
        starts[count++] = n;
        w[n] = K_PASS | 53ull << 16;
        for (int i = 1; i < 53; i++) w[n + i] = 0;
        w[n + 1] = (u64)(uintptr_t)p.t;
        w[n + 3] = p.clear;
        n += 53;
        w[n++] = K_OTHER | 1ull << 16;
        for (int i = 0; i < p.draws; i++) w[n++] = (i & 1 ? K_DRAW_INDEXED : K_DRAW) | 1ull << 16;
        w[n++] = K_END_PASS | 1ull << 16;
    }
    id<MTLTexture> found;
    *times = 0;
    for (int i = 0; i < count; i++) {
        id<MTLTexture> layer = hdr_hud_pass(w + starts[i] + 1, w, starts[i] + 53, n);
        if (layer) found = layer, ++*times;
    }
    return found;
}
int main(void)
{
    int a, b, c, d;
    id<MTLTexture> scene = MTLTexture{ 2304, 1440, 1, MTLPixelFormatRG11B10Float, &a }, hud = MTLTexture{ 3840, 2400, 1, MTLPixelFormatRGBA8Unorm, &b },
                   out = MTLTexture{ 2304, 1440, 1, MTLPixelFormatRGB10A2Unorm, &c }, small = MTLTexture{ 1024, 1024, 1, MTLPixelFormatRGBA8Unorm, &d },
                   same = MTLTexture{ 2304, 1440, 1, MTLPixelFormatRGBA8Unorm_sRGB, &d };
    int times;
    auto hud_frame = [&](id<MTLTexture> *layer) {
        return frame({ { &scene, true, 400 }, { layer, true, 200 }, { layer, false, 3 }, { &scene, false, 1 }, { &out, false, 1 } }, &times);
    };
    assert(!hud_frame(&hud)); // no HDR10 picture was presented yet
    hdr_hud_next(out, true);
    assert(hud_frame(&hud).base == &b && times == 1);
    hdr_hud_next(out, true);
    assert(hud_frame(&same).base == &d && times == 1);
    hdr_hud_next(out, true);
    assert(!hud_frame(&small)); // not a layer of the picture's shape
    hdr_hud_next(out, true); // the layer over the scene twice: made darker once
    frame({ { &scene, true, 9 }, { &hud, true, 9 }, { &scene, false, 1 }, { &scene, false, 1 } }, &times);
    assert(times == 1);
    hdr_hud_next(out, true); // more of the scene after the layer was cleared, several draws: not the HUD's pass
    frame({ { &scene, true, 9 }, { &hud, true, 9 }, { &scene, false, 7 } }, &times);
    assert(!times);
    hdr_hud_next(out, true); // a layer that was not cleared this frame would grow darker each time
    frame({ { &scene, true, 9 }, { &hud, false, 9 }, { &scene, false, 1 } }, &times);
    assert(!times);
    hdr_hud_next(out, false); // an SDR picture
    assert(!hud_frame(&hud));
    hdr_hud_next(out, true);
    factor = 1; // not asked
    assert(!hud_frame(&hud));
    puts("hdr hud: ok");
}
CPP
} > "$TMP/hud.cpp"
"$CXX" -std=c++17 -O1 -Wall -Wno-unused-function -Wno-unused-parameter -Wno-ignored-attributes "$TMP/hud.cpp" -o "$TMP/hud"
"$TMP/hud"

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
    NSError *e = nil; // and with the conversion of SDR pictures
    if (!hdr_library(PRESENT_SOURCE, 1, &e)) { fprintf(stderr, "%s\n", e.localizedDescription.UTF8String); return 1; }
    puts("hdr picture: Metal takes the shaders");
} }
OBJC
} > "$TMP/metal.m"
rm "$TMP/metal_stdlib" # the stand-in above: Metal looks for the real one beside the program first
xcrun clang -fobjc-arc -O1 -I "$BRIDGE" -framework AppKit -framework Metal -framework QuartzCore -framework CoreGraphics "$TMP/metal.m" -o "$TMP/metal"
"$TMP/metal"
