// What a handle being released is (release_handle), asked of its class once: a conformance question walks the class's
// protocols by name in the Objective-C runtime, and the layer lets go of a view for each one it makes.
enum { IS_RESOURCE = 1, IS_TEXTURE = 2, IS_BUFFER = 4, IS_HEAP = 8, IS_ALLOCATION = 16 };

static unsigned release_kind(id object)
{
    if (!object) return 0;
    // A class's address (its low 3 bits are 0, its high 16 too) over the six bits. Classes are never unloaded.
    static _Atomic u64 known[64];
    u64 cls = (u64)(uintptr_t)(__bridge void *)object_getClass(object);
    _Atomic u64 *slot = &known[(cls >> 4 ^ cls >> 10) & 63];
    u64 have = atomic_load_explicit(slot, memory_order_relaxed);
    if (have >> 6 == cls) return (unsigned)(have & 63);
    unsigned kind = 0;
    if ([object conformsToProtocol:@protocol(MTLResource)]) kind |= IS_RESOURCE;
    if ([object conformsToProtocol:@protocol(MTLTexture)]) kind |= IS_TEXTURE;
    if ([object conformsToProtocol:@protocol(MTLBuffer)]) kind |= IS_BUFFER;
    if ([object conformsToProtocol:@protocol(MTLHeap)]) kind |= IS_HEAP;
    if ([object conformsToProtocol:@protocol(MTLAllocation)]) kind |= IS_ALLOCATION;
    atomic_store_explicit(slot, cls << 6 | kind, memory_order_relaxed);
    return kind;
}
