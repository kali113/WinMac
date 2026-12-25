// WINMAC_METALFX_FG_KEEP_FLOW: when the flow of one made frame (fg-settle.h) may take over what the one before left. Its
// newer picture is this one's older picture, so its small grey copies and its counts need not be made a second time.
// Plain C: tools/macos/tests/fg-kept.sh runs it anywhere.
#pragma once

typedef struct {
    const void *picture;      // the newer picture of the last flow, compared only
    unsigned long long frame; // the present it was for
} FGFlowKept;

// Only straight after that present. A present without a flow in between may have written the picture again (a seed, the
// other presenter), and it never carries the flow's number one before this one's.
static int fg_flow_same(const FGFlowKept *kept, const void *previous, unsigned long long frame)
{
    return kept->picture && kept->picture == previous && kept->frame + 1 == frame;
}
