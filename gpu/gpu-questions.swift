// Three questions for an Apple GPU that nothing on Linux can answer. No game file and nothing of WinMac is needed.
//
//     swift gpu-questions.swift
//
// It prints numbers and never fails on them; it stops with an error only where Metal itself refuses something.
//
// 1. Loops that end in two ways. Each thread leaves its loop at the end (its value is 1) or early (its value is 0). "choice"
//    writes the value the way WinMac's shader translation does, "settled" the way it does with
//    WINMAC_SHADER_CLEAN_PASSES=2271. Both must give no wrong thread. A wrong one under "choice" alone is the compiler
//    fault. None is weak proof of its absence: this goes in as Metal's own language, the title's programs come through
//    Apple's shader converter, and the fault was reported on an M5 Pro with macOS 27.2.
// 2. Numbers too bright for a small float. The console is said to stop at the largest number (65504, 65024, 64512) and to
//    keep infinity only for infinity. If this prints inf for a finite number, bloom can flash.
// 3. Reading a texel exactly on its edge, and gathering exactly at a texel's middle: which neighbour the GPU takes.
import Foundation
import Metal

let source = """
#include <metal_stdlib>
using namespace metal;

// A thread's loop has `ends` passes and is left early at pass `leaves`.
static uint ends_at(uint id) { return (id & 7) + 1; }
static uint leaves_at(uint id) { return (id >> 3) % 11; }

kernel void choice(device uint *out [[buffer(0)]], constant uint2 &k [[buffer(1)]], uint id [[thread_position_in_grid]]) {
    uint n = ends_at(id), stop = leaves_at(id), i = 0, passes = 0, last = k.y, v;
    while (true) {
        if (i == stop) { v = 0; break; }
        i += 1; passes += 1;
        last = last * 3 + id;
        bool more = i < n;
        uint chosen = select(1u, last, more);
        if (!(more && passes < k.x)) { v = chosen; break; }
    }
    out[id] = v;
}

kernel void settled(device uint *out [[buffer(0)]], constant uint2 &k [[buffer(1)]], uint id [[thread_position_in_grid]]) {
    uint n = ends_at(id), stop = leaves_at(id), i = 0, passes = 0, last = k.y, v;
    while (true) {
        if (i == stop) { v = 0; break; }
        i += 1; passes += 1;
        last = last * 3 + id;
        if (!(i < n)) { v = 1; break; }
        if (!(passes < k.x)) { v = last; break; }
    }
    out[id] = v;
}

kernel void store(texture2d<float, access::write> t [[texture(0)]], constant float *v [[buffer(0)]], uint2 at [[thread_position_in_grid]]) {
    t.write(float4(v[at.x]), at);
}
struct Corner { float4 at [[position]]; };
vertex Corner cover(uint n [[vertex_id]]) { return { float4(n == 1 ? 3 : -1, n == 2 ? 3 : -1, 0, 1) }; }
fragment float4 draw(Corner c [[stage_in]], constant float *v [[buffer(0)]]) { return float4(v[uint(c.at.x)]); }
kernel void load(texture2d<float> t [[texture(0)]], device float *out [[buffer(0)]], uint2 at [[thread_position_in_grid]]) {
    out[at.x] = t.read(at).x;
}

kernel void edges(texture2d<float> t [[texture(0)]], device float2 *out [[buffer(0)]], uint id [[thread_position_in_grid]]) {
    constexpr sampler s(coord::normalized, address::clamp_to_edge, filter::nearest);
    float w = float(t.get_width());
    out[id].x = t.sample(s, float2(float(id) / w, 0.5), level(0)).x;
    out[id].y = t.gather(s, float2((float(id) + 0.5) / w, 0.5)).x;
}
"""

func stop(_ why: String) -> Never { print("stopped: \(why)"); exit(1) }
guard let gpu = MTLCreateSystemDefaultDevice(), let queue = gpu.makeCommandQueue() else { stop("no Metal device") }
print("GPU: \(gpu.name), \(ProcessInfo.processInfo.operatingSystemVersionString)")

func library(optimised: Bool) -> MTLLibrary {
    let options = MTLCompileOptions()
    options.optimizationLevel = optimised ? .default : .size
    do { return try gpu.makeLibrary(source: source, options: options) } catch { stop("the programs did not compile: \(error)") }
}
func kernel(_ name: String, _ from: MTLLibrary) -> MTLComputePipelineState {
    guard let f = from.makeFunction(name: name) else { stop("no program \(name)") }
    do { return try gpu.makeComputePipelineState(function: f) } catch { stop("\(name): \(error)") }
}
func buffer(_ bytes: Int) -> MTLBuffer {
    guard let b = gpu.makeBuffer(length: bytes, options: .storageModeShared) else { stop("no memory") }
    return b
}
func finish(_ commands: MTLCommandBuffer) {
    commands.commit()
    commands.waitUntilCompleted()
    if let error = commands.error { stop("the GPU reported \(error)") }
}
func run(_ pipeline: MTLComputePipelineState, threads: Int, _ bind: (MTLComputeCommandEncoder) -> Void) {
    guard let commands = queue.makeCommandBuffer(), let encoder = commands.makeComputeCommandEncoder() else { stop("no encoder") }
    encoder.setComputePipelineState(pipeline)
    bind(encoder)
    encoder.dispatchThreads(MTLSize(width: threads, height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: min(64, threads), height: 1, depth: 1))
    encoder.endEncoding()
    finish(commands)
}

// 1
let threads = 1 << 16
print("\n1. Loops that end in two ways, \(threads) threads, wrong ones:")
for optimised in [true, false] {
    let programs = library(optimised: optimised)
    for name in ["choice", "settled"] {
        let out = buffer(threads * 4)
        var k: [UInt32] = [65536, 7]
        run(kernel(name, programs), threads: threads) { e in
            e.setBuffer(out, offset: 0, index: 0)
            e.setBytes(&k, length: 8, index: 1)
        }
        let got = out.contents().bindMemory(to: UInt32.self, capacity: threads)
        var late = 0, early = 0
        for id in 0..<threads {
            let want: UInt32 = (id >> 3) % 11 < (id & 7) + 1 ? 0 : 1
            if got[id] != want { if want == 1 { late += 1 } else { early += 1 } }
        }
        print("   \(name), compiled for \(optimised ? "speed" : "size"): \(late) that ran to the end, \(early) that left early")
    }
}

// 2
let programs = library(optimised: true)
let bright: [Float] = [1, 64512, 65024, 65504, 65519, 65520, 70000, 1_000_000, .greatestFiniteMagnitude, .infinity]
print("\n2. Bright numbers: \(bright)")
for (name, format) in [("16-bit floats", MTLPixelFormat.rgba16Float), ("11-bit floats", .rg11b10Float)] {
    let shape = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: format, width: bright.count, height: 1, mipmapped: false)
    shape.usage = [.shaderRead, .shaderWrite, .renderTarget]
    shape.storageMode = .private
    for how in ["stored", "drawn"] {
        guard let t = gpu.makeTexture(descriptor: shape) else { stop("no texture of \(name)") }
        var v = bright
        if how == "stored" {
            run(kernel("store", programs), threads: bright.count) { e in
                e.setTexture(t, index: 0)
                e.setBytes(&v, length: v.count * 4, index: 0)
            }
        } else {
            let state = MTLRenderPipelineDescriptor()
            state.vertexFunction = programs.makeFunction(name: "cover")
            state.fragmentFunction = programs.makeFunction(name: "draw")
            state.colorAttachments[0].pixelFormat = format
            let pass = MTLRenderPassDescriptor()
            pass.colorAttachments[0].texture = t
            pass.colorAttachments[0].loadAction = .clear
            pass.colorAttachments[0].storeAction = .store
            guard let pipeline = try? gpu.makeRenderPipelineState(descriptor: state), let commands = queue.makeCommandBuffer(),
                  let e = commands.makeRenderCommandEncoder(descriptor: pass) else { stop("\(name) can't be drawn into") }
            e.setRenderPipelineState(pipeline)
            e.setFragmentBytes(&v, length: v.count * 4, index: 0)
            e.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
            e.endEncoding()
            finish(commands)
        }
        let out = buffer(bright.count * 4)
        run(kernel("load", programs), threads: bright.count) { e in
            e.setTexture(t, index: 0)
            e.setBuffer(out, offset: 0, index: 0)
        }
        let got = out.contents().bindMemory(to: Float.self, capacity: bright.count)
        print("   \(name), \(how): \((0..<bright.count).map { got[$0] })")
    }
}

// 3
print("\n3. Edges:")
for width in [1280, 1536, 2048] {
    let shape = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .r32Float, width: width, height: 1, mipmapped: false)
    shape.usage = [.shaderRead]
    shape.storageMode = .shared
    guard let t = gpu.makeTexture(descriptor: shape) else { stop("no texture") }
    let numbers = (0..<width).map { Float($0) }
    t.replace(region: MTLRegionMake2D(0, 0, width, 1), mipmapLevel: 0, withBytes: numbers, bytesPerRow: width * 4)
    let out = buffer(width * 8)
    run(kernel("edges", programs), threads: width) { e in
        e.setTexture(t, index: 0)
        e.setBuffer(out, offset: 0, index: 0)
    }
    let got = out.contents().bindMemory(to: Float.self, capacity: width * 2)
    let after = (0..<width).filter { got[$0 * 2] == Float($0) }.count
    let from = (0..<width).filter { got[$0 * 2 + 1] == Float($0) }.count
    print("   \(width) wide: on an edge it reads the texel after it \(after) times of \(width); "
        + "at a texel's middle it gathers that texel and the next \(from) times")
}
