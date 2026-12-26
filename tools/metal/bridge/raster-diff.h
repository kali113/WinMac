// WINMAC_METAL_RASTER_DIFF=1 (off unless set): of a raster state's five setters only those whose words changed
// are called. A raster command brings seven words for five independent settings of the encoder (cull, winding,
// fill, depth bias with its slope and clamp, depth clip); most changes are of one of them. An encoder without
// a raster state yet gets all five, as without the switch.
// Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
enum { RASTER_CULL = 1, RASTER_WINDING = 2, RASTER_FILL = 4, RASTER_BIAS = 8, RASTER_CLIP = 16, RASTER_ALL = 31 };

static inline unsigned raster_changed(int has, const u64 *now, const u64 *next)
{
    if (!has) return RASTER_ALL;
    return (now[0] != next[0] ? RASTER_CULL : 0) | (now[1] != next[1] ? RASTER_WINDING : 0)
         | (now[2] != next[2] ? RASTER_FILL : 0)
         | (now[3] != next[3] || now[4] != next[4] || now[5] != next[5] ? RASTER_BIAS : 0)
         | (now[6] != next[6] ? RASTER_CLIP : 0);
}

static int raster_diff_on(void)
{
    static int on = -1;
    if (on < 0) { const char *e = getenv("WINMAC_METAL_RASTER_DIFF"); on = e && *e && strcmp(e, "0") != 0; }
    return on;
}

// What to set on the encoder for `next`: nothing where it is what stands.
static inline unsigned raster_to_set(int has, const u64 *now, const u64 *next)
{
    unsigned changed = raster_changed(has, now, next);
    return changed && !raster_diff_on() ? RASTER_ALL : changed;
}
