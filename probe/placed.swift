// Can a texture lie on the very pages a shared buffer shows, and how do its bytes lie there? Public Metal only.
//     swift placed.swift
import Foundation
import Metal

let dev = MTLCreateSystemDefaultDevice()!
print("device \(dev.name)")
for f in [MTLGPUFamily.apple7, .apple8, .apple9] { print("family \(f.rawValue): \(dev.supportsFamily(f))") }
let queue = dev.makeCommandQueue()!

struct F { let name: String; let f: MTLPixelFormat; let bytes: Int; let block: Int }
let formats = [F(name: "BC1", f: .bc1_rgba, bytes: 8, block: 4), F(name: "BC4", f: .bc4_rUnorm, bytes: 8, block: 4),
               F(name: "BC5", f: .bc5_rgUnorm, bytes: 16, block: 4), F(name: "BC7", f: .bc7_rgbaUnorm, bytes: 16, block: 4),
               F(name: "R8", f: .r8Unorm, bytes: 1, block: 1), F(name: "RG8", f: .rg8Unorm, bytes: 2, block: 1),
               F(name: "RGBA8", f: .rgba8Unorm, bytes: 4, block: 1)]
func desc(_ f: MTLPixelFormat, _ w: Int, _ h: Int, _ mips: Int, _ shared: Bool) -> MTLTextureDescriptor {
    let d = MTLTextureDescriptor()
    d.textureType = .type2D; d.pixelFormat = f; d.width = w; d.height = h; d.mipmapLevelCount = mips
    d.usage = .shaderRead; d.storageMode = shared ? .shared : .private; d.hazardTrackingMode = .untracked
    d.allowGPUOptimizedContents = false
    return d
}
print("SIZES format width height mips shared.size shared.align private.size private.align")
for f in formats {
    for (w, h) in [(16, 16), (32, 32), (64, 64), (128, 128), (256, 256), (512, 512), (1024, 1024), (2048, 2048), (4096, 4096),
                   (128, 64), (64, 256), (512, 128), (1024, 512), (512, 2048), (96, 96), (300, 200)] {
        let full = Int(log2(Double(max(w, h)))) + 1
        for mips in Set([1, max(1, full - 2), full]).sorted() {
            let s = dev.heapTextureSizeAndAlign(descriptor: desc(f.f, w, h, mips, true))
            let p = dev.heapTextureSizeAndAlign(descriptor: desc(f.f, w, h, mips, false))
            print("SIZE \(f.name) \(w) \(h) \(mips) \(s.size) \(s.align) \(p.size) \(p.align)")
        }
    }
}

let hd = MTLHeapDescriptor()
hd.type = .placement; hd.storageMode = .shared; hd.hazardTrackingMode = .untracked; hd.size = 32 << 20
guard let heap = dev.makeHeap(descriptor: hd) else { print("NO placement heap in shared storage"); exit(0) }
let opts: MTLResourceOptions = [.storageModeShared, .hazardTrackingModeUntracked]
guard let whole = heap.makeBuffer(length: 32 << 20, options: opts, offset: 0) else { print("NO buffer over the heap"); exit(0) }
print("whole buffer contents \(whole.contents()) page aligned \(UInt(bitPattern: whole.contents()) & 0x3fff == 0)")

// Each element holds its own index in rows; the bytes that lie in the buffer afterwards say where Metal keeps it.
func layout(_ f: F, _ w: Int, _ h: Int, _ mips: Int) {
    let d = desc(f.f, w, h, mips, true)
    let sa = dev.heapTextureSizeAndAlign(descriptor: d)
    let at = 1 << 20
    memset(whole.contents() + at, 0xEE, sa.size)
    guard let t = heap.makeTexture(descriptor: d, offset: at) else { print("LAYOUT \(f.name) \(w)x\(h): no texture"); return }
    var total = 0
    var levels: [(Int, Int, Int)] = []
    for m in 0..<mips {
        let bw = max(1, (max(1, w >> m) + f.block - 1) / f.block), bh = max(1, (max(1, h >> m) + f.block - 1) / f.block)
        levels.append((total, bw, bh)); total += bw * bh
    }
    let staging = dev.makeBuffer(length: max(256, total * f.bytes), options: opts)!
    let words = f.bytes >= 4
    for i in 0..<total {
        if words {
            for k in 0..<(f.bytes / 4) { (staging.contents() + i * f.bytes + 4 * k).storeBytes(of: UInt32(i) | UInt32(k) << 28, as: UInt32.self) }
        } else { for k in 0..<f.bytes { (staging.contents() + i * f.bytes + k).storeBytes(of: UInt8(truncatingIfNeeded: i &* 7 &+ i >> 8), as: UInt8.self) } }
    }
    func fill(_ b: MTLBuffer) {
        let c = queue.makeCommandBuffer()!, e = c.makeBlitCommandEncoder()!
        for (m, l) in levels.enumerated() {
            e.copy(from: b, sourceOffset: l.0 * f.bytes, sourceBytesPerRow: l.1 * f.bytes, sourceBytesPerImage: 0,
                   sourceSize: MTLSize(width: max(1, w >> m), height: max(1, h >> m), depth: 1), to: t, destinationSlice: 0,
                   destinationLevel: m, destinationOrigin: MTLOrigin())
        }
        e.endEncoding(); c.commit(); c.waitUntilCompleted()
        if let x = c.error { print("ERROR \(x)") }
    }
    fill(staging)
    guard words else { return }
    // Where element i lies.
    var place = [Int](repeating: -1, count: total)
    for o in stride(from: 0, to: sa.size, by: f.bytes) {
        let v = (whole.contents() + at + o).load(as: UInt32.self)
        if v < UInt32(total) && place[Int(v)] < 0 { place[Int(v)] = o / f.bytes }
    }
    let found = place.filter { $0 >= 0 }.count
    var line = "LAYOUT \(f.name) \(w)x\(h) mips \(mips) size \(sa.size) align \(sa.align): \(found) of \(total) elements seen in the buffer"
    for (m, l) in levels.enumerated() where m < 13 {
        let base = place[l.0]
        // The address bits of x and y, from single-bit steps, and whether they rebuild every place.
        var xb: [Int] = [], yb: [Int] = []
        var b = 1; while b < l.1 { xb.append(place[l.0 + b] - base); b <<= 1 }
        b = 1; while b < l.2 { yb.append(place[l.0 + b * l.1] - base); b <<= 1 }
        var wrong = 0
        for y in 0..<l.2 { for x in 0..<l.1 {
            var o = base
            for (k, s) in xb.enumerated() where x >> k & 1 == 1 { o += s }
            for (k, s) in yb.enumerated() where y >> k & 1 == 1 { o += s }
            if place[l.0 + y * l.1 + x] != o { wrong += 1 }
        } }
        line += "\n   level \(m) \(l.1)x\(l.2) base \(base * f.bytes) x \(xb) y \(yb) wrong \(wrong)"
    }
    print(line)
    // The other way: bytes written by the processor where they belong, the texture made anew over them, read back by the GPU.
    if found == total {
        for i in 0..<total { for k in 0..<(f.bytes / 4) {
            (whole.contents() + at + place[i] * f.bytes + 4 * k).storeBytes(of: UInt32(i ^ 0x5a5a5) | UInt32(k) << 28, as: UInt32.self)
        } }
        let again = heap.makeTexture(descriptor: d, offset: at)!
        let out = dev.makeBuffer(length: max(256, total * f.bytes), options: opts)!
        let c = queue.makeCommandBuffer()!, e = c.makeBlitCommandEncoder()!
        for (m, l) in levels.enumerated() {
            e.copy(from: again, sourceSlice: 0, sourceLevel: m, sourceOrigin: MTLOrigin(),
                   sourceSize: MTLSize(width: max(1, w >> m), height: max(1, h >> m), depth: 1), to: out,
                   destinationOffset: l.0 * f.bytes, destinationBytesPerRow: l.1 * f.bytes, destinationBytesPerImage: 0)
        }
        e.endEncoding(); c.commit(); c.waitUntilCompleted()
        var bad = 0
        for i in 0..<total where (out.contents() + i * f.bytes).load(as: UInt32.self) != UInt32(i ^ 0x5a5a5) { bad += 1 }
        print("   READ BACK of bytes the processor placed: \(bad) of \(total) wrong")
    }
}
for f in formats where f.bytes >= 4 {
    for (w, h, m) in [(64, 64, 1), (256, 256, 1), (256, 256, 9), (1024, 1024, 11), (512, 128, 10), (128, 1024, 11), (300, 200, 1)] { layout(f, w, h, m) }
}
