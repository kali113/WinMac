// SPDX-License-Identifier: MIT
// Host side of simd_kernels.metal: which rounding steps ("epilogues") of a pass may run in float, and their constants.
//
// An epilogue is out = RNE((((sum + bias) << a) + (residual << s)) / 2^r), clamped to INT8. In float it is
//   sum * 2^(a-r) + (residual * 2^(s-r) + (1536 + bias * 2^(a-r))),
// then converted to half, where the values from 1024 to 2048 are one apart: that conversion is the rounding. Every
// term and partial sum is a multiple of 2^-r. With inputs and residuals in -128..127 none is larger than
//   1536 + M / 2^r,   M = (128 * sum over the column's |weights| + |bias|) * 2^a + 128 * 2^s,
// so all of them are exact while 1536 * 2^r + M < 2^24. This is checked for every column of the pass's real weights.
// What fails keeps the integer epilogue: the output is the same byte for byte either way.
#pragma once
#include "fsr411_model.h"
#include <cmath>
#include <cstdint>
#include <cstring>
#include <string>

namespace fsr411 {

constexpr uint32_t kFloatRound = 1u << 4; // simd_kernels.metal
constexpr uint32_t kFloatRoundShifts = 12; // the largest shift the GPU probe covers

// `columns` output columns of a [rows][stride] INT8 table, from column `column` on. Their biases are the entries of the
// table `bias` from `channel` on.
struct SimdEpilogueTable {
    uint32_t weights, rows, stride, column, columns, bias, channel;
};

inline bool float_epilogue_exact(const uint8_t *blob, size_t bytes, const SimdEpilogueTable &t, const Epilogue &q) {
    if (q.rightShift < 1 || q.rightShift > kFloatRoundShifts || q.accumulatorShift > 12 || q.residualShift > 12 ||
        (q.flags & kRoundHalfUp)) return false;
    if (t.weights == kNoOffset || size_t(t.weights) + size_t(t.rows) * t.stride > bytes) return false;
    if (t.bias != kNoOffset && size_t(t.bias) + 4 * size_t(t.channel + t.columns) > bytes) return false;
    for (uint32_t c = 0; c < t.columns; ++c) {
        uint64_t sum = 0;
        for (uint32_t r = 0; r < t.rows; ++r) {
            const int w = int8_t(blob[size_t(t.weights) + size_t(r) * t.stride + t.column + c]);
            sum += uint64_t(w < 0 ? -w : w);
        }
        int32_t bias = 0;
        if (t.bias != kNoOffset) memcpy(&bias, blob + t.bias + 4 * size_t(t.channel + c), 4);
        const uint64_t most = ((128 * sum + uint64_t(std::llabs((long long)bias))) << q.accumulatorShift) + (uint64_t(128) << q.residualShift);
        if ((uint64_t(1536) << q.rightShift) + most >= (uint64_t(1) << 24)) return false;
        if ((most >> q.rightShift) + 1 >= 32768) return false; // the narrowing to INT16 must stay without effect
    }
    return true;
}

// 1536 + bias * 2^(a-r) for each channel, one float after the other from the widened table's start: a bias word's four
// halves are not used otherwise.
inline void write_float_epilogue(const uint8_t *blob, const SimdEpilogueTable &t, const Epilogue &q, _Float16 *halves) {
    if (t.bias == kNoOffset) return;
    for (uint32_t c = 0; c < t.columns; ++c) {
        int32_t bias;
        memcpy(&bias, blob + t.bias + 4 * size_t(t.channel + c), 4);
        const float offset = 1536.f + std::ldexp(float(bias), int(q.accumulatorShift) - int(q.rightShift));
        memcpy(halves + t.bias + 2 * size_t(t.channel + c), &offset, 4);
    }
}

// Marks the epilogues of one pass that may run in float and writes their constants. `kind`: cnb, fnb, ct or ds.
// Returns how many of the pass's epilogues now do.
inline unsigned prepare_simd_float_epilogues(const uint8_t *blob, size_t bytes, const std::string &kind, PassParams &p,
                                             _Float16 *halves) {
    const uint32_t nf = p.input.channels;
    unsigned done = 0;
    auto apply = [&](unsigned which, const SimdEpilogueTable *tables, unsigned count) {
        for (unsigned i = 0; i < count; ++i)
            if (!float_epilogue_exact(blob, bytes, tables[i], p.q[which])) return;
        for (unsigned i = 0; i < count; ++i) write_float_epilogue(blob, tables[i], p.q[which], halves);
        p.q[which].flags |= kFloatRound;
        ++done;
    };
    if (kind == "ds") {
        // [tap][input][output], 2x2 taps, twice the channels out.
        for (uint32_t half = 0; half < 2; ++half) {
            const SimdEpilogueTable t = {p.weights[0], 4 * nf, 2 * nf, half * nf, nf, p.biases[0], half * nf};
            apply(4 + half, &t, 1);
        }
        return done;
    }
    if ((kind != "cnb" && kind != "fnb" && kind != "ct") || (nf != 16 && nf != 32 && nf != 64)) return 0;
    {
        // 3x3, 16 channels to 16 per bank; with kFirstTapBias a second table of biases for the picture's edge.
        SimdEpilogueTable t[4];
        unsigned n = 0;
        const uint32_t banks = nf == 64 ? 2 : 1;
        for (uint32_t b = 0; b < banks; ++b) {
            t[n++] = {p.weights[0] + b * 2304, 144, 16, 0, 16, p.biases[0], 16 * b};
            if (p.q[0].flags & kFirstTapBias) t[n++] = {p.weights[0] + b * 2304, 144, 16, 0, 16, p.biases[3], 16 * b};
        }
        apply(0, t, n);
    }
    const SimdEpilogueTable expand = {p.weights[1], nf, 2 * nf, 0, 2 * nf, p.biases[1], 0};
    apply(1, &expand, 1);
    for (uint32_t half = 0; half < 2; ++half) {
        const SimdEpilogueTable t = {p.weights[2], 2 * nf, nf, half * nf / 2, nf / 2, p.biases[2], half * nf / 2};
        apply(2 + half, &t, 1);
    }
    if (kind == "ct") {
        // [input][tap][output]: four taps share the output channel's bias.
        const uint32_t out = nf / 2;
        for (uint32_t half = 0; half < 2; ++half) {
            SimdEpilogueTable t[4];
            for (uint32_t tap = 0; tap < 4; ++tap)
                t[tap] = {p.weights[3], nf, 4 * out, tap * out + half * out / 2, out / 2, p.biases[3], half * out / 2};
            apply(4 + half, t, 4);
        }
    }
    return done;
}

} // namespace fsr411
