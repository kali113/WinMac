// What the player asks of the title's HDR10 picture before it goes to the screen (hdr-picture.h), all of it off unless
// set. Plain C without Apple's headers, so that tools/macos/tests/hdr-picture.sh runs it on any computer.
#pragma once

#include <math.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

enum hdr_option_id {
    HDR_CAP,         // 1: nothing brighter than the screen can show now
    HDR_TONE,        // 1: highlights are rolled off into that room
    HDR_HUD,         // the white of the title's HUD in nits; 0: as the title draws it
    HDR_TITLE_WHITE, // the paper white the title's own curve runs at, in nits
    HDR_PEAK,        // the screen's brightest, in nits; 0: what macOS says
    HDR_WHITE,       // the picture's paper white, in nits; 0: the title's own
    HDR_BLACK,       // the screen's darkest, in nits; 0: black is black
    HDR_SATURATION,  // in per cent; 100: as it is
    HDR_PRESET,      // 0 none, 1 xdr, 2 oled, 3 hdr400: what the others are where nothing else is asked
    HDR_SPLIT,       // 1: the left half of the picture stays as the title made it
    HDR_SHADOWS,     // how much the darkest parts are lifted, 0 to 4; 0: as they are
    HDR_OUTPUT,      // 1: HDR10 output; 0 while it is on: the picture held to what an SDR one has (hdr_shown_off)
    HDR_OPTIONS
};

// A number outside `least` to `most` is held to them. `unset`: the value with nothing asked.
static const struct { const char *name; float least, most, unset; } hdr_options[HDR_OPTIONS] = {
    [HDR_CAP] = { "WINMAC_HDR_CAP", 0, 1, 0 },
    [HDR_TONE] = { "WINMAC_HDR_TONE_MAP", 0, 1, 0 },
    [HDR_HUD] = { "WINMAC_HDR_HUD", 40, 500, 0 },
    [HDR_TITLE_WHITE] = { "WINMAC_HDR_TITLE_WHITE", 100, 1000, 300 },
    [HDR_PEAK] = { "WINMAC_HDR_PEAK", 200, 10000, 0 },
    [HDR_WHITE] = { "WINMAC_HDR_SCENE_WHITE", 80, 500, 0 },
    [HDR_BLACK] = { "WINMAC_HDR_BLACK", 0, 1, 0 },
    [HDR_SATURATION] = { "WINMAC_HDR_SATURATION", 0, 200, 100 },
    [HDR_PRESET] = { "WINMAC_HDR_PRESET", 0, 3, 0 },
    [HDR_SPLIT] = { "WINMAC_HDR_SPLIT", 0, 1, 0 },
    [HDR_SHADOWS] = { "WINMAC_HDR_SHADOWS", 0, 4, 0 },
    [HDR_OUTPUT] = { "WINMAC_HDR", 0, 1, 0 },
};

// The number `text` asks for option `o`. NAN: none, or not one.
static float hdr_option_parse(enum hdr_option_id o, const char *text)
{
    if (!text || !*text) return NAN;
    if (o == HDR_PRESET) {
        static const char *const names[] = { "0", "xdr", "oled", "hdr400" };
        for (int i = 0; i < 4; i++) if (!strcmp(text, names[i])) return (float)i;
        return NAN;
    }
    char *end = NULL;
    float v = strtof(text, &end);
    if (end == text || *end || !isfinite(v) || v < 0) return NAN;
    if (o == HDR_HUD && v == 1) return 200; // `1`: on, at the brightness meant for it
    if (v == 0 && hdr_options[o].unset == 0) return 0; // off, below `least` or not
    return fminf(fmaxf(v, hdr_options[o].least), hdr_options[o].most);
}

// What preset `p` makes of option `o`; NAN where it has no say. xdr leaves the peak to macOS, because a built-in XDR
// screen's headroom moves with its brightness. A desktop OLED holds about 800 nits on the small bright parts of a picture;
// a DisplayHDR 400 screen promises 400, and its black is a dark grey. Those two get the tone mapper too: far less room than
// the title's 1000 nits, so a cap alone would flatten clouds.
static float hdr_preset(int p, enum hdr_option_id o)
{
    switch (o) {
    case HDR_CAP: return p ? 1 : NAN;
    case HDR_TONE: return p >= 2 ? 1 : NAN;
    case HDR_HUD: return p ? 200 : NAN;
    case HDR_PEAK: return p == 2 ? 800 : p == 3 ? 400 : NAN;
    case HDR_BLACK: return p == 3 ? 0.1f : NAN;
    default: return NAN;
    }
}

// What the settings menu asks while the title runs, in thousandths and one more; 0: nothing, as the environment says.
static _Atomic uint32_t hdr_menu[HDR_OPTIONS];

// Whether HDR10 output is asked for: by the settings menu, else by `WINMAC_HDR` (any value but 0). The title takes HDR or SDR
// once, when its graphics start, so hdr_headroom asks this once.
static int hdr_asked(void)
{
    uint32_t menu = atomic_load_explicit(&hdr_menu[HDR_OUTPUT], memory_order_relaxed);
    const char *e = getenv("WINMAC_HDR");
    return menu ? menu > 1 : e && strcmp(e, "0");
}

// The menu turned HDR off in a title that started with it, and the title could not be hooked to change to SDR itself
// (hdr.rs, title_switches). The title goes on drawing HDR10, so the present pass brings its
// white to SDR white and rolls off what is over it. The next start is in the title's own SDR.
static int hdr_shown_off(void) { return atomic_load_explicit(&hdr_menu[HDR_OUTPUT], memory_order_relaxed) == 1; }

// Option `o` as it stands now.
static float hdr_option(enum hdr_option_id o)
{
    static float env[HDR_OPTIONS];
    static _Atomic int read[HDR_OPTIONS];
    uint32_t menu = atomic_load_explicit(&hdr_menu[o], memory_order_relaxed);
    if (menu) return (float)(menu - 1) / 1000.0f;
    if (!atomic_load_explicit(&read[o], memory_order_acquire)) {
        env[o] = hdr_option_parse(o, getenv(hdr_options[o].name));
        atomic_store_explicit(&read[o], 1, memory_order_release);
    }
    if (!isnan(env[o])) return env[o];
    float made = o == HDR_PRESET ? NAN : hdr_preset((int)hdr_option(HDR_PRESET), o);
    if (!isnan(made)) return made;
    return hdr_options[o].unset;
}

// The paper white of the picture shown, in nits.
static float hdr_scene_white(void) { return hdr_option(HDR_WHITE) > 0 ? hdr_option(HDR_WHITE) : hdr_option(HDR_TITLE_WHITE); }

// What the light of the title's HUD layer is multiplied by before the title puts it over the scene; 1: left alone. The layer
// holds eight bits up to the title's white, so it can only be made darker than the scene's paper white, never brighter.
static float hdr_hud_factor(void)
{
    float nits = hdr_option(HDR_HUD);
    return nits > 0 && !hdr_shown_off() ? fminf(nits / hdr_scene_white(), 1.0f) : 1.0f;
}

// The present pass's constants, as HdrPicture in hdr-picture.h; light in units of 10000 nits.
struct hdr_picture {
    float cap;        // nothing brighter; 0: no cap
    float tone;       // the brightest the title draws, rolled off to `peak`; 0: no tone mapping
    float peak;       // the brightest the screen shows now
    float gain;       // all light times this
    float black;      // the darkest the screen shows
    float saturation; // 1: as it is
    float split;      // 1: the left half as it is
    float hud;        // the white of a HUD plane of its own, in place of WINMAC_HDR_PAPER_WHITE; 0: that
    float shadows;    // light far under 2 % of SDR white is shown at up to 1 + this many times
};

// `headroom`: what the screen shows now over SDR white, 0 while it is not known. `white`: the nits SDR white counts as.
// `title_peak`: the nits the title was told. Returns whether anything is asked.
static int hdr_picture_now(struct hdr_picture *h, float headroom, float white, float title_peak)
{
    memset(h, 0, sizeof(*h));
    h->shadows = hdr_option(HDR_SHADOWS);
    if (hdr_shown_off()) {
        h->gain = white / hdr_option(HDR_TITLE_WHITE);
        h->tone = fmaxf(title_peak, 1000.0f) * h->gain / 10000.0f;
        h->cap = h->peak = white / 10000.0f;
        h->saturation = 1;
        return 1;
    }
    float peak = headroom >= 1 ? headroom * white : 0;
    float set = hdr_option(HDR_PEAK);
    if (set > 0) peak = peak > 0 ? fminf(peak, set) : set;
    if (hdr_option(HDR_CAP) != 0 || set > 0) h->cap = peak / 10000.0f;
    h->gain = hdr_scene_white() / hdr_option(HDR_TITLE_WHITE);
    // The title's curve ends at 1000 nits until its own HDR sliders move, whatever it is told. The gain moves that end too.
    if (hdr_option(HDR_TONE) != 0 && peak > 0) {
        h->tone = fmaxf(title_peak, 1000.0f) * h->gain / 10000.0f;
        h->peak = peak / 10000.0f;
    }
    h->black = hdr_option(HDR_BLACK) / 10000.0f;
    h->saturation = hdr_option(HDR_SATURATION) / 100.0f;
    h->hud = hdr_option(HDR_HUD) / 10000.0f;
    h->split = hdr_option(HDR_SPLIT);
    return hdr_option(HDR_CAP) != 0 || hdr_option(HDR_TONE) != 0 || set > 0 || h->gain != 1 || h->black > 0 || h->saturation != 1 || h->shadows > 0
        || (h->split > 0 && h->hud > 0);
}

// The headroom goes toward what the screen says over about a quarter of a second, so a change of the screen's brightness
// does not show as a step. `from` 0: nothing known before.
static float hdr_ease(float from, float to, double seconds)
{
    if (from < 1 || to < 1) return to;
    float next = from + (to - from) * (1 - expf(-(float)seconds / 0.25f));
    return fabsf(next - to) < 0.002f * to ? to : next;
}
