// A hint only: how long the GPU takes to sample a BC7 texture in shared placed memory against a private one, taken in turns.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <stdio.h>
#include <stdlib.h>
static int cmp(const void *a, const void *b) { double x = *(double *)a, y = *(double *)b; return x < y ? -1 : x > y; }
int main(void) { @autoreleasepool {
    id<MTLDevice> d = MTLCreateSystemDefaultDevice(); NSError *e = nil; enum { S = 2048, N = 16, R = 40 };
    id<MTLLibrary> l = [d newLibraryWithSource:@"#include <metal_stdlib>\nusing namespace metal;\n"
        "kernel void look(array<texture2d<float>, 16> t [[texture(0)]], device float4 *o [[buffer(0)]], constant uint &far [[buffer(1)]], uint2 p [[thread_position_in_grid]]) {\n"
        " constexpr sampler s(filter::linear, address::repeat); float4 c = 0; float2 uv = float2(p) / 1024;\n"
        " for (uint i = 0; i < 16; i++) { if (far) uv = fract(uv * 17.31 + float2(i * 0.37, i * 0.61)); c += t[i].sample(s, uv, level(0)); }\n"
        " if (c.x < -1) o[0] = c; }" options:nil error:&e];
    id<MTLComputePipelineState> p = [d newComputePipelineStateWithFunction:[l newFunctionWithName:@"look"] error:&e];
    if (!p) { printf("setup %s\n", e.localizedDescription.UTF8String); return 0; }
    MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBC7_RGBAUnorm width:S height:S mipmapped:NO];
    td.usage = MTLTextureUsageShaderRead; id<MTLCommandQueue> q = [d newCommandQueue];
    id<MTLBuffer> rows = [d newBufferWithLength:S * S options:0]; for (int i = 0; i < S * S; i++) ((unsigned char *)rows.contents)[i] = rand();
    NSMutableArray *kind[2] = { [NSMutableArray new], [NSMutableArray new] };
    MTLHeapDescriptor *hd = [MTLHeapDescriptor new]; hd.type = MTLHeapTypePlacement; hd.storageMode = MTLStorageModeShared; hd.size = (NSUInteger)N * S * S;
    id<MTLHeap> h = [d newHeapWithDescriptor:hd]; id<MTLCommandBuffer> up = [q commandBuffer]; id<MTLBlitCommandEncoder> b = [up blitCommandEncoder];
    for (int k = 0; k < 2; k++) for (int i = 0; i < N; i++) {
        td.storageMode = k ? MTLStorageModeShared : MTLStorageModePrivate; td.allowGPUOptimizedContents = !k;
        id<MTLTexture> t = k ? [h newTextureWithDescriptor:td offset:(NSUInteger)i * S * S] : [d newTextureWithDescriptor:td];
        if (!t) { printf("no texture %d\n", k); return 0; }
        [b copyFromBuffer:rows sourceOffset:0 sourceBytesPerRow:S * 4 sourceBytesPerImage:S * S sourceSize:MTLSizeMake(S, S, 1) toTexture:t destinationSlice:0 destinationLevel:0 destinationOrigin:MTLOriginMake(0, 0, 0)];
        [kind[k] addObject:t];
    }
    [b endEncoding]; [up commit]; [up waitUntilCompleted];
    id<MTLBuffer> o = [d newBufferWithLength:16 options:0];
    for (unsigned far = 0; far < 2; far++) {
        double ms[2][R];
        for (int r = -4; r < R; r++) for (int j = 0; j < 2; j++) { int k = (r & 1) ^ j; @autoreleasepool {
            id<MTLCommandBuffer> c = [q commandBuffer]; id<MTLComputeCommandEncoder> en = [c computeCommandEncoder];
            [en setComputePipelineState:p]; [en useHeap:h]; for (int i = 0; i < N; i++) [en setTexture:kind[k][i] atIndex:i];
            [en setBuffer:o offset:0 atIndex:0]; [en setBytes:&far length:4 atIndex:1];
            [en dispatchThreads:MTLSizeMake(1024, 1024, 1) threadsPerThreadgroup:MTLSizeMake(8, 8, 1)]; [en endEncoding]; [c commit]; [c waitUntilCompleted];
            if (r >= 0) ms[k][r] = (c.GPUEndTime - c.GPUStartTime) * 1e3; } }
        for (int k = 0; k < 2; k++) qsort(ms[k], R, 8, cmp);
        printf("TIME %s: private %.3f ms (%.3f to %.3f), shared and placed %.3f ms (%.3f to %.3f)\n", far ? "scattered" : "neighbouring",
               ms[0][R / 2], ms[0][R / 10], ms[0][R * 9 / 10], ms[1][R / 2], ms[1][R / 10], ms[1][R * 9 / 10]);
    }
} }
