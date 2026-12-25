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
    HDR_OPTIONS
};

// A number outside `least` to `most` is held to them. `unset`: the value with nothing asked.
static const struct { const char *name; float least, most, unset; } hdr_options[HDR_OPTIONS] = {
    [HDR_CAP] = { "WINMAC_HDR_CAP", 0, 1, 0 },
    [HDR_TONE] = { "WINMAC_HDR_TONE_MAP", 0, 1, 0 },
};

// The number `text` asks for option `o`. NAN: none, or not one.
static float hdr_option_parse(enum hdr_option_id o, const char *text)
{
    if (!text || !*text) return NAN;
    char *end = NULL;
    float v = strtof(text, &end);
    if (end == text || *end || !isfinite(v) || v < 0) return NAN;
    return fminf(fmaxf(v, hdr_options[o].least), hdr_options[o].most);
}

// Option `o` as it stands now.
static float hdr_option(enum hdr_option_id o)
{
    static float env[HDR_OPTIONS];
    static _Atomic int read[HDR_OPTIONS];
    if (!atomic_load_explicit(&read[o], memory_order_acquire)) {
        env[o] = hdr_option_parse(o, getenv(hdr_options[o].name));
        atomic_store_explicit(&read[o], 1, memory_order_release);
    }
    if (!isnan(env[o])) return env[o];
    return hdr_options[o].unset;
}

// The present pass's constants, as HdrPicture in hdr-picture.h; light in units of 10000 nits.
struct hdr_picture {
    float cap;        // nothing brighter; 0: no cap
    float tone;       // the brightest the title draws, rolled off to `peak`; 0: no tone mapping
    float peak;       // the brightest the screen shows now
};

// `headroom`: what the screen shows now over SDR white, 0 while it is not known. `white`: the nits SDR white counts as.
// `title_peak`: the nits the title was told. Returns whether anything is asked.
static int hdr_picture_now(struct hdr_picture *h, float headroom, float white, float title_peak)
{
    memset(h, 0, sizeof(*h));
    float peak = headroom >= 1 ? headroom * white : 0;
    if (hdr_option(HDR_CAP) != 0) h->cap = peak / 10000.0f;
    // The title's curve ends at 1000 nits until its own HDR sliders move, whatever it is told.
    if (hdr_option(HDR_TONE) != 0 && peak > 0) {
        h->tone = fmaxf(title_peak, 1000.0f) / 10000.0f;
        h->peak = peak / 10000.0f;
    }
    return hdr_option(HDR_CAP) != 0 || hdr_option(HDR_TONE) != 0;
}

// The headroom goes toward what the screen says over about a quarter of a second, so a change of the screen's brightness
// does not show as a step. `from` 0: nothing known before.
static float hdr_ease(float from, float to, double seconds)
{
    if (from < 1 || to < 1) return to;
    float next = from + (to - from) * (1 - expf(-(float)seconds / 0.25f));
    return fabsf(next - to) < 0.002f * to ? to : next;
}
