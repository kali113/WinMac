// Marks on a texture of unsigned numbers (src/descriptor/metal.rs tests), as the title's programs make them: ud.y threads
// for each texel of texture ud.x (a heap slot), each of which sets one bit of its own with an atomic operation. Every
// texel ends with its low ud.y bits set. An array view, whatever the converter makes of a plain 2D one.
cbuffer U : register(b0) { uint4 ud; };
[numthreads(8, 8, 1)]
void main(uint2 at : SV_DispatchThreadID)
{
    RWTexture2DArray<uint> marked = ResourceDescriptorHeap[ud.x];
    InterlockedOr(marked[uint3(at.x / ud.y, at.y, 0)], 1u << (at.x % ud.y));
}
