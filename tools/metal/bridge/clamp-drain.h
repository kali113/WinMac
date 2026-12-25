// Which indirect compute dispatches run from the title's own arguments (WINMAC_METAL_DIRECT_INDIRECT_COMPUTE), and where
// one needs a new encoder first. Included by metal-bridge.sh for both command paths and the sizing of their scratch.
#pragma once

// Keep the sizing pass and the encoder on the same direct path. The input
// starts at the first operand after the K_INDIRECT header.
static inline int direct_dispatch(const u64 *o, int mode)
{
    return mode > 0 && o[0] == 2 && o[1] && o[4] == 1 && !o[5];
}

// Mode 5 is mode 1 but for the first indirect dispatch behind a drain: WINMAC_DRAIN_BEFORE names the program whose
// stale arguments make far scenery blink, so that one keeps its clamped copy. `drained` is set by K_DRAIN and taken by
// the next indirect dispatch that has records.
static inline int direct_behind(const u64 *o, int mode, int drained)
{
    return direct_dispatch(o, mode) && !(mode == 5 && drained);
}

static inline int takes_drain(const u64 *o)
{
    return o[0] == 2 && o[4];
}

enum indirect_fence { IND_NONE, IND_BARRIER, IND_SWITCH };
static inline enum indirect_fence indirect_fence_for(int mode, int barrier, int changed, u64 previous, u64 buffer)
{
    if (mode != 2 && mode != 3 && mode != 4) return IND_NONE;
    if (barrier) return IND_BARRIER;
    if (changed && (mode == 2 || (mode == 4 && previous != buffer))) return IND_SWITCH;
    return IND_NONE;
}
