// What two dispatches a character save against one dispatch a step, on this GPU. Made-up characters; the kernels of the
// steps are ours, plain ones, not the title's: what is compared is above all the cost of many small dispatches and waits.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <algorithm>
#include <chrono>
#include <cstring>
#include <fstream>
#include <iterator>
#include <string>
#include <vector>
typedef uint16_t u16; typedef uint32_t u32; typedef uint64_t u64;
static id<MTLDevice> device;
#include "character-graph.h"

static NSString *const STEPS = @R"MSL(
#include <metal_stdlib>
using namespace metal;
#pragma METAL fp contract(off)
struct S { device half *scratch; device const uchar *weights; device half *result; device const half *small; uint a[8]; };
static half quad(half4 v, half4 m) { half l = v.y * m.y, h = v.w * m.w; return fma(v.x, m.x, l) + fma(v.z, m.z, h); }
kernel void step0(constant S &s [[buffer(0)]], uint i [[thread_position_in_grid]]) { if (i < s.a[2]) { half v = s.small[i]; v = v == 0 ? half(0) : fmax(v, half(0)); s.scratch[s.a[0] + i] = fmin(v, half(1)); } }
kernel void step1(constant S &s [[buffer(0)]], uint i [[thread_position_in_grid]]) { if (i < s.a[2]) s.scratch[i] = 0; }
kernel void step2(constant S &s [[buffer(0)]], uint i [[thread_position_in_grid]]) {
    if (i >= s.a[3]) return;
    half v = s.scratch[s.a[1] + ((device const uint *)(s.weights + s.a[2]))[i]];
    if (s.a[4]) s.result[i] = v; else s.scratch[s.a[0] + i] = v; }
kernel void step3(constant S &s [[buffer(0)]], uint i [[thread_position_in_grid]]) { if (i < s.a[3]) s.scratch[s.a[0] + i] = s.scratch[s.a[1] + s.a[2] + i]; }
kernel void step4(constant S &s [[buffer(0)]], uint i [[thread_position_in_grid]]) {
    const uint in = s.a[3], out = s.a[4], quads = (in + 3) / 4;
    if (i >= out) return;
    device const half *w = (device const half *)(s.weights + s.a[2]), *v = s.scratch + s.a[1];
    half t[64];
    for (uint q = 0; q < 64; ++q) {
        t[q] = 0;
        if (q >= quads) continue;
        half4 x = 0, m = 0;
        for (uint k = 0; k < 4 && q * 4 + k < in; ++k) { x[k] = v[q * 4 + k]; m[k] = s.a[5] ? w[i * in + q * 4 + k] : w[(q * 4 + k) * out + i]; }
        t[q] = quad(x, m);
    }
    if (s.a[5]) for (uint n = 32; n; n /= 2) for (uint q = 0; q < n; ++q) t[q] = t[2 * q] + t[2 * q + 1];
    else for (uint n = 32; n; n /= 2) for (uint q = 0; q < n; ++q) t[q] = t[q] + t[q + n];
    s.scratch[s.a[0] + i] = t[0] + half(0); }
kernel void step5(constant S &s [[buffer(0)]], uint i [[thread_position_in_grid]]) { if (i < s.a[3] + s.a[4]) s.scratch[s.a[0] + i] = i < s.a[3] ? s.scratch[s.a[1] + i] : s.scratch[s.a[2] + i - s.a[3]]; }
kernel void step6(constant S &s [[buffer(0)]], uint i [[thread_position_in_grid]]) {
    if (i >= s.a[3]) return;
    half v = s.scratch[s.a[1] + s.a[2] + i];
    s.scratch[s.a[0] + i] = s.a[4] ? s.scratch[s.a[0] + i] + v : v; }
)MSL";

static std::vector<uint8_t> file(const std::string &n) { std::ifstream f(n, std::ios::binary); return { std::istreambuf_iterator<char>(f), std::istreambuf_iterator<char>() }; }
struct Character { id<MTLBuffer> plan, weights, input, trunk, result, small, scratch; std::vector<u32> steps; std::vector<u16> want; };
static id<MTLBuffer> buffer(const std::vector<uint8_t> &v) { return [device newBufferWithBytes:v.data() length:v.size() options:MTLResourceStorageModeShared]; }
static id<MTLBuffer> room(size_t n) { return [device newBufferWithLength:n options:MTLResourceStorageModeShared]; }
struct Bytes { u64 scratch, weights, result, small; u32 a[8]; };
static double ms_since(std::chrono::steady_clock::time_point t) { return std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - t).count(); }
static id<MTLComputePipelineState> kinds[7];

enum Way { TWO, LEVEL_BARRIERS, LEVEL_ENCODERS, SERIAL };
static const char *const NAMES[] = { "two dispatches", "a dispatch a step, a barrier after each level", "a dispatch a step, a new encoder for each level", "a dispatch a step, one after another (serial)" };
struct Times { double gpu, cpu; int wrong; };
static Times once(id<MTLCommandQueue> queue, const std::vector<Character *> &all, Way way, int rounds)
{
    @autoreleasepool {
        for (Character *c : all) memset(c->result.contents, 0xa3, c->result.length);
        id<MTLCommandBuffer> commands = [queue commandBufferWithUnretainedReferences];
        const auto start = std::chrono::steady_clock::now();
        __block id<MTLComputeCommandEncoder> e = nil;
        auto open = [&] {
            e = [commands computeCommandEncoderWithDispatchType:way == SERIAL ? MTLDispatchTypeSerial : MTLDispatchTypeConcurrent];
            for (Character *c : all) for (id<MTLBuffer> b : { c->plan, c->weights, c->input, c->trunk, c->result, c->small, c->scratch })
                [e useResource:b usage:MTLResourceUsageRead | MTLResourceUsageWrite];
        };
        open();
        for (int r = 0; r < rounds; r++) {
            if (way == TWO) {
                u64 words[6 * 32], *w = words;
                for (Character *c : all) { *w++ = c->plan.gpuAddress; *w++ = c->weights.gpuAddress; *w++ = c->input.gpuAddress; *w++ = c->trunk.gpuAddress; *w++ = c->result.gpuAddress; *w++ = c->want.size(); }
                character_graph_run(e, words, (int)all.size());
                continue;
            }
            for (Character *c : all) {
                u32 level = 0;
                for (size_t i = 0; i < c->steps.size(); i += 10) {
                    const u32 *s = &c->steps[i];
                    if (s[1] != level) {
                        level = s[1];
                        if (way == LEVEL_ENCODERS) { [e endEncoding]; open(); }
                        else [e memoryBarrierWithScope:MTLBarrierScopeBuffers];
                    }
                    Bytes b = { c->scratch.gpuAddress, c->weights.gpuAddress, c->result.gpuAddress, c->small.gpuAddress, {} };
                    memcpy(b.a, s + 2, sizeof(b.a));
                    const u32 n = s[0] == 0 || s[0] == 1 ? b.a[2] : s[0] == 2 || s[0] == 3 || s[0] == 6 ? b.a[3] : s[0] == 4 ? b.a[4] : b.a[3] + b.a[4];
                    [e setComputePipelineState:kinds[s[0]]];
                    [e setBytes:&b length:sizeof(b) atIndex:0];
                    [e dispatchThreadgroups:MTLSizeMake((n + 63) / 64, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
                }
                if (way == LEVEL_ENCODERS) { [e endEncoding]; open(); }
                else [e memoryBarrierWithScope:MTLBarrierScopeBuffers];
            }
        }
        [e endEncoding];
        const double cpu = ms_since(start);
        [commands commit]; [commands waitUntilCompleted];
        if (commands.error) { printf("%s\n", commands.error.localizedDescription.UTF8String); exit(1); }
        int wrong = 0;
        for (Character *c : all) for (size_t i = 0; i < c->want.size(); i++) wrong += ((u16 *)c->result.contents)[i] != c->want[i];
        return { (commands.GPUEndTime - commands.GPUStartTime) * 1000 / rounds, cpu / rounds, wrong };
    }
}
static double middle(std::vector<double> v) { std::sort(v.begin(), v.end()); return v[v.size() / 2]; }
int main(int, char **argv)
{
    @autoreleasepool {
        device = MTLCreateSystemDefaultDevice();
        printf("%s, %s. A virtual chip: how the ways compare is a hint, the times are not a real Mac's.\n", device.name.UTF8String, NSProcessInfo.processInfo.operatingSystemVersionString.UTF8String);
        MTLCompileOptions *o = [MTLCompileOptions new];
        if (@available(macOS 15.0, *)) o.mathMode = MTLMathModeSafe;
        NSError *err = nil;
        id<MTLLibrary> lib = [device newLibraryWithSource:STEPS options:o error:&err];
        if (!lib) { printf("%s\n", err.localizedDescription.UTF8String); return 1; }
        for (int i = 0; i < 7; i++) kinds[i] = [device newComputePipelineStateWithFunction:[lib newFunctionWithName:[NSString stringWithFormat:@"step%d", i]] error:&err];
        if (!character_graph_pipeline(0)) return 1;
        printf("threads the kernels can run: %lu and %lu\n", (unsigned long)character_graph_pipeline(0).maxTotalThreadsPerThreadgroup, (unsigned long)character_graph_pipeline(1).maxTotalThreadsPerThreadgroup);
        std::vector<Character> all;
        for (int n = 0; n < 16; n++) {
            const std::string at = std::string(argv[1]) + "/" + std::to_string(n) + "/";
            const auto plan = file(at + "plan.bin");
            if (plan.empty()) break;
            u32 inputs, outputs, scratch, steps;
            std::ifstream(at + "meta.txt") >> inputs >> outputs >> scratch >> steps;
            Character c = { buffer(plan), buffer(file(at + "weights.bin")), buffer(file(at + "input.bin")), room(4096), room(outputs * 2 + 64), buffer(file(at + "small.bin")), room(scratch * 2 + 64), {}, {} };
            const auto s = file(at + "steps.bin"), w = file(at + "want.bin");
            c.steps.resize(s.size() / 4); memcpy(c.steps.data(), s.data(), s.size());
            c.want.resize(outputs); memcpy(c.want.data(), w.data(), outputs * 2);
            if (n < 2) printf("character %d: %u steps in %u levels, %u outputs\n", n, steps, c.steps[c.steps.size() - 9] + 1, outputs);
            all.push_back(c);
        }
        if (all.empty() || all[0].steps.empty()) { printf("no characters\n"); return 1; }
        id<MTLCommandQueue> queue = [device newCommandQueue];
        int bad = 0;
        for (int jobs : { 1, 2 }) {
            // The first of each size: 0, and the first of the other half.
            std::vector<Character *> some = { &all[0] };
            if (jobs == 2) some.push_back(&all[all.size() / 2]);
            double gpu[4], cpu[4];
            std::vector<double> g[4], c[4];
            for (int r = 0; r < 60; r++) for (int way = 0; way < 4; way++) {
                const Times t = once(queue, some, (Way)way, 20);
                if (t.wrong && !bad++) printf("WRONG: %d halves differ (%s)\n", t.wrong, NAMES[way]);
                if (r >= 10) { g[way].push_back(t.gpu); c[way].push_back(t.cpu); }
            }
            for (int way = 0; way < 4; way++) {
                gpu[way] = middle(g[way]); cpu[way] = middle(c[way]);
                printf("%d character%s, %-50s GPU %.3f ms, CPU to encode %.4f ms\n", jobs, jobs > 1 ? "s," : ", ", NAMES[way], gpu[way], cpu[way]);
            }
        }
        printf("wrong results: %d\n", bad);
        return bad != 0;
    }
}
