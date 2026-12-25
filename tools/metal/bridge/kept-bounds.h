// A compute pipeline whose `kind` has KEEP_BOUNDS is converted with bounds checks (compatibility flag 1) where
// WINMAC_METAL_BOUNDS leaves them out: its program reads past the end of a view and counts on the zeros D3D12 gives.
// Set per thread by the pipeline entries and read by ir_compat_flags, which the IR cache's key and the converter pool
// take their flags from.
#pragma once
#define KEEP_BOUNDS (1ull << 36)
static _Thread_local int keep_bounds;
