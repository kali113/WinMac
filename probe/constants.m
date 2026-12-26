// Constants of a heap entry read four ways on a Metal device: as raw memory without and with a bounds check (as the
// translations read them now), and as constant memory with WINMAC_FAST_CONSTANTS' checks and without any. The numbers
// must agree; the times are this machine's.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>

typedef struct { uint64_t gpu, view, bytes; } Entry;
enum { VIEWS = 700, READABLE = 700, THREADS = 1 << 20, TIMES = 15 };

// How the reads stand in the program.
enum { STRAIGHT, AFTER_A_WRITE, LOOP_WITH_WRITES, UNDER_A_BRANCH, SHAPES };
static const char *const shapes[] = { "straight", "after a write", "loop with writes", "under a branch" };

static NSString *source(int rows, int shape)
{
    NSMutableString *s = [NSMutableString stringWithString:
        @"#include <metal_stdlib>\nusing namespace metal;\n"
        "struct R { const device uint *p; ulong view; ulong bytes; };\n"
        "struct C { constant uint4 *p; ulong view; ulong bytes; };\n"];
    NSArray *names = @[@"raw", @"raw_checked", @"fast", @"fast_unchecked"];
    for (int v = 0; v < 4; v++) {
        [s appendFormat:@"kernel void %@(constant %s *heap [[buffer(0)]], constant uint &slot [[buffer(1)]], "
                         "device uint *out [[buffer(2)]], uint id [[thread_position_in_grid]]) {\n"
                         "  uint bytes = uint(heap[slot].bytes); uint x = id;\n", names[v], v < 2 ? "R" : "C"];
        if (v < 2) [s appendString:@"  const device uint *p = heap[slot].p;\n"];
        else if (v == 2) [s appendFormat:@"  constant uint4 *p = heap[select(slot, %du, bytes == 0)].p;\n", READABLE];
        else [s appendString:@"  constant uint4 *p = heap[slot].p;\n"];
        if (shape == AFTER_A_WRITE) [s appendString:@"  out[id ^ 1] = x;\n"];
        if (shape == LOOP_WITH_WRITES) [s appendString:@"  for (uint i = 0; i < 8; i++) {\n"];
        if (shape == UNDER_A_BRANCH) [s appendString:@"  if ((id * 0x9E3779B1u) >> 31) {\n"];
        for (int r = 0; r < rows; r++) {
            if (v == 2) [s appendFormat:@"  uint4 q%d = p[bytes > %du ? %du : 0u];\n", r, 16 * r, r];
            if (v == 3) [s appendFormat:@"  uint4 q%d = p[%d];\n", r, r];
            for (int k = 0; k < 4; k++) {
                int d = 4 * r + k;
                if (v == 0) [s appendFormat:@"  x = (x ^ p[%d]) * 0x01000193u;\n", d];
                if (v == 1) [s appendFormat:@"  x = (x ^ (bytes >= %du ? p[%d] : 0u)) * 0x01000193u;\n", 4 * d + 4, d];
                if (v == 2) [s appendFormat:@"  x = (x ^ (bytes > %du ? q%d[%d] : 0u)) * 0x01000193u;\n", 4 * d + 3, r, k];
                if (v == 3) [s appendFormat:@"  x = (x ^ q%d[%d]) * 0x01000193u;\n", r, k];
            }
        }
        if (shape == LOOP_WITH_WRITES) [s appendString:@"  out[id] = x; }\n"];
        if (shape == UNDER_A_BRANCH) [s appendString:@"  }\n"];
        [s appendString:@"  out[id] = x;\n}\n"];
    }
    return s;
}

static int by(const void *a, const void *b) { double x = *(double *)a, y = *(double *)b; return x < y ? -1 : x > y; }

int main(void)
{
    @autoreleasepool {
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        printf("device %s, argument buffers tier %ld\n", dev.name.UTF8String, (long)dev.argumentBuffersSupport + 1);
        id<MTLCommandQueue> queue = [dev newCommandQueue];
        NSArray *names = @[@"raw", @"raw_checked", @"fast", @"fast_unchecked"];
        id<MTLBuffer> data = [dev newBufferWithLength:1 << 20 options:MTLResourceStorageModeShared];
        uint32_t *words = data.contents;
        for (int i = 0; i < 1 << 18; i++) words[i] = i * 0x9E3779B1u | 1;
        // View v has v dwords (0: an empty entry, no address); the last holds everything.
        id<MTLBuffer> heap = [dev newBufferWithLength:sizeof(Entry) * (VIEWS + 1) options:MTLResourceStorageModeShared];
        Entry *e = heap.contents;
        for (int v = 1; v < VIEWS; v++) e[v] = (Entry){ data.gpuAddress + 16 * v, 0, 4 * v };
        e[VIEWS - 1].bytes = 4096;
        e[READABLE] = (Entry){ heap.gpuAddress, 0, 0 };
        id<MTLBuffer> out = [dev newBufferWithLength:4 * THREADS options:MTLResourceStorageModeShared];
        int bad = 0;
        for (int shape = 0; shape < SHAPES; shape++)
        for (int rows = 16; rows <= 64; rows *= 4) {
            printf("-- %s\n", shapes[shape]);
            NSError *err = nil;
            id<MTLLibrary> lib = [dev newLibraryWithSource:source(rows, shape) options:nil error:&err];
            if (!lib) { printf("no library: %s\n", err.description.UTF8String); return 1; }
            NSMutableArray<id<MTLComputePipelineState>> *pso = [NSMutableArray array];
            for (int v = 0; v < 4; v++) {
                id<MTLComputePipelineState> made =
                    [dev newComputePipelineStateWithFunction:[lib newFunctionWithName:names[v]] error:&err];
                if (made) [pso addObject:made];
                else { printf("no pipeline: %s\n", err.description.UTF8String); return 1; }
            }
            double (^run)(int, uint32_t, int) = ^double(int v, uint32_t slot, int threads) {
                id<MTLCommandBuffer> cb = [queue commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
                [enc setComputePipelineState:pso[v]];
                [enc setBuffer:heap offset:0 atIndex:0];
                [enc setBytes:&slot length:4 atIndex:1];
                [enc setBuffer:out offset:0 atIndex:2];
                [enc useResource:data usage:MTLResourceUsageRead];
                [enc useResource:heap usage:MTLResourceUsageRead];
                [enc dispatchThreads:MTLSizeMake(threads, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
                [enc endEncoding];
                [cb commit];
                [cb waitUntilCompleted];
                if (cb.error) { printf("%s of view %u: %s\n", [names[v] UTF8String], slot, cb.error.description.UTF8String); exit(1); }
                return (cb.GPUEndTime - cb.GPUStartTime) * 1e3;
            };
            // Every length: fast reads what a checked raw read does.
            for (uint32_t slot = 0; slot < VIEWS && shape != AFTER_A_WRITE; slot += shape ? 7 : 1) {
                uint32_t want[64];
                run(1, slot, 64);
                memcpy(want, out.contents, sizeof want);
                memset(out.contents, 0, sizeof want);
                run(2, slot, 64);
                if (memcmp(want, out.contents, sizeof want)) { bad++; printf("rows %d: view %u differs\n", rows, slot); }
            }
            double t[4][TIMES];
            for (int n = -3; n < TIMES; n++)
                for (int k = 0; k < 4; k++) {
                    int v = n & 1 ? 3 - k : k;
                    double ms = run(v, VIEWS - 1, THREADS);
                    if (n >= 0) t[v][n] = ms;
                }
            for (int v = 0; v < 4; v++) {
                qsort(t[v], TIMES, sizeof(double), by);
                printf("rows %2d  %-15s median %7.3f ms  (lowest %.3f, highest %.3f)\n", rows, [names[v] UTF8String],
                       t[v][TIMES / 2], t[v][0], t[v][TIMES - 1]);
            }
        }
        printf(bad ? "DIFFERENT NUMBERS: %d\n" : "the same numbers for every length\n", bad);
        return bad != 0;
    }
}
