#!/bin/sh
# Runs the kernels of WINMAC_CHARACTER_GRAPH (tools/metal/bridge/character-graph.h) on made-up characters and compares
# every half they write, bit for bit, with the title's steps followed one after another
# (crates/winmac-gpu/src/character_graph/tests.rs, which makes the characters). First as ordinary C++, the threads of a
# group in a random order from barrier to barrier; that needs a compiler with 16-bit floats, and no Mac. On a Mac then on
# the Metal device, called as the bridge calls them. No title data.
# CHARACTER_GRAPH_FIXTURES=<folder>: characters made before, instead of making them here.
set -eu
from=$(pwd)
cd "$(dirname "$0")/../../.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
made=${CHARACTER_GRAPH_FIXTURES:-}
case "$made" in
'')
    made="$tmp/made"
    mkdir "$made"
    CHARACTER_GRAPH_FIXTURES="$made" cargo test -q -p winmac-gpu --lib character_graph::tests::write_fixtures -- --ignored
    ;;
/*) ;;
*) made="$from/$made" ;;
esac
[ -f "$made/0/plan.bin" ] || { echo "no characters in $made" >&2; exit 1; }
header=tools/metal/bridge/character-graph.h
sed -n '/^static NSString \*const CHARACTER_GRAPH_SOURCE =/,/^    @".*";$/p' $header |
    sed -n 's/^    @"\(.*\)\\n";*$/\1/p' | sed '/^#include/d; /^using namespace/d; /^#pragma/d; s/ \[\[[^]]*\]\]//g; s/\\"/"/g; s/\\\\/\\/g' > "$tmp/kernels.inc"
grep -q 'kernel void character_graph_wide' "$tmp/kernels.inc" || { echo "the kernels were not found" >&2; exit 1; }

# What both programs share: the made-up characters, and characters whose whole network is one operation of the input step.
cat > "$tmp/made.h" <<'CPP'
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <iterator>
#include <random>
#include <string>
#include <vector>
typedef uint16_t u16;
typedef uint32_t u32;
typedef uint64_t u64;
static std::mt19937 rng(20261226);
static u32 below(u32 n) { return n ? (u32)(rng() % n) : 0; }
struct Made { std::vector<uint8_t> plan, weights, input; std::vector<u16> want; };
static std::vector<uint8_t> file(const std::string &name)
{
    std::ifstream f(name, std::ios::binary);
    return std::vector<uint8_t>(std::istreambuf_iterator<char>(f), std::istreambuf_iterator<char>());
}
static std::vector<Made> characters(const std::string &folder)
{
    std::vector<Made> all;
    for (int n = 0;; n++) {
        const std::string at = folder + "/" + std::to_string(n) + "/";
        Made m = { file(at + "plan.bin"), file(at + "weights.bin"), file(at + "input.bin"), {} };
        const std::vector<uint8_t> want = file(at + "want.bin");
        if (m.plan.empty()) return all;
        m.want.resize(want.size() / 2);
        memcpy(m.want.data(), want.data(), m.want.size() * 2);
        u32 outputs;
        memcpy(&outputs, m.plan.data() + 8, 4);
        if (m.want.empty() || outputs != m.want.size()) { printf("character %d is not whole\n", n); exit(1); }
        all.push_back(m);
    }
}

// Halves in plain integers and doubles, as IEEE 754 rounds them.
static double value(u16 h)
{
    const int e = h >> 10 & 31, f = h & 1023;
    const double v = e == 0 ? std::ldexp(f, -24) : e < 31 ? std::ldexp(1024 + f, e - 25) : f ? NAN : INFINITY;
    return h >> 15 ? -v : v;
}
static u16 rounded(double v)
{
    const u16 sign = std::signbit(v) ? 0x8000 : 0;
    v = std::fabs(v);
    if (std::isnan(v)) return sign | 0x7e00;
    if (v >= 65520) return sign | 0x7c00;
    const int e = v < std::ldexp(1.0, -14) ? -14 : std::ilogb(v);
    return sign | (u16)((e + 14) * 1024 + (int)std::nearbyint(std::ldexp(v, 10 - e)));
}
static bool nan16(u16 h) { return (h & 0x7fff) > 0x7c00; }
// One operation of the input step, as the title's program does it. `sine`: how far the result may be off, in last places.
static u16 operation(u32 kind, u16 a, u16 b)
{
    const double x = value(a), y = value(b);
    switch (kind) {
        case 3: return rounded(x + y);
        case 4: return rounded(x - y);
        case 5: return rounded(x * y);
        case 6: return rounded(x * value(rounded(double(1.0f / float(y)))));
        case 8: return a ^ 0x8000;
        case 9: return x == y ? a | b : rounded(std::fmin(x, y));
        case 10: return x == y ? a & b : rounded(std::fmax(x, y));
    }
    const double turns = x * value(12568), fraction = value(rounded(turns - std::trunc(value(rounded(turns)))));
    const double centred = fraction == 0 ? fraction : fraction - std::nearbyint(fraction);
    return std::fabs(centred) == 0.5 ? 0 : rounded(std::sin(centred * double(6.2831855f)));
}
// 256 pairs through one operation: read, worked out, kept (which clamps to 0 to 1), then the same of the value turned over
// (kind 8), so that the negative half is seen too. The second kernel has one output, the sum of nothing.
static Made one_operation(u32 kind, const std::vector<u16> &a, const std::vector<u16> &b)
{
    Made m;
    std::vector<u32> s(2048 / 4, 0);
    s[0] = 5; s[2] = s[3] = 1; s[4] = 2048; s[5] = 24; // its place: a word of the plan that is 0
    const u32 n = (u32)a.size();
    std::vector<u16> ops;
    auto op = [&](u32 k, u32 target, u32 x, u32 y) { ops.insert(ops.end(), { (u16)k, (u16)target, (u16)x, (u16)y }); };
    u32 at = 0, pass = 0;
    auto end = [&](u32 count) { s[8 + 4 * pass] = at; s[9 + 4 * pass] = count; at += count; pass++; };
    for (u32 i = 0; i < n; i++) op(0, i, i, 0), op(1, n + i, b[i], 0);
    end(2 * n);
    for (u32 i = 0; i < n; i++) op(kind, 2 * n + i, i, n + i);
    end(n);
    for (u32 i = 0; i < n; i++) op(8, 3 * n + i, 2 * n + i, 2 * n + i);
    end(n);
    for (u32 i = 0; i < n; i++) op(2, 4 * n + i, 2 * n + i, i);
    end(n);
    for (u32 i = 0; i < n; i++) op(2, 5 * n + i, 3 * n + i, n + i);
    end(n);
    m.plan.resize(2048 + ops.size() * 2);
    memcpy(m.plan.data(), s.data(), 2048);
    memcpy(m.plan.data() + 2048, ops.data(), ops.size() * 2);
    m.input.resize(n * 2);
    memcpy(m.input.data(), a.data(), n * 2);
    m.weights.resize(16);
    for (u32 turned = 0; turned < 2; turned++) for (u32 i = 0; i < n; i++) {
        const u16 v = operation(kind, a[i], b[i]) ^ (turned ? 0x8000 : 0);
        m.want.push_back(nan16(v) ? 0x7e00 : value(v) <= 0 ? 0 : value(v) >= 1 ? 0x3c00 : v);
    }
    return m;
}
static std::vector<std::pair<u32, Made>> operations()
{
    std::vector<std::pair<u32, Made>> all;
    auto some = [](bool any) { return any ? (u16)below(65536) : (u16)(below(2) << 15 | (0x2c00 + below(0x1c00))); };
    for (u32 kind : { 3, 4, 5, 6, 8, 9, 10, 11 }) for (int round = 0; round < (kind == 11 ? 32 : 24); round++) {
        std::vector<u16> a, b;
        while (a.size() < 256) {
            const u16 x = some(round & 1), y = some(round & 1);
            // What the title feeds it is finite, and it divides by no zero.
            if (nan16(operation(kind, x, y)) || (x & 0x7c00) == 0x7c00 || (y & 0x7c00) == 0x7c00) continue;
            a.push_back(x); b.push_back(y);
        }
        all.push_back({ kind, one_operation(kind, a, b) });
    }
    return all;
}
// How many of `got` are not `want`; `far`: the largest distance in last places.
static u32 wrong(const u16 *got, const std::vector<u16> &want, u32 &far)
{
    u32 n = 0;
    for (size_t i = 0; i < want.size(); i++) if (got[i] != want[i]) { n++; far = std::max(far, (u32)std::abs((int)got[i] - (int)want[i])); }
    return n;
}
CPP

cat > "$tmp/check.cpp" <<'CPP'
#include "made.h"
#include <algorithm>
#include <functional>
#include <ucontext.h>

// What the kernels use of Metal's language.
#define uint u32
#define ulong u64
#define ushort u16
#define uchar uint8_t
#define half _Float16
struct uint2 { u32 x, y; };
struct uint4 { u32 x, y, z, w; };
struct packed_half4 { half v[4]; };
struct half4 {
    half x, y, z, w;
    explicit half4(half v) : x(v), y(v), z(v), w(v) {}
    explicit half4(const packed_half4 &p) : x(p.v[0]), y(p.v[1]), z(p.v[2]), w(p.v[3]) {}
    half &operator[](u32 i) { return (&x)[i]; }
};
template <class T, class F> static T as_type(F f) { static_assert(sizeof(T) == sizeof(F), "sizes"); T t; memcpy(&t, &f, sizeof t); return t; }
static u16 bits(half h) { return as_type<u16>(h); }
// Rounded once: the product of two halves is exact in a double, and the sum is brought to odd before it is rounded.
static half fma(half a, half b, half c)
{
    const double p = (double)a * (double)b, s = p + (double)c, t = s - p;
    const double lost = (p - (s - t)) + ((double)c - t);
    u64 v = as_type<u64>(s);
    if (lost != 0 && std::isfinite(s) && (v & 1) == 0) v += (lost > 0) == (s > 0) ? 1 : ~0ull;
    return as_type<half>(rounded(as_type<double>(v)));
}
static half fmax(half a, half b) { return (half)std::fmax((float)a, (float)b); }
static half fmin(half a, half b) { return (half)std::fmin((float)a, (float)b); }
using std::fabs;
using std::min;
using std::rint;
using std::trunc;
namespace precise { using std::sin; }
#define device
#define constant const
#define thread
#define threadgroup
#define kernel static
struct mem_flags { enum { mem_threadgroup }; };
static void barrier_at(int line);
#define threadgroup_barrier(flags) barrier_at(__LINE__)
#include "kernels.inc"
#define CHECK(what) do { if (!(what)) { printf("line %d: %s\n", __LINE__, #what); exit(1); } } while (0)

// A thread group: its threads take turns, each running until a barrier or its end. Every thread has to come to the same
// barrier, as Metal asks.
struct Fiber { ucontext_t context; std::vector<char> stack; int at, passed; bool done; };
static ucontext_t scheduler;
static Fiber *running;
static std::function<void(u32)> body;
static u32 body_thread;
static void barrier_at(int line)
{
    Fiber *me = running;
    me->at = line;
    me->passed++;
    swapcontext(&me->context, &scheduler);
}
static void fiber_main()
{
    body(body_thread);
    running->done = true;
    swapcontext(&running->context, &scheduler);
}
static void run_group(u32 threads, const std::function<void(u32)> &f)
{
    static std::vector<Fiber> fibers;
    if (fibers.size() < threads) fibers.resize(threads);
    body = f;
    std::vector<u32> order(threads);
    for (u32 i = 0; i < threads; i++) {
        order[i] = i;
        Fiber &t = fibers[i];
        if (t.stack.empty()) t.stack.resize(64 << 10);
        getcontext(&t.context);
        t.context.uc_stack.ss_sp = t.stack.data();
        t.context.uc_stack.ss_size = t.stack.size();
        t.context.uc_link = nullptr;
        t.at = t.passed = 0;
        t.done = false;
        makecontext(&t.context, fiber_main, 0);
    }
    for (bool more = true; more;) {
        std::shuffle(order.begin(), order.end(), rng);
        for (u32 i : order) {
            running = &fibers[i];
            body_thread = i;
            swapcontext(&scheduler, &running->context);
        }
        more = !fibers[0].done;
        for (u32 i = 1; i < threads; i++) CHECK(fibers[i].done == fibers[0].done && fibers[i].passed == fibers[0].passed);
    }
}

// Both kernels over `m`, with cells and trunk full of rubbish before; nothing past their ends may be touched.
struct Ran { std::vector<u16> trunk, result; };
static Ran run(const Made &m)
{
    enum { CELLS = 2048, TRUNK = 2048, SPARE = 64 };
    std::vector<u16> cells(CELLS + SPARE);
    Ran r = { std::vector<u16>(TRUNK + SPARE), {} };
    const Shape &s = *(const Shape *)m.plan.data();
    r.result.resize(s.outputs + SPARE);
    for (auto *v : { &cells, &r.trunk, &r.result }) for (u16 &x : *v) x = (u16)rng();
    const auto cells0 = cells, trunk0 = r.trunk, result0 = r.result;
    const Job j = { &s, m.weights.data(), (const half *)m.input.data(), (half *)r.trunk.data(), (half *)r.result.data(), s.outputs };
    run_group(256, [&](u32 t) { character_graph_trunk(j, cells.data(), t); });
    std::vector<u32> order(s.outputs);
    for (u32 i = 0; i < s.outputs; i++) order[i] = i;
    std::shuffle(order.begin(), order.end(), rng);
    for (u32 i : order) character_graph_wide(j, i);
    for (u32 i = 0; i < 40; i++) character_graph_wide(j, s.outputs + i); // the last group's threads past the end
    CHECK(std::equal(cells.begin() + CELLS, cells.end(), cells0.begin() + CELLS));
    CHECK(std::equal(r.trunk.begin() + TRUNK, r.trunk.end(), trunk0.begin() + TRUNK));
    CHECK(std::equal(r.result.begin() + s.outputs, r.result.end(), result0.begin() + s.outputs));
    return r;
}

int main(int, char **argv)
{
    static_assert(sizeof(Shape) == 1952 && sizeof(Job) == 48, "as the plan and the command lay them out");
    for (u32 h = 0; h < 65536; h++) if (!nan16((u16)h)) CHECK(rounded(value((u16)h)) == h);
    CHECK(bits(fma(as_type<half>(u16(0x3c01)), as_type<half>(u16(0x3e00)), as_type<half>(u16(0x8001)))) == 0x3e01); // rounded once
    CHECK(rounded(value(0x3c01) * value(0x3e00)) == 0x3e02);                                                       // twice
    const std::vector<Made> all = characters(argv[1]);
    u32 bad = 0, far = 0, sums = 0;
    for (const Made &m : all) { const Ran r = run(m); bad += wrong(r.result.data(), m.want, far); sums += (u32)m.want.size(); }
    printf("character graph: %zu characters, %u of %u halves differ from the steps followed in turn\n", all.size(), bad, sums);
    u32 one = 0, of = 0;
    for (const auto &o : operations()) {
        const Ran r = run(o.second);
        const u32 n = wrong(r.trunk.data(), o.second.want, far);
        if (n) printf("operation %u: %u differ\n", o.first, n);
        one += n; of += (u32)o.second.want.size();
    }
    printf("character graph: the input step's operations, %u of %u differ\n", one, of);
    return bad || one || all.empty();
}
CPP
# Each operation of 16-bit floats rounds, also where the processor has none and works in 32 bits.
cxx=${CXX:-clang++}
each=
echo '_Float16 f(_Float16 a) { return a * a + a; }' > "$tmp/try.cpp"
for option in "-Xclang -ffloat16-excess-precision=none" "-fexcess-precision=16"; do
    if $cxx -Werror $option -c "$tmp/try.cpp" -o "$tmp/try.o" 2> /dev/null; then each=$option; break; fi
done
$cxx -std=c++17 -O2 -g ${CHARACTER_GRAPH_CFLAGS:-} -ffp-contract=off $each -Wall -Wno-attributes -Wno-unknown-attributes \
    -Wno-ignored-attributes -Wno-unused-function -Wno-deprecated-declarations -D_XOPEN_SOURCE=700 -D_DARWIN_C_SOURCE -I"$tmp" "$tmp/check.cpp" -o "$tmp/check"
"$tmp/check" "$made"

[ "$(uname)" = Darwin ] || exit 0
cat > "$tmp/metal.mm" <<'CPP'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include "made.h"
static id<MTLDevice> device;
#include "character-graph.h"
struct Bound { id<MTLBuffer> plan, weights, input, trunk, result; };
static id<MTLBuffer> buffer(const std::vector<uint8_t> &v) { return [device newBufferWithBytes:v.data() length:v.size() options:MTLResourceStorageModeShared]; }
static Bound bind(const Made &m)
{
    Bound b = { buffer(m.plan), buffer(m.weights), buffer(m.input), [device newBufferWithLength:4096 options:MTLResourceStorageModeShared],
        [device newBufferWithLength:m.want.size() * 2 + 128 options:MTLResourceStorageModeShared] };
    memset(b.trunk.contents, 0xa3, b.trunk.length);
    memset(b.result.contents, 0xa3, b.result.length);
    return b;
}
// All of them in one command, as the bridge runs a frame's. Whether it ran, with nothing written past the results.
static bool run(id<MTLCommandQueue> queue, const std::vector<Bound> &all, const std::vector<u32> &outputs)
{
    std::vector<u64> words;
    id<MTLCommandBuffer> commands = [queue commandBuffer];
    id<MTLComputeCommandEncoder> compute = [commands computeCommandEncoderWithDispatchType:MTLDispatchTypeConcurrent];
    for (size_t i = 0; i < all.size(); i++) {
        const Bound &b = all[i];
        for (id<MTLBuffer> u : { b.plan, b.weights, b.input, b.trunk, b.result }) {
            [compute useResource:u usage:MTLResourceUsageRead | MTLResourceUsageWrite];
            words.push_back(u.gpuAddress);
        }
        words.push_back(outputs[i]);
    }
    const int jobs = character_graph_jobs(1 + words.size()), ran = jobs == (int)all.size() && character_graph_run(compute, words.data(), jobs);
    [compute endEncoding]; [commands commit]; [commands waitUntilCompleted];
    if (commands.error) printf("  %s\n", commands.error.localizedDescription.UTF8String);
    for (size_t i = 0; i < all.size(); i++) for (u32 k = 2 * outputs[i]; k < all[i].result.length; k++)
        if (((uint8_t *)all[i].result.contents)[k] != 0xa3) { printf("  written past the results\n"); return false; }
    return ran && !commands.error;
}
int main(int, char **argv)
{
    @autoreleasepool {
        device = MTLCreateSystemDefaultDevice();
        if (!device) { printf("no Metal device: SKIPPED\n"); return 0; }
        printf("%s, %s\n", device.name.UTF8String, NSProcessInfo.processInfo.operatingSystemVersionString.UTF8String);
        for (u64 len : { 0, 1, 2, 6, 8, 1 + 6 * 33 }) if (character_graph_jobs(len)) { printf("a command of %llu words was taken\n", len); return 1; }
        if (character_graph_jobs(7) != 1 || character_graph_jobs(1 + 6 * 32) != 32) { printf("a command was not taken\n"); return 1; }
        id<MTLCommandQueue> queue = [device newCommandQueue];
        const std::vector<Made> all = characters(argv[1]);
        u32 bad = 0, far = 0, sums = 0;
        for (size_t jobs : { (size_t)1, (size_t)2, all.size(), (size_t)32 }) for (size_t first = 0; first < all.size(); first++) @autoreleasepool {
            std::vector<Bound> bound; std::vector<u32> outputs;
            for (size_t i = 0; i < jobs; i++) { bound.push_back(bind(all[(first + i) % all.size()])); outputs.push_back((u32)all[(first + i) % all.size()].want.size()); }
            if (!run(queue, bound, outputs)) { printf("the kernels did not run\n"); return 1; }
            for (size_t i = 0; i < jobs; i++) { bad += wrong((u16 *)bound[i].result.contents, all[(first + i) % all.size()].want, far); sums += outputs[i]; }
        }
        printf("character graph on this GPU: %u of %u halves differ from the steps followed in turn\n", bad, sums);
        u32 one = 0, of = 0, sine = 0, sines = 0, sine_far = 0;
        for (const auto &o : operations()) @autoreleasepool {
            const Bound b = bind(o.second);
            if (!run(queue, { b }, { 1 })) { printf("the kernels did not run\n"); return 1; }
            u32 off = 0;
            const u32 n = wrong((u16 *)b.trunk.contents, o.second.want, off);
            if (o.first == 11) for (size_t i = 0; i < o.second.want.size(); i++) { const u16 g = ((u16 *)b.trunk.contents)[i], w = o.second.want[i]; if (g != w) printf("  sine of %04x: %04x, not %04x (%s)\n", ((const u16 *)o.second.input.data())[i % 256], g, w, i < 256 ? "itself" : "turned over"); }
            if (o.first == 11) { sine += n; sines += (u32)o.second.want.size(); sine_far = std::max(sine_far, off); }
            else { if (n) printf("operation %u: %u differ, by %u at most\n", o.first, n, off); one += n; of += (u32)o.second.want.size(); }
        }
        printf("character graph on this GPU: the input step's operations, %u of %u differ; its sines, %u of %u, by %u in the last place at most\n", one, of, sine, sines, sine_far);
        // The GPU's sine is not the C library's: the last place may differ.
        return bad || one || sine_far > 1 || all.empty();
    }
}
CPP
clang++ -std=c++17 -fobjc-arc -O1 -Wall -Wno-unused-function -I"$tmp" -Itools/metal/bridge -framework Foundation -framework Metal "$tmp/metal.mm" -o "$tmp/metal"
MTL_DEBUG_LAYER=1 "$tmp/metal" "$made"
