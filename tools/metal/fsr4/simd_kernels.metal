// SPDX-License-Identifier: MIT
// Apple7+ (M1-M4) FSR 4.1.1 / 4.1.2 integer blocks on simdgroup matrices.
//
// INT8 activations and weights are exact in half. 8x8 half x half products
// accumulate in float: model importers verify 128 * sum|w| < 2^24 per
// output column (Lite: 410,112 Normal / 636,672 Ultra), so every partial
// float sum is the exact integer in any association order. Biases,
// residuals and the epilogue (fsr411::finish) follow in float where the host
// has proven that exact for the pass's real weights (kFloatRound), otherwise
// in integers: the result is byte-identical to the scalar backend either way.
//
// The epilogue addresses the two elements each lane owns in an 8x8 matrix.
// That ownership is the Apple7+ layout used by lane_origin(); the host runs
// fsr411_simd_probe once per device and selects this backend only if both
// the layout and the exact float accumulation are confirmed.
//
// Bindings: 0 scratch, 1 packed INT8 weights + INT32 biases, 2 PassParams,
// 3 the same weights blob widened element-wise to half (same indices); the
//   halves a bias word leaves unused hold the float epilogue's constants,
// 4 (*_winograd entries only) integer H*g*H^T per eligible 3x3 bank, at half
// element offset 2*weights[0] (src/fsr41x/fsr411_simd_weights.h).
// Compile with -std=metal3.0 -I src/fsr41x; FSR411_SPECIALIZE=1 for per-pass
// function constants.
#include <metal_stdlib>
#include "fsr411_model.h"

// Compile-time tile overrides are for the isolated SIMD benchmark. Defaults
// keep the manifest ABI: CNB/NF32 32x4, NF64/DS32 16x4, 128 threads.
#ifndef FSR411_SIMD_MB16
#define FSR411_SIMD_MB16 4
#endif
#ifndef FSR411_SIMD_MB32
#define FSR411_SIMD_MB32 4
#endif
#ifndef FSR411_SIMD_MB64
#define FSR411_SIMD_MB64 2
#endif

using namespace metal;

namespace fsr411_simd {

typedef simdgroup_matrix<half, 8, 8> hmat;
typedef simdgroup_matrix<float, 8, 8> fmat;

// (column, row) of the first of two adjacent elements owned by this lane.
__attribute__((always_inline)) inline ushort2 lane_origin(ushort lane) {
    const ushort q = lane / 4u;
    return ushort2((q & 2u) * 2u + (lane % 2u) * 2u, (q & 4u) + (lane / 2u) % 4u);
}

__attribute__((always_inline)) inline int2 load_bias2(device const uchar *weights, uint offset, uint channel) {
    return offset == fsr411::kNoOffset ? int2(0) : *(device const int2 *)(weights + offset + channel * 4u);
}
// Where this lane finds the float epilogue's constants of a bias table (1536 + bias / 2^rightShift, one float per channel),
// and those of its two channels in the table's `block`-th eight. `fixed` says whether there is a table at all.
__attribute__((always_inline)) inline device const half *offsets_of(device const half *wh, uint live, ushort2 lo) { return wh + (live + lo.x * 2u); }
__attribute__((always_inline)) inline float2 load_offset2(device const half *lane, uint fixed, uint block) {
    return fixed == fsr411::kNoOffset ? float2(1536.f) : *(device const float2 *)(lane + block * 16u);
}

__attribute__((always_inline)) inline fmat zero() {
    return make_filled_simdgroup_matrix<float, 8, 8>(0.f);
}

// Same unsigned wrapping/vector rounding as the optimized M5 INT8 path,
// adapted to the two adjacent channels owned by an Apple7+ matrix lane.
__attribute__((always_inline)) inline int2 finish2(int2 acc, int2 bias, int2 residual, fsr411::Epilogue q) {
    uint2 bits = ((as_type<uint2>(acc) + as_type<uint2>(bias)) << q.accumulatorShift)
               + (as_type<uint2>(residual) << q.residualShift);
    int2 value = as_type<int2>(bits);
    if (q.flags & fsr411::kReluBeforeRound) value = max(value, int2(0));
    if (q.rightShift) {
        bits = as_type<uint2>(value);
        const uint halfStep = 1u << (q.rightShift - 1u);
        const uint2 increment = (q.flags & fsr411::kRoundHalfUp)
            ? uint2(halfStep) : uint2(halfStep - 1u) + ((bits >> q.rightShift) & 1u);
        value = as_type<int2>(bits + increment) >> q.rightShift;
    }
    if (q.flags & fsr411::kNarrowInt16)
        value = as_type<int2>(as_type<uint2>(value) << 16u) >> 16u;
    return clamp(value, int2(-128), int2(127));
}

// An INT8 result travels as the half 1536 + value: its low byte is the INT8
// value, so storing it needs no conversion.
constant half kOne = 1536.h;
// Set by the host in Epilogue::flags where the float epilogue is proven exact.
constant uint kFloatRound = 1u << 4u;

__attribute__((always_inline)) inline float power(uint up, uint down) { return as_type<float>((127u + up - down) << 23u); }

// The epilogue: (((sum / 2^extra + bias) << a) + (residual << s)) >> r, ties to even, clamped.
// In float: every term is exact, and halves between 1024 and 2048 are one
// apart, so the conversion to half is the rounding. Results that leave that
// range are past the clamp on the same side. No integer shift, no conversion
// between integer and float.
template <bool RESIDUAL>
__attribute__((always_inline)) inline half2 finish_one(float2 sum, uint extra, float2 residual, float2 offset, int2 bias,
                                                       fsr411::Epilogue q) {
    if (q.flags & kFloatRound) {
        if (RESIDUAL) offset = fma(residual, float2(power(q.residualShift, q.rightShift)), offset);
        const half2 one = half2(fma(sum, float2(power(q.accumulatorShift, q.rightShift + extra)), offset));
        return clamp(one, half2((q.flags & fsr411::kReluBeforeRound) ? kOne : kOne - 128.h), half2(kOne + 127.h));
    }
    return half2(finish2(int2(sum * power(0u, extra)), bias, RESIDUAL ? int2(residual) : int2(0), q)) + kOne;
}
__attribute__((always_inline)) inline ushort pack2(half2 one) {
    return as_type<ushort>(uchar2(as_type<uchar2>(one.x).x, as_type<uchar2>(one.y).x));
}
__attribute__((always_inline)) inline float2 pair(thread fmat &m) {
    return float2(m.thread_elements()[0], m.thread_elements()[1]);
}

// Copy a W x H pixel window of C channels (multiple of 16) as half, zero
// outside the logical tensor. Layout [row][column][channel].
template <uint C, uint W, uint H, uint THREADS>
__attribute__((always_inline)) inline void load_window(threadgroup half *tile, device const uchar *scratch,
                                                       fsr411::Tensor t, int x0, int y0, uint tid) {
    constexpr uint UNITS = C / 16u;
    for (uint i = tid; i < W * H * UNITS; i += THREADS) {
        const uint px = i / UNITS, ch = (i % UNITS) * 16u;
        const int x = x0 + int(px % W), y = y0 + int(px / W);
        uint4 v(0);
        if (x >= 0 && y >= 0 && uint(x) < t.width && uint(y) < t.height)
            v = *(device const uint4 *)(scratch + fsr411::tensor_address(t, uint(x), uint(y), ch));
        threadgroup half4 *dst = (threadgroup half4 *)(tile + px * C + ch);
        dst[0] = half4(as_type<char4>(v.x));
        dst[1] = half4(as_type<char4>(v.y));
        dst[2] = half4(as_type<char4>(v.z));
        dst[3] = half4(as_type<char4>(v.w));
    }
}

// Downsample consumes each staged INT8 element exactly once per SIMD tile.
// Keep it packed until the lane loads its two matrix elements: the number of
// conversions is unchanged, but shared storage and staging writes are halved.
template <uint C, uint W, uint H, uint THREADS>
__attribute__((always_inline)) inline void load_window_s8(threadgroup uchar *tile, device const uchar *scratch,
                                                          fsr411::Tensor t, int x0, int y0, uint tid) {
    constexpr uint UNITS = C / 16u;
    for (uint i = tid; i < W * H * UNITS; i += THREADS) {
        const uint px = i / UNITS, ch = (i % UNITS) * 16u;
        const int x = x0 + int(px % W), y = y0 + int(px / W);
        uint4 value(0);
        if (x >= 0 && y >= 0 && uint(x) < t.width && uint(y) < t.height)
            value = *(device const uint4 *)(scratch + fsr411::tensor_address(t, uint(x), uint(y), ch));
        *(threadgroup uint4 *)(tile + px * C + ch) = value;
    }
}

// Only convolved banks need a halo. Bypass banks need centre pixels only.
// Compact layout: [halo row][halo pixel][16*BANKS], then
// [centre row][centre pixel][NF-16*BANKS]. No uninitialized lane is read.
template <uint NF, uint BANKS, uint TW, uint TH, uint SG>
__attribute__((always_inline)) inline void load_block_window(threadgroup half *tile, device const uchar *scratch,
                                                            fsr411::Tensor t, int x0, int y0, uint tid) {
    constexpr uint BC = 16u * BANKS, BY = NF - BC, WW = TW + 2u, WH = TH + 2u;
    constexpr uint CONV_UNITS = WW * WH * BANKS, BY_UNITS = BY / 16u;
    for (uint i = tid; i < CONV_UNITS + TW * TH * BY_UNITS; i += SG * 32u) {
        uint px, ch; int x, y; threadgroup half *dst;
        if (i < CONV_UNITS) {
            px = i / BANKS; ch = (i % BANKS) * 16u;
            x = x0 + int(px % WW) - 1; y = y0 + int(px / WW) - 1;
            dst = tile + px * BC + ch;
        } else {
            // max keeps this expression valid for CNB (BY_UNITS == 0);
            // that specialization never enters the bypass branch.
            const uint j = i - CONV_UNITS;
            px = j / max(BY_UNITS, 1u); ch = BC + (j % max(BY_UNITS, 1u)) * 16u;
            x = x0 + int(px % TW); y = y0 + int(px / TW);
            dst = tile + WW * WH * BC + px * BY + (ch - BC);
        }
        uint4 v(0);
        if (x >= 0 && y >= 0 && uint(x) < t.width && uint(y) < t.height)
            v = *(device const uint4 *)(scratch + fsr411::tensor_address(t, uint(x), uint(y), ch));
        threadgroup half4 *out = (threadgroup half4 *)dst;
        out[0] = half4(as_type<char4>(v.x)); out[1] = half4(as_type<char4>(v.y));
        out[2] = half4(as_type<char4>(v.z)); out[3] = half4(as_type<char4>(v.w));
    }
}

// Construct a fresh fragment instead of read/modify/write of a matrix
// array element. Only the lane-owned pair is meaningful after distribution.
__attribute__((always_inline)) inline hmat half_fragment(half2 value) {
    hmat result;
    result.thread_elements()[0] = value.x;
    result.thread_elements()[1] = value.y;
    return result;
}
// This lane's part of an 8x8 block. simdgroup_load works the lane's 64-bit
// address out anew for every block. With a pointer to the lane's own two
// elements, made once per table, each further block is a constant away.
__attribute__((always_inline)) inline hmat lane_block(device const half *at) { return half_fragment(*(device const half2 *)at); }
__attribute__((always_inline)) inline hmat lane_block(threadgroup const half *at) { return half_fragment(*(threadgroup const half2 *)at); }
__attribute__((always_inline)) inline uint lane_offset(ushort2 lo, uint stride) { return lo.y * stride + lo.x; }

// Exact F(2x2,3x3). Compile-time transform coordinates avoid dynamically
// indexed private arrays; keep the inverse in ordinary lane-owned float4s.
// V=B^T*d*B is integral, |V|<=512. T4=H*g*H^T=4G*g*G^T is an exact half
// integer, |T4|<=1152. The host bounds EVERY scaled inverse partial <2^24.
// No extra shared memory, intermediate quantization or approximate math.
struct WinogradRow { float4 left, right; };
struct WinogradFragments { float4 p00, p01, p10, p11; };

template <uint BC, uint WW, uint KB, uint X>
__attribute__((always_inline)) inline half2 winograd_load(threadgroup const half *tile,
                                                          uint bank, uint sx, uint row, ushort2 lo) {
    const uint tx = sx + 2u * lo.y + X;
    const uint ch = bank * 16u + KB * 8u + lo.x;
    return *(threadgroup const half2 *)(tile + (row * WW + tx) * BC + ch);
}

template <uint WY, uint WX>
__attribute__((always_inline)) inline float4 winograd_dot(half2 v0, half2 v1, device const half *w0) {
    constexpr uint OFF = (WY * 4u + WX) * 256u;
    fmat lowerDot = zero(), upperDot = zero();
    hmat a0 = half_fragment(v0), a1 = half_fragment(v1);
    simdgroup_multiply_accumulate(lowerDot, a0, lane_block(w0 + OFF), lowerDot);
    simdgroup_multiply_accumulate(upperDot, a0, lane_block(w0 + OFF + 8u), upperDot);
    simdgroup_multiply_accumulate(lowerDot, a1, lane_block(w0 + OFF + 128u), lowerDot);
    simdgroup_multiply_accumulate(upperDot, a1, lane_block(w0 + OFF + 136u), upperDot);
    return float4(lowerDot.thread_elements()[0], lowerDot.thread_elements()[1],
                  upperDot.thread_elements()[0], upperDot.thread_elements()[1]);
}

template <uint WY>
__attribute__((always_inline)) inline WinogradRow winograd_row_dots(
    half2 v00, half2 v01, half2 v02, half2 v03,
    half2 v10, half2 v11, half2 v12, half2 v13,
    device const half *w0) {
    float4 left = winograd_dot<WY, 0>(v00 - v02, v10 - v12, w0);
    float4 d = winograd_dot<WY, 1>(v01 + v02, v11 + v12, w0);
    left += d;
    float4 right = d;
    d = winograd_dot<WY, 2>(v02 - v01, v12 - v11, w0);
    left += d;
    right -= d;
    d = winograd_dot<WY, 3>(v01 - v03, v11 - v13, w0);
    right -= d;
    return {left, right};
}

template <uint BC, uint WW>
__attribute__((always_inline)) inline WinogradFragments winograd3x3(threadgroup const half *tile,
                                                                    device const half *w0, uint bank,
                                                                    uint sx, uint sy, ushort2 lo) {
    // Load interior rows once instead of re-reading them for each vertical transform.
    const half2 r1_00 = winograd_load<BC, WW, 0, 0>(tile, bank, sx, sy + 1u, lo);
    const half2 r1_01 = winograd_load<BC, WW, 0, 1>(tile, bank, sx, sy + 1u, lo);
    const half2 r1_02 = winograd_load<BC, WW, 0, 2>(tile, bank, sx, sy + 1u, lo);
    const half2 r1_03 = winograd_load<BC, WW, 0, 3>(tile, bank, sx, sy + 1u, lo);
    const half2 r1_10 = winograd_load<BC, WW, 1, 0>(tile, bank, sx, sy + 1u, lo);
    const half2 r1_11 = winograd_load<BC, WW, 1, 1>(tile, bank, sx, sy + 1u, lo);
    const half2 r1_12 = winograd_load<BC, WW, 1, 2>(tile, bank, sx, sy + 1u, lo);
    const half2 r1_13 = winograd_load<BC, WW, 1, 3>(tile, bank, sx, sy + 1u, lo);

    const half2 r2_00 = winograd_load<BC, WW, 0, 0>(tile, bank, sx, sy + 2u, lo);
    const half2 r2_01 = winograd_load<BC, WW, 0, 1>(tile, bank, sx, sy + 2u, lo);
    const half2 r2_02 = winograd_load<BC, WW, 0, 2>(tile, bank, sx, sy + 2u, lo);
    const half2 r2_03 = winograd_load<BC, WW, 0, 3>(tile, bank, sx, sy + 2u, lo);
    const half2 r2_10 = winograd_load<BC, WW, 1, 0>(tile, bank, sx, sy + 2u, lo);
    const half2 r2_11 = winograd_load<BC, WW, 1, 1>(tile, bank, sx, sy + 2u, lo);
    const half2 r2_12 = winograd_load<BC, WW, 1, 2>(tile, bank, sx, sy + 2u, lo);
    const half2 r2_13 = winograd_load<BC, WW, 1, 3>(tile, bank, sx, sy + 2u, lo);

    WinogradRow r = winograd_row_dots<0>(
        winograd_load<BC, WW, 0, 0>(tile, bank, sx, sy, lo) - r2_00,
        winograd_load<BC, WW, 0, 1>(tile, bank, sx, sy, lo) - r2_01,
        winograd_load<BC, WW, 0, 2>(tile, bank, sx, sy, lo) - r2_02,
        winograd_load<BC, WW, 0, 3>(tile, bank, sx, sy, lo) - r2_03,
        winograd_load<BC, WW, 1, 0>(tile, bank, sx, sy, lo) - r2_10,
        winograd_load<BC, WW, 1, 1>(tile, bank, sx, sy, lo) - r2_11,
        winograd_load<BC, WW, 1, 2>(tile, bank, sx, sy, lo) - r2_12,
        winograd_load<BC, WW, 1, 3>(tile, bank, sx, sy, lo) - r2_13,
        w0);
    float4 p00 = r.left;
    float4 p01 = r.right;

    r = winograd_row_dots<1>(
        r1_00 + r2_00, r1_01 + r2_01, r1_02 + r2_02, r1_03 + r2_03,
        r1_10 + r2_10, r1_11 + r2_11, r1_12 + r2_12, r1_13 + r2_13,
        w0);
    p00 += r.left;
    p01 += r.right;
    float4 p10 = r.left;
    float4 p11 = r.right;

    r = winograd_row_dots<2>(
        r2_00 - r1_00, r2_01 - r1_01, r2_02 - r1_02, r2_03 - r1_03,
        r2_10 - r1_10, r2_11 - r1_11, r2_12 - r1_12, r2_13 - r1_13,
        w0);
    p00 += r.left;
    p01 += r.right;
    p10 -= r.left;
    p11 -= r.right;

    r = winograd_row_dots<3>(
        r1_00 - winograd_load<BC, WW, 0, 0>(tile, bank, sx, sy + 3u, lo),
        r1_01 - winograd_load<BC, WW, 0, 1>(tile, bank, sx, sy + 3u, lo),
        r1_02 - winograd_load<BC, WW, 0, 2>(tile, bank, sx, sy + 3u, lo),
        r1_03 - winograd_load<BC, WW, 0, 3>(tile, bank, sx, sy + 3u, lo),
        r1_10 - winograd_load<BC, WW, 1, 0>(tile, bank, sx, sy + 3u, lo),
        r1_11 - winograd_load<BC, WW, 1, 1>(tile, bank, sx, sy + 3u, lo),
        r1_12 - winograd_load<BC, WW, 1, 2>(tile, bank, sx, sy + 3u, lo),
        r1_13 - winograd_load<BC, WW, 1, 3>(tile, bank, sx, sy + 3u, lo),
        w0);
    p10 -= r.left;
    p11 -= r.right;

    // H's factor of four is still in: every final numerator is divisible by
    // it, and the epilogue divides it out (`extra` = 2) without rounding.
    return {p00, p01, p10, p11};
}

// A bias table's position, or kNoOffset (known when the pass is compiled).
__attribute__((always_inline)) inline uint table(uint fixed, uint live) { return fixed == fsr411::kNoOffset ? fixed : live; }
// The first convolution's bias table for one output pixel where the edge has its own (fsr411::first_tap_bias_offset).
__attribute__((always_inline)) inline uint edge_bias(FSR411_PARAMS_ADDRESS fsr411::PassParams &p, constant fsr411::PassParams &raw,
                                                     uint x, uint y) {
    const bool outside = x == 0u || y == 0u || x > p.input.width || y > p.input.height;
    return outside ? table(p.biases[3], raw.biases[3]) : table(p.biases[0], raw.biases[0]);
}

// CNB (NF=16, one bank), FNB and CT blocks. Each SIMD group computes 8*MB
// consecutive pixels of one row; the threadgroup covers 8*MB x SG pixels and
// shares one input window with a one-pixel halo. CNB/FNB dispatch in output
// space, CT in input space, exactly like the scalar kernels.
template <uint NF, uint BANKS, uint TW, uint TH, uint MB, uint SG, bool UPSAMPLE, bool WINOGRAD = false>
__attribute__((always_inline)) inline void block(device uchar *scratch, device const uchar *weights,
                                                 device const half *wh, device const half *wg, FSR411_PARAMS_ADDRESS fsr411::PassParams &p,
                                                 constant fsr411::PassParams &raw, threadgroup half *tile, uint2 group, uint tid, ushort sg, ushort lane) {
    static_assert(NF % 16u == 0 && 16u * BANKS <= NF, "conv banks must fit the block width");
    static_assert(!WINOGRAD || (MB == 4u && ((TW == 32u && TH == 4u && SG == 4u && BANKS == 1u) ||
                                             (TW == 16u && TH == 4u && SG == 2u && BANKS == 2u))),
                  "Winograd requires 32x4/128-thread (1 bank) or 16x4/64-thread (2 banks)");
    constexpr uint WW = TW + 2u, WH = TH + 2u;
    constexpr uint BC = 16u * BANKS, BY = NF - BC, KB = NF / 8u, N1 = 2u * NF;
    const int x0 = int(group.x * TW), y0 = int(group.y * TH);
    load_block_window<NF, BANKS, TW, TH, SG>(tile, scratch, p.input, x0, y0, tid);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    // Winograd assigns eight 2x2 tiles (16x2 pixels) to each SIMD group:
    // 4 SIMD groups cover 32x4 (CNB/NF32), 2 SIMD groups cover 16x4 (NF64).
    const uint sx = WINOGRAD ? (TW == 32u ? (sg & 1u) * 16u : 0u) : 0u;
    const uint sy = WINOGRAD ? (TW == 32u ? (sg >> 1u) * 2u : sg * 2u) : sg;
    const uint y = uint(y0) + sy;
    if (y >= (UPSAMPLE ? p.input.height : p.output.height)) return;
    const ushort2 lo = lane_origin(lane);
    threadgroup const half *centre = tile + ((sy + 1u) * WW + sx + 1u) * BC;
    threadgroup const half *bypass = tile + WW * WH * BC + (sy * TW + sx) * BY;

    // Table positions come from `raw`, not from the pass's constants: as
    // constants they would be folded into every load's offset, too far for
    // the load's own field.
    // Grouped 3x3 convolutions (16 -> 16 per bank), then the bypass channels.
    hmat a1[MB][KB];
    device const half *o0 = offsets_of(wh, raw.biases[0], lo);
#pragma clang loop unroll(full)
    for (uint b = 0; b < BANKS; ++b) {
        if (WINOGRAD) {
            const WinogradFragments v = winograd3x3<BC, WW>(tile, wg + size_t(raw.weights[0]) * 2u + lane_offset(lo, 16u) + b * 4096u, b, sx, sy, lo);
#pragma clang loop unroll(full)
            for (uint n = 0; n < 2u; ++n) {
                const uint ch = b * 16u + n * 8u + lo.x, first = table(p.biases[0], raw.biases[0]);
                float2 offset = load_offset2(o0, p.biases[0], 2u * b + n);
                int2 bias = load_bias2(weights, first, ch);
#pragma clang loop unroll(full)
                for (uint m = 0; m < 4u; ++m) {
                    if (p.q[0].flags & fsr411::kFirstTapBias) {
                        const uint at = edge_bias(p, raw, uint(x0) + sx + 2u * lo.y + (m & 1u), y + m / 2u);
                        offset = load_offset2(offsets_of(wh, at, lo), 0u, 2u * b + n);
                        bias = load_bias2(weights, at, ch);
                    }
                    const float4 sums = m == 0u ? v.p00 : m == 1u ? v.p01 : m == 2u ? v.p10 : v.p11;
                    a1[m][2u * b + n] = half_fragment(finish_one<false>(n == 0u ? sums.xy : sums.zw, 2u, 0.f, offset, bias, p.q[0]) - kOne);
                }
            }
        } else {
            fmat acc[MB][2];
#pragma clang loop unroll(full)
            for (uint m = 0; m < MB; ++m) acc[m][0] = acc[m][1] = zero();
            device const half *w0 = wh + raw.weights[0] + lane_offset(lo, 16u) + b * 2304u;
            threadgroup const half *input = tile + lane_offset(lo, BC);
#pragma clang loop unroll(full)
            for (uint tap = 0; tap < 9u; ++tap) {
                const uint ky = tap / 3u, kx = tap % 3u;
#pragma clang loop unroll(full)
                for (uint kb = 0; kb < 2u; ++kb) {
                    const hmat lower = lane_block(w0 + (tap * 16u + kb * 8u) * 16u);
                    const hmat upper = lane_block(w0 + (tap * 16u + kb * 8u) * 16u + 8u);
#pragma clang loop unroll(full)
                    for (uint m = 0; m < MB; ++m) {
                        const hmat a = lane_block(input + ((sg + ky) * WW + m * 8u + kx) * BC + b * 16u + kb * 8u);
                        simdgroup_multiply_accumulate(acc[m][0], a, lower, acc[m][0]);
                        simdgroup_multiply_accumulate(acc[m][1], a, upper, acc[m][1]);
                    }
                }
            }
#pragma clang loop unroll(full)
            for (uint n = 0; n < 2u; ++n) {
                const uint ch = b * 16u + n * 8u + lo.x, first = table(p.biases[0], raw.biases[0]);
                float2 offset = load_offset2(o0, p.biases[0], 2u * b + n);
                int2 bias = load_bias2(weights, first, ch);
#pragma clang loop unroll(full)
                for (uint m = 0; m < MB; ++m) {
                    if (p.q[0].flags & fsr411::kFirstTapBias) {
                        const uint at = edge_bias(p, raw, uint(x0) + m * 8u + lo.y, y);
                        offset = load_offset2(offsets_of(wh, at, lo), 0u, 2u * b + n);
                        bias = load_bias2(weights, at, ch);
                    }
                    a1[m][2u * b + n] = half_fragment(finish_one<false>(pair(acc[m][n]), 0u, 0.f, offset, bias, p.q[0]) - kOne);
                }
            }
        }
    }
#pragma clang loop unroll(full)
    for (uint cb = 2u * BANKS; cb < KB; ++cb)
#pragma clang loop unroll(full)
        for (uint m = 0; m < MB; ++m) {
            const uint px = WINOGRAD ? (m & 1u) : m * 8u, py = WINOGRAD ? m / 2u : 0u;
            a1[m][cb] = lane_block(bypass + lane_offset(lo, (WINOGRAD ? 2u : 1u) * BY) + (py * TW + px) * BY + (cb * 8u - BC));
        }

    // ReLU expansion (NF -> 2NF), streamed one 8-channel block at a time
    // straight into the projection (2NF -> NF) accumulators.
    fmat out[MB][KB];
#pragma clang loop unroll(full)
    for (uint m = 0; m < MB; ++m)
#pragma clang loop unroll(full)
        for (uint ob = 0; ob < KB; ++ob) out[m][ob] = zero();
    device const half *w1 = wh + raw.weights[1] + lane_offset(lo, N1), *w2 = wh + raw.weights[2] + lane_offset(lo, NF);
    device const half *o1 = offsets_of(wh, raw.biases[1], lo), *o2 = offsets_of(wh, raw.biases[2], lo);
#pragma clang loop unroll(full)
    for (uint nb = 0; nb < N1 / 8u; ++nb) {
        hmat w[KB];
#pragma clang loop unroll(full)
        for (uint kb = 0; kb < KB; ++kb) w[kb] = lane_block(w1 + kb * 8u * N1 + nb * 8u);
        const float2 offset = load_offset2(o1, p.biases[1], nb);
        const int2 bias = load_bias2(weights, table(p.biases[1], raw.biases[1]), nb * 8u + lo.x);
        hmat a2[MB];
#pragma clang loop unroll(full)
        for (uint m = 0; m < MB; ++m) {
            fmat e = zero();
#pragma clang loop unroll(full)
            for (uint kb = 0; kb < KB; ++kb) simdgroup_multiply_accumulate(e, a1[m][kb], w[kb], e);
            a2[m] = half_fragment(finish_one<false>(pair(e), 0u, 0.f, offset, bias, p.q[1]) - kOne);
        }
#pragma clang loop unroll(full)
        for (uint ob = 0; ob < KB; ++ob) {
            const hmat v = lane_block(w2 + nb * 8u * NF + ob * 8u);
#pragma clang loop unroll(full)
            for (uint m = 0; m < MB; ++m) simdgroup_multiply_accumulate(out[m][ob], a2[m], v, out[m][ob]);
        }
    }

    // Residual contraction. FNB/CNB store it; CT keeps it as the transposed
    // convolution's input.
    // Dead (and eliminated) for FNB/CNB; kept sized so the code stays C++14.
    hmat a3[MB][KB];
#pragma clang loop unroll(full)
    for (uint ob = 0; ob < KB; ++ob) {
        const uint ch = ob * 8u + lo.x;
        const float2 offset = load_offset2(o2, p.biases[2], ob);
        const int2 bias = load_bias2(weights, table(p.biases[2], raw.biases[2]), ch);
        const fsr411::Epilogue q = ob * 8u < NF / 2u ? p.q[2] : p.q[3];
#pragma clang loop unroll(full)
        for (uint m = 0; m < MB; ++m) {
            const uint px = WINOGRAD ? 2u * lo.y + (m & 1u) : m * 8u + lo.y;
            const uint py = WINOGRAD ? m / 2u : 0u;
            threadgroup const half *r = ob * 8u < BC ? centre + (py * WW + px) * BC + ch : bypass + (py * TW + px) * BY + (ch - BC);
            const half2 value = finish_one<true>(pair(out[m][ob]), 0u, float2(r[0], r[1]), offset, bias, q);
            if (UPSAMPLE) a3[m][ob] = half_fragment(value - kOne);
            else {
                const uint x = uint(x0) + sx + px, oy = y + py;
                if (x < p.output.width && oy < p.output.height)
                    *(device ushort *)(scratch + fsr411::tensor_address(p.output, x, oy, ch)) = pack2(value);
            }
        }
    }
    if (!UPSAMPLE) return;

    // Transposed 2x2 convolution: columns are [tap][output channel].
    constexpr uint OUT = NF / 2u, N3 = 4u * OUT;
    device const half *w3 = wh + raw.weights[3] + lane_offset(lo, N3), *o3 = offsets_of(wh, raw.biases[3], lo);
#pragma clang loop unroll(full)
    for (uint nb = 0; nb < N3 / 8u; ++nb) {
        hmat w[KB];
#pragma clang loop unroll(full)
        for (uint kb = 0; kb < KB; ++kb) w[kb] = lane_block(w3 + kb * 8u * N3 + nb * 8u);
        const uint tap = nb * 8u / OUT, ob = nb % (OUT / 8u), oc = ob * 8u + lo.x;
        const float2 offset = load_offset2(o3, p.biases[3], ob);
        const int2 bias = load_bias2(weights, table(p.biases[3], raw.biases[3]), oc);
        const fsr411::Epilogue q = ob * 8u < OUT / 2u ? p.q[4] : p.q[5];
#pragma clang loop unroll(full)
        for (uint m = 0; m < MB; ++m) {
            fmat t = zero();
#pragma clang loop unroll(full)
            for (uint kb = 0; kb < KB; ++kb) simdgroup_multiply_accumulate(t, a3[m][kb], w[kb], t);
            const uint ix = uint(x0) + sx + (WINOGRAD ? 2u * lo.y + (m & 1u) : m * 8u + lo.y);
            const uint iy = y + (WINOGRAD ? m / 2u : 0u);
            const uint ox = ix * 2u + (tap & 1u), oy = iy * 2u + (tap >> 1u);
            if (ix >= p.input.width || iy >= p.input.height || ox >= p.output.width || oy >= p.output.height) continue;
            float2 residual(0.f);
            if (ox < p.skip.width && oy < p.skip.height)
                residual = float2(as_type<char2>(*(device const ushort *)(scratch + fsr411::tensor_address(p.skip, ox, oy, oc))));
            *(device ushort *)(scratch + fsr411::tensor_address(p.output, ox, oy, oc)) = pack2(finish_one<true>(pair(t), 0u, residual, offset, bias, q));
        }
    }
}

// Stride-2 2x2 downsample CIN -> 2*CIN. K = [tap][input channel].
template <uint CIN, uint MB, uint SG, bool COMPACT>
__attribute__((always_inline)) inline void downsample(device uchar *scratch, device const uchar *weights,
                                                      device const half *wh, FSR411_PARAMS_ADDRESS fsr411::PassParams &p,
                                                      constant fsr411::PassParams &raw, threadgroup uchar *storage, uint2 group, uint tid, ushort sg, ushort lane) {
    constexpr uint COUT = 2u * CIN, TW = 8u * MB, WW = 2u * TW, WH = 2u * SG, NB = COUT / 8u;
    const int x0 = int(group.x * TW), y0 = int(group.y * SG);
    threadgroup half *tile = (threadgroup half *)storage;
    if (COMPACT) load_window_s8<CIN, WW, WH, SG * 32u>(storage, scratch, p.input, 2 * x0, 2 * y0, tid);
    else load_window<CIN, WW, WH, SG * 32u>(tile, scratch, p.input, 2 * x0, 2 * y0, tid);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    const uint y = uint(y0) + sg;
    if (y >= p.output.height) return;
    const ushort2 lo = lane_origin(lane);
    fmat acc[MB][NB];
#pragma clang loop unroll(full)
    for (uint m = 0; m < MB; ++m)
#pragma clang loop unroll(full)
        for (uint nb = 0; nb < NB; ++nb) acc[m][nb] = zero();
    device const half *w0 = wh + raw.weights[0] + lane_offset(lo, COUT), *o0 = offsets_of(wh, raw.biases[0], lo);
#pragma clang loop unroll(full)
    for (uint tap = 0; tap < 4u; ++tap) {
        const uint ty = tap / 2u, tx = tap % 2u;
#pragma clang loop unroll(full)
        for (uint kb = 0; kb < CIN / 8u; ++kb) {
            hmat a[MB];
#pragma clang loop unroll(full)
            for (uint m = 0; m < MB; ++m) {
                const uint off = ((2u * sg + ty) * WW + 16u * m + tx) * CIN + kb * 8u;
                if (COMPACT) {
                    const half2 value = half2(as_type<char2>(*(threadgroup const ushort *)(storage + off + 2u * lo.y * CIN + lo.x)));
                    a[m] = half_fragment(value);
                } else a[m] = lane_block(tile + lane_offset(lo, 2u * CIN) + off);
            }
#pragma clang loop unroll(full)
            for (uint nb = 0; nb < NB; ++nb) {
                const hmat w = lane_block(w0 + (tap * CIN + kb * 8u) * COUT + nb * 8u);
#pragma clang loop unroll(full)
                for (uint m = 0; m < MB; ++m) simdgroup_multiply_accumulate(acc[m][nb], a[m], w, acc[m][nb]);
            }
        }
    }
#pragma clang loop unroll(full)
    for (uint nb = 0; nb < NB; ++nb) {
        const uint ch = nb * 8u + lo.x;
        const float2 offset = load_offset2(o0, p.biases[0], nb);
        const int2 bias = load_bias2(weights, table(p.biases[0], raw.biases[0]), ch);
        const fsr411::Epilogue q = nb * 8u < COUT / 2u ? p.q[4] : p.q[5];
#pragma clang loop unroll(full)
        for (uint m = 0; m < MB; ++m) {
            const uint x = uint(x0) + m * 8u + lo.y;
            if (x >= p.output.width) continue;
            *(device ushort *)(scratch + fsr411::tensor_address(p.output, x, y, ch)) =
                pack2(finish_one<false>(pair(acc[m][nb]), 0u, 0.f, offset, bias, q));
        }
    }
}

} // namespace fsr411_simd

#define FSR411_SIMD_ARGS \
    device uchar *scratch [[buffer(0)]], device const uchar *weights [[buffer(1)]], \
    constant fsr411::PassParams &raw [[buffer(2)]], device const half *wh [[buffer(3)]], \
    device const half *wg [[buffer(4)]], \
    uint2 group [[threadgroup_position_in_grid]], uint tid [[thread_index_in_threadgroup]], \
    ushort sg [[simdgroup_index_in_threadgroup]], ushort lane [[thread_index_in_simdgroup]]

// Tile = TW x TH pixels, 32*SG threads. Manifest "simd" entries must match
// (NF64 Winograd keeps the 16x4 tile and uses 2 SIMD groups = 64 threads).
#define FSR411_SIMD_BLOCK(NAME, NF, BANKS, TW, TH, MB, SG, UPSAMPLE, WINOGRAD) \
kernel void NAME(FSR411_SIMD_ARGS) { \
    FSR411_LOCAL_PARAMS; \
    threadgroup half tile[((TW) + 2) * ((TH) + 2) * (16 * (BANKS)) + (TW) * (TH) * ((NF) - 16 * (BANKS))]; \
    fsr411_simd::block<NF, BANKS, TW, TH, MB, SG, UPSAMPLE, WINOGRAD>(scratch, weights, wh, wg, p, raw, tile, group, tid, sg, lane); \
}
FSR411_SIMD_BLOCK(fsr411_simd_cnb, 16, 1, 8 * FSR411_SIMD_MB16, 4, FSR411_SIMD_MB16, 4, false, false)
FSR411_SIMD_BLOCK(fsr411_simd_fnb32, 32, 1, 8 * FSR411_SIMD_MB32, 4, FSR411_SIMD_MB32, 4, false, false)
FSR411_SIMD_BLOCK(fsr411_simd_fnb64, 64, 2, 8 * FSR411_SIMD_MB64, 4, FSR411_SIMD_MB64, 4, false, false)
FSR411_SIMD_BLOCK(fsr411_simd_ct32, 32, 1, 8 * FSR411_SIMD_MB32, 4, FSR411_SIMD_MB32, 4, true, false)
FSR411_SIMD_BLOCK(fsr411_simd_ct64, 64, 2, 8 * FSR411_SIMD_MB64, 4, FSR411_SIMD_MB64, 4, true, false)
// Optional exact transform variants. The host must supply bound-checked
// transformed weights at buffer(4); existing manifest entries stay valid.
FSR411_SIMD_BLOCK(fsr411_simd_cnb_winograd, 16, 1, 32, 4, 4, 4, false, true)
FSR411_SIMD_BLOCK(fsr411_simd_fnb32_winograd, 32, 1, 32, 4, 4, 4, false, true)
FSR411_SIMD_BLOCK(fsr411_simd_ct32_winograd, 32, 1, 32, 4, 4, 4, true, true)
FSR411_SIMD_BLOCK(fsr411_simd_fnb64_winograd, 64, 2, 16, 4, 4, 2, false, true)
FSR411_SIMD_BLOCK(fsr411_simd_ct64_winograd, 64, 2, 16, 4, 4, 2, true, true)
#undef FSR411_SIMD_BLOCK

#define FSR411_SIMD_DS(NAME, CIN, MB, SG, COMPACT) \
kernel void NAME(FSR411_SIMD_ARGS) { \
    FSR411_LOCAL_PARAMS; \
    threadgroup uint4 tile[16 * (MB) * 2 * (SG) * (CIN) * ((COMPACT) ? 1 : 2) / 16]; \
    fsr411_simd::downsample<CIN, MB, SG, COMPACT>(scratch, weights, wh, p, raw, (threadgroup uchar *)tile, group, tid, sg, lane); \
}
FSR411_SIMD_DS(fsr411_simd_ds16, 16, FSR411_SIMD_MB32, 4, false)
FSR411_SIMD_DS(fsr411_simd_ds32, 32, FSR411_SIMD_MB64, 4, false)
// Experimental compact staging, identical dispatch ABI.
FSR411_SIMD_DS(fsr411_simd_ds16_compact, 16, FSR411_SIMD_MB32, 4, true)
FSR411_SIMD_DS(fsr411_simd_ds32_compact, 32, FSR411_SIMD_MB64, 4, true)
#undef FSR411_SIMD_DS
#undef FSR411_SIMD_ARGS

// Host capability probe, one SIMD32 group. out[0..63]: C = A*B + A*B as
// integers (exact float accumulation of INT8 extremes); out[64+lane]: 1 if
// this lane owns elements lane_origin() .. +1 for loads and for writes.
kernel void fsr411_simd_probe(device const half *a [[buffer(0)]], device const half *b [[buffer(1)]],
                              device int *out [[buffer(2)]], ushort lane [[thread_index_in_simdgroup]]) {
    using namespace fsr411_simd;
    hmat A, B;
    simdgroup_load(A, a, 8);
    simdgroup_load(B, b, 8);
    fmat C = zero();
    simdgroup_multiply_accumulate(C, A, B, C);
    simdgroup_multiply_accumulate(C, A, B, C);
    threadgroup float result[64];
    threadgroup half iota[64], written[64];
    simdgroup_store(C, result, 8);
    for (uint i = lane; i < 64u; i += 32u) iota[i] = half(i);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    const ushort2 lo = lane_origin(lane);
    const uint index = uint(lo.y) * 8u + lo.x;
    hmat I;
    simdgroup_load(I, iota, 8);
    bool ok = uint(I.thread_elements()[0]) == index && uint(I.thread_elements()[1]) == index + 1u;
    hmat W;
    W.thread_elements()[0] = half(index);
    W.thread_elements()[1] = half(index + 1u);
    simdgroup_store(W, written, 8);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    for (uint i = lane; i < 64u; i += 32u) out[i] = int(result[i]);
    ok = ok && uint(written[index]) == index && uint(written[index + 1u]) == index + 1u;
    out[64u + lane] = ok ? 1 : 0;
}

// Is the float epilogue the integer one on this GPU? Sums -2^19 .. 2^19 for
// one shift per dispatch; `wrong` counts the differences.
kernel void fsr411_simd_round_probe(device atomic_uint &wrong [[buffer(0)]], constant uint &shift [[buffer(1)]],
                                    uint i [[thread_position_in_grid]]) {
    using namespace fsr411_simd;
    const int sum = int(i) - (1 << 19), bias = int(i % 257u) - 128, residual = int((i * 37u) % 256u) - 128;
    bool ok = true;
    for (uint k = 0u; k < 4u; ++k) {
        const uint extra = (k & 1u) * 2u;
        fsr411::Epilogue q = {0u, shift - (k >> 1u), shift, k & 1u};
        const float2 s = float2(float(sum), float(sum ^ 1)) * power(extra, 0u);
        const float2 offset = float2(1536.f + float(bias) * power(0u, shift));
        const half2 a = finish_one<true>(s, extra, float2(residual), offset, int2(bias), q);
        q.flags |= kFloatRound;
        const half2 b = finish_one<true>(s, extra, float2(residual), offset, int2(bias), q);
        ok = ok && all(a == b) && pack2(b) == as_type<ushort>(char2(int2(a - kOne)));
    }
    if (!ok) atomic_fetch_add_explicit(&wrong, 1u, memory_order_relaxed);
}
