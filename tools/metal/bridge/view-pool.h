// WINMAC_METAL_VIEW_POOL=1: texture views and typed buffer views that only shaders read (their resource id goes into a
// heap entry) are places in MTLTextureViewPool objects, not an MTLTexture each. A place is written over when it is taken
// again: no object is made or freed for a view. macOS 26 or newer with Metal 4; anything a pool does not take is made as before.
// The PE side asks for one view at a time with `ok` = VIEW_ID_ONLY and gives it back by its handle (view-slots.h), once no
// submission can still read it, as it does an object's.
#pragma once
#include "view-slots.h"

#define VIEW_ID_ONLY 2ull

#if WINMAC_HAVE_MTL4
static os_unfair_lock view_pool_lock = OS_UNFAIR_LOCK_INIT;
static struct view_slots view_slots;
static id view_pools[VIEW_POOLS_MAX]; // id<MTLTextureViewPool>
static int view_pools_refused;        // a pool could not be made: every view is an object from then on
// What each place shows, retained: a pool keeps no hold of the texture or buffer behind a view, an MTLTexture view does.
static void *view_parents[VIEW_SLOTS_MAX];
static u64 view_pool_live, view_pool_most, view_pool_made;

// The pool of `slot`, made with its first view; nil if Metal makes none. Under the lock.
API_AVAILABLE(macos(26.0))
static id<MTLTextureViewPool> view_pool_locked(uint32_t slot)
{
    uint32_t at = slot >> VIEW_POOL_BITS;
    if (!view_pools[at] && !view_pools_refused) {
        MTLResourceViewPoolDescriptor *d = [MTLResourceViewPoolDescriptor new];
        d.resourceViewCount = VIEW_POOL_SIZE;
        d.label = @"texture views";
        NSError *err = nil;
        // Metal's own checks stop the process where the device has no Metal 4 (virtual machines).
        int metal4 = [device supportsFamily:MTLGPUFamilyMetal4];
        if (metal4) view_pools[at] = [device newTextureViewPoolWithDescriptor:d error:&err];
        if (view_pools[at]) {
            fprintf(stderr, "winmac_metal: texture view pool %u of %d views made (WINMAC_METAL_VIEW_POOL)\n", at + 1, VIEW_POOL_SIZE);
        } else {
            view_pools_refused = 1;
            fprintf(stderr, "winmac_metal: no texture view pool (%s): views are made as objects\n",
                    !metal4 ? "this device has no Metal 4" : err ? err.localizedDescription.UTF8String : "no reason given");
        }
    }
    return view_pools[at];
}

// Takes a place for a view of `parent` that `put` writes; its handle, or 0 with nothing taken. The lock covers `put` too:
// Metal's documents do not say that two threads may write one pool, and the descriptors are used again.
API_AVAILABLE(macos(26.0))
static u64 view_pool_take(id parent, u64 *resource_id, MTLResourceID (^put)(id<MTLTextureViewPool> pool, NSUInteger at))
{
    u64 handle = 0;
    os_unfair_lock_lock(&view_pool_lock);
    int64_t slot = view_pools_refused ? -1 : view_slots_take(&view_slots);
    if (slot >= 0) {
        id<MTLTextureViewPool> pool = view_pool_locked((uint32_t)slot);
        u64 view = pool ? put(pool, (NSUInteger)slot & (VIEW_POOL_SIZE - 1))._impl : 0;
        if (view) {
            view_parents[slot] = (__bridge_retained void *)parent;
            *resource_id = view;
            handle = view_slot_handle((uint32_t)slot);
            view_pool_made++;
            if (++view_pool_live > view_pool_most) view_pool_most = view_pool_live;
        } else {
            view_slots_give(&view_slots, (uint32_t)slot);
        }
    }
    os_unfair_lock_unlock(&view_pool_lock);
    return handle;
}

// A view of `t` as make_view's arguments say it; 0 if it has to be an object.
static u64 view_pool_texture(id<MTLTexture> t, MTLPixelFormat format, MTLTextureType type, NSRange levels, NSRange slices,
                             MTLTextureSwizzleChannels swizzle, u64 *resource_id)
{
    if (@available(macOS 26.0, *)) {
        return view_pool_take(t, resource_id, ^MTLResourceID(id<MTLTextureViewPool> pool, NSUInteger at) {
            static MTLTextureViewDescriptor *d; // under the lock
            if (!d) d = [MTLTextureViewDescriptor new];
            d.pixelFormat = format;
            d.textureType = type;
            d.levelRange = levels;
            d.sliceRange = slices;
            d.swizzle = swizzle;
            return [pool setTextureView:t descriptor:d atIndex:at];
        });
    }
    return 0;
}

// A texture buffer over `b` from byte `offset`, `d` describing it; 0 if it has to be an object.
static u64 view_pool_buffer(id<MTLBuffer> b, MTLTextureDescriptor *d, NSUInteger offset, NSUInteger row, u64 *resource_id)
{
    if (@available(macOS 26.0, *)) {
        return view_pool_take(b, resource_id, ^MTLResourceID(id<MTLTextureViewPool> pool, NSUInteger at) {
            return [pool setTextureViewFromBuffer:b descriptor:d offset:offset bytesPerRow:row atIndex:at];
        });
    }
    return 0;
}

// Gives back the place `handle` names; 0 if it names an object. The place keeps its old words until it is taken again.
static int view_pool_release(u64 handle)
{
    int64_t slot = view_slot_of(handle);
    if (slot < 0) return 0;
    os_unfair_lock_lock(&view_pool_lock);
    void *parent = view_parents[slot];
    view_parents[slot] = NULL;
    if (parent) {
        view_slots_give(&view_slots, (uint32_t)slot);
        view_pool_live--;
    }
    os_unfair_lock_unlock(&view_pool_lock);
    if (parent) {
        int from_heap = [(__bridge id<MTLResource>)parent heap] != nil;
        CFRelease(parent);
        // This can have been the last hold of a texture in a heap: the hints about full heaps start over.
        if (from_heap) atomic_fetch_add_explicit(&tex_heap_free_gen, 1, memory_order_release);
    }
    return 1;
}

// With the memory lines (WINMAC_METAL_MEMLOG): how many views are places now, at most, and how many were written in all.
static void view_pool_say(void)
{
    os_unfair_lock_lock(&view_pool_lock);
    u64 live = view_pool_live, most = view_pool_most, made = view_pool_made;
    os_unfair_lock_unlock(&view_pool_lock);
    if (made) fprintf(stderr, "winmac_metal: texture view pools: %llu views now, %llu at most, %llu written since the start\n", live, most, made);
}
#else
static u64 view_pool_texture(id<MTLTexture> t, MTLPixelFormat format, MTLTextureType type, NSRange levels, NSRange slices,
                             MTLTextureSwizzleChannels swizzle, u64 *resource_id) { return 0; }
static u64 view_pool_buffer(id<MTLBuffer> b, MTLTextureDescriptor *d, NSUInteger offset, NSUInteger row, u64 *resource_id) { return 0; }
static int view_pool_release(u64 handle) { return 0; }
static void view_pool_say(void) {}
#endif
