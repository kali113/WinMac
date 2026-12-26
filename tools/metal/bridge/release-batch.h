// 32: releases a batch of handles in one Wine unix call (`WINMAC_METAL_RELEASE_BATCH=1`).
// Chunks Objective-C autorelease pools, batches residency removals under one lock hold,
// bumps `tex_heap_free_gen` once after the batch so `WINMAC_METAL_TEX_HEAP_CACHE=1` is not
// invalidated per handle, and runs `prune_empty_tex_heaps()` at most once per batch.
struct release_batch_args { u64 handles, count; };
static NTSTATUS release_batch(void *p)
{
    struct release_batch_args *a = p;
    if (!a->handles || !a->count) return 0;
    u64 t0 = pace_on() ? now_ns() : 0;
    const u64 *handles = (const u64 *)(uintptr_t)a->handles;
    u64 count = a->count;
    int any_heap_tex = 0;
    u64 heap_count = 0;

    for (u64 base = 0; base < count; base += 256) {
        u64 end = base + 256;
        if (end > count) end = count;
        @autoreleasepool {
            NSMutableArray<id<MTLAllocation>> *to_unres = nil;
            for (u64 i = base; i < end; i++) {
                u64 h = handles[i];
                if (!h) continue;
                conc_drop(h);
                (void)ps_take(h);
                shadowRelease(h);
                id object = (__bridge_transfer id)(void *)(uintptr_t)h;
                int from_heap = [object conformsToProtocol:@protocol(MTLResource)] && [(id<MTLResource>)object heap] != nil;
                int is_tex = [object conformsToProtocol:@protocol(MTLTexture)];
                int is_view = is_tex && (((id<MTLTexture>)object).parentTexture != nil || ((id<MTLTexture>)object).buffer != nil);
                if (!from_heap && !is_view && [object conformsToProtocol:@protocol(MTLAllocation)]) {
                    if (!to_unres) to_unres = [NSMutableArray arrayWithCapacity:32];
                    [to_unres addObject:(id<MTLAllocation>)object];
                }
                if ([object conformsToProtocol:@protocol(MTLHeap)] && ((id<MTLHeap>)object).type == MTLHeapTypePlacement) {
                    atomic_fetch_sub(&placed_heaps, 1);
                    atomic_fetch_sub(&placed_heap_bytes, (long long)((id<MTLHeap>)object).size);
                }
                if (!from_heap) {
                    if ([object conformsToProtocol:@protocol(MTLBuffer)]) {
                        u64 n = ((id<MTLBuffer>)object).length;
                        atomic_fetch_sub([((id<MTLBuffer>)object).label isEqualToString:@"w"] ? &mem_wrap : &mem_buf, (long long)n);
                    } else if (is_tex && !is_view) {
                        atomic_fetch_sub(&mem_tex, (long long)((id<MTLTexture>)object).allocatedSize);
                    }
                }
                if (from_heap) {
                    heap_count++;
                    if (is_tex) any_heap_tex = 1;
                }
                object = nil;
            }
            if (to_unres && to_unres.count > 0) {
                if (res_queue_on()) {
                    os_unfair_lock_lock(&pend_lock);
                    for (id<MTLAllocation> al in to_unres) {
                        if ([pend_add containsObject:al]) {
                            [pend_add removeObject:al];
                        } else {
                            if (!pend_remove) pend_remove = [NSMutableArray new];
                            [pend_remove addObject:al];
                        }
                    }
                    os_unfair_lock_unlock(&pend_lock);
                } else {
                    os_unfair_lock_lock(&residency_lock);
                    residency_batch_remove(residency, to_unres);
                    residency_dirty = 1;
                    os_unfair_lock_unlock(&residency_lock);
                }
            }
        }
    }

    if (any_heap_tex) {
        atomic_fetch_add_explicit(&tex_heap_free_gen, 1, memory_order_release);
    }
    if (heap_count > 0) {
        static _Atomic u64 batch_heap_releases = 0;
        static _Atomic u64 batch_last_prune_ns = 0;
        u64 prev = atomic_fetch_add(&batch_heap_releases, heap_count);
        u64 now = now_ns(), last = atomic_load(&batch_last_prune_ns);
        if ((prev + heap_count) / 256 != prev / 256 || now - last > 1000000000ull) {
            atomic_store(&batch_last_prune_ns, now);
            @autoreleasepool {
                prune_empty_tex_heaps();
            }
        }
    }
    if (t0) pace_note(&pace_release, now_ns() - t0);
    return 0;
}
