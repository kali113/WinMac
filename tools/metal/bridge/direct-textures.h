// Textures over a shared buffer's own bytes (WINMAC_DIRECT_TEXTURES, winmac-gpu metal/direct.rs), by call 21's ops
// from 3 on (a bridge without them answers `ok` 0, and the switch says so and stays off):
// 3: a shared, untracked placement heap of `size` bytes with one buffer over all of it, zeroed and resident. Out:
//    `handle` the buffer's (which holds the heap), `resource_id` its GPU address, `offset` its CPU address.
//    Releasing the handle takes the heap out of the residency set.
// 4: a texture of the description over the bytes from `offset` on of the buffer `heap`, one that 3 made (`handle`,
//    `resource_id` out): shared storage, kept in the plain order the processor can write (never "GPU optimised").
// 5: the `size` and `align` such a texture takes.
// 6, 7: the start-up check, in a small heap of its own with a queue of its own, waited for. The texture stands
//    DIRECT_GUARD bytes into a region of 0xEE that ends DIRECT_GUARD bytes behind it. In: `heap` and `offset` the
//    address and length of the bytes to read, `handle` and `resource_id` those of the bytes to write.
//    6: every level's plain rows (tightly packed, one level after the other) go in by the GPU; the region comes out.
//    7: the texture's own bytes go in by the processor; every level's plain rows come out by the GPU.
struct placed_args { u64 op, heap, offset, size, align, type, format, width, height, depth, layers, levels, samples, usage, ok, handle, resource_id; };
#define DIRECT_GUARD 256

static id<MTLHeap> direct_heap(NSUInteger size, id<MTLBuffer> *whole)
{
    MTLHeapDescriptor *hd = [MTLHeapDescriptor new];
    hd.type = MTLHeapTypePlacement;
    hd.storageMode = MTLStorageModeShared;
    hd.cpuCacheMode = MTLCPUCacheModeDefaultCache;
    hd.hazardTrackingMode = MTLHazardTrackingModeUntracked;
    hd.size = size;
    id<MTLHeap> h = [device newHeapWithDescriptor:hd];
    MTLResourceOptions opts = MTLResourceStorageModeShared | MTLResourceHazardTrackingModeUntracked;
    *whole = [h newBufferWithLength:size options:opts offset:0];
    return *whole ? h : nil;
}

static MTLTextureDescriptor *direct_descriptor(const struct placed_args *a)
{
    MTLTextureDescriptor *d = [MTLTextureDescriptor new];
    d.textureType = MTLTextureType2D;
    d.pixelFormat = (MTLPixelFormat)a->format;
    d.width = a->width;
    d.height = a->height;
    d.mipmapLevelCount = a->levels ? a->levels : 1;
    d.usage = (MTLTextureUsage)a->usage;
    d.storageMode = MTLStorageModeShared;
    d.cpuCacheMode = MTLCPUCacheModeDefaultCache;
    d.hazardTrackingMode = MTLHazardTrackingModeUntracked;
    d.allowGPUOptimizedContents = NO;
    return d;
}

// Rows between the texture's levels and `rows`, one level after the other; false if they do not fit `len` bytes.
static bool direct_blit(id<MTLTexture> t, id<MTLBuffer> rows, NSUInteger len, NSUInteger block, bool in)
{
    id<MTLCommandBuffer> c = [[device newCommandQueue] commandBuffer];
    id<MTLBlitCommandEncoder> e = [c blitCommandEncoder];
    NSUInteger at = 0;
    bool fits = e != nil;
    for (NSUInteger m = 0; fits && m < t.mipmapLevelCount; m++) {
        NSUInteger w = MAX(1, t.width >> m), h = MAX(1, t.height >> m);
        NSUInteger pitch = (w + 3) / 4 * block, bytes = (h + 3) / 4 * pitch;
        fits = at + bytes <= len;
        if (fits && in)
            [e copyFromBuffer:rows sourceOffset:at sourceBytesPerRow:pitch sourceBytesPerImage:bytes
                   sourceSize:MTLSizeMake(w, h, 1) toTexture:t destinationSlice:0 destinationLevel:m
            destinationOrigin:MTLOriginMake(0, 0, 0)];
        else if (fits)
            [e copyFromTexture:t sourceSlice:0 sourceLevel:m sourceOrigin:MTLOriginMake(0, 0, 0)
                    sourceSize:MTLSizeMake(w, h, 1) toBuffer:rows destinationOffset:at
        destinationBytesPerRow:pitch destinationBytesPerImage:bytes];
        at += bytes;
    }
    [e endEncoding];
    if (!fits) return false;
    [c commit];
    [c waitUntilCompleted];
    return c.status == MTLCommandBufferStatusCompleted;
}

static bool direct_check(const struct placed_args *a, MTLTextureDescriptor *d, NSUInteger size)
{
    const void *from = (const void *)(uintptr_t)a->heap;
    void *to = (void *)(uintptr_t)a->handle;
    NSUInteger from_len = a->offset, to_len = a->resource_id, block = a->align;
    bool in = a->op == 6;
    if (!from || !to || !from_len || !to_len || !block) return false;
    NSUInteger region = size + 2 * DIRECT_GUARD;
    if (in ? to_len != region : from_len != size) return false;
    id<MTLBuffer> whole = nil;
    id<MTLHeap> h = direct_heap((region + 0xffff) & ~(NSUInteger)0xffff, &whole);
    if (!h) return false;
    memset(whole.contents, 0xee, region);
    if (!in) memcpy((char *)whole.contents + DIRECT_GUARD, from, from_len);
    id<MTLTexture> t = [h newTextureWithDescriptor:d offset:DIRECT_GUARD];
    NSUInteger rows_len = in ? from_len : to_len;
    id<MTLBuffer> rows = in ? [device newBufferWithBytes:from length:rows_len options:MTLResourceStorageModeShared]
                            : [device newBufferWithLength:rows_len options:MTLResourceStorageModeShared];
    if (!t || !rows || !direct_blit(t, rows, rows_len, block, in)) return false;
    memcpy(to, in ? whole.contents : rows.contents, to_len);
    return true;
}

static void direct_textures(struct placed_args *a)
{
    a->ok = 0;
    if (a->op == 3) {
        id<MTLBuffer> b = nil;
        id<MTLHeap> h = direct_heap(a->size, &b);
        // The pages are shown in the title's memory by mach_vm_remap.
        if (!h || ((uintptr_t)b.contents & 0x3fff)) return;
        h.label = @"direct textures";
        memset(b.contents, 0, a->size);
        make_resident(h);
        atomic_fetch_add(&placed_heaps, 1);
        atomic_fetch_add(&placed_heap_bytes, (long long)h.size);
        a->resource_id = b.gpuAddress;
        a->offset = (u64)(uintptr_t)b.contents;
        a->handle = hand_out(b);
        a->ok = 1;
        return;
    }
    if (a->op > 7 || !device.supportsBCTextureCompression) return;
    MTLTextureDescriptor *d = direct_descriptor(a);
    MTLSizeAndAlign sa = [device heapTextureSizeAndAlignWithDescriptor:d];
    if (sa.size == 0 || sa.align == 0) return;
    if (a->op >= 6) {
        a->ok = sa.align <= DIRECT_GUARD && direct_check(a, d, sa.size);
        return;
    }
    a->size = sa.size;
    a->align = sa.align;
    if (a->op == 4) {
        id<MTLBuffer> b = OBJ(a->heap);
        id<MTLHeap> h = b.heap;
        if (h.type != MTLHeapTypePlacement || a->offset % sa.align || a->offset + sa.size > b.length) return;
        id<MTLTexture> t = [h newTextureWithDescriptor:d offset:a->offset];
        if (!t) return;
        a->resource_id = t.gpuResourceID._impl;
        a->handle = hand_out(t);
    }
    a->ok = 1;
}

// A released object: op 3's buffer takes its heap out of the residency set.
static void direct_released(id object)
{
    if (![object conformsToProtocol:@protocol(MTLBuffer)]) return;
    id<MTLHeap> h = ((id<MTLBuffer>)object).heap;
    if (!h || h.type != MTLHeapTypePlacement) return;
    unresident(h);
    atomic_fetch_sub(&placed_heaps, 1);
    atomic_fetch_sub(&placed_heap_bytes, (long long)h.size);
}
