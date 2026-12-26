// WINMAC_MTL4_PASS_REUSE=1 (off unless set): on the Metal 4 path a render pass with the same targets, actions, clear values
// and sizes as one before uses that one's descriptor again instead of making and filling a new one. A descriptor keeps its
// textures alive, so the ones that name a texture go when the layer releases it (release_handle).
#include "pass-table.h"

static struct pass_table pass_table;
static __strong id pass_descs[PASS_SLOTS]; // MTL4RenderPassDescriptor, never changed once kept
static os_unfair_lock pass_reuse_lock = OS_UNFAIR_LOCK_INIT;

static int pass_reuse_on(void)
{
    static dispatch_once_t once;
    static int on;
    dispatch_once(&once, ^{ const char *e = getenv("WINMAC_MTL4_PASS_REUSE"); on = e && !strcmp(e, "1"); });
    return on;
}

static void pass_reuse_gone(int slot) { pass_descs[slot] = nil; }

static void pass_reuse_release(u64 handle)
{
    if (!pass_reuse_on() || !pass_table_may_name(&pass_table, handle)) return;
    os_unfair_lock_lock(&pass_reuse_lock);
    pass_table_drop(&pass_table, handle, pass_reuse_gone);
    os_unfair_lock_unlock(&pass_reuse_lock);
}

// The descriptor of the pass of words `o`, kept or made by `make`; `flags` is what else `make` is told.
static id pass_reuse(const u64 *o, u64 flags, id (*make)(const u64 *o, u64 flags))
{
    if (!pass_reuse_on()) return make(o, flags);
    int kept = 0;
    os_unfair_lock_lock(&pass_reuse_lock);
    int slot = pass_table_slot(&pass_table, o, flags, &kept);
    if (!kept || !pass_descs[slot]) pass_descs[slot] = make(o, flags);
    id desc = pass_descs[slot];
    os_unfair_lock_unlock(&pass_reuse_lock);
    return desc;
}
