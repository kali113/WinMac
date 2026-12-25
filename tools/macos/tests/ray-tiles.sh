#!/bin/sh
# Runs the kernels of WINMAC_RAY_TILE_SORT (tools/metal/bridge/ray-tiles.h) as ordinary C++, every thread of a group in a
# random order from barrier to barrier, against made-up tile lists. Needs a C++ compiler only: no Mac, no title data.
# The same kernels on a Metal device: `ray_tile_lists_are_sorted_on_metal` in crates/winmac-gpu (tools/macos/test-wine.sh).
set -eu
cd "$(dirname "$0")/../../.."
tmp=$(mktemp -d)
trap 'rm -f "$tmp/kernels.inc" "$tmp/check.cpp" "$tmp/check"; rmdir "$tmp"' EXIT
sed -n '/^static NSString \*const RAY_TILES_SOURCE =/,/^    @".*";$/p' tools/metal/bridge/ray-tiles.h |
    sed -n 's/^    @"\(.*\)\\n";*$/\1/p' | sed '/^#include/d; /^using namespace/d' > "$tmp/kernels.inc"
grep -q 'kernel void ray_tiles_table' "$tmp/kernels.inc" || { echo "the kernels were not found" >&2; exit 1; }
cat > "$tmp/check.cpp" <<'CPP'
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <functional>
#include <random>
#include <vector>
#include <ucontext.h>

// What the kernels use of Metal's language.
typedef uint32_t u32;
typedef uint64_t u64;
#define uint u32
#define ulong u64
struct uint4 { u32 x, y, z, w; };
#define device
#define constant const
#define kernel static
#define threadgroup static
struct atomic_uint { u32 v; };
enum { memory_order_relaxed };
struct mem_flags { enum { mem_threadgroup }; };
static void atomic_store_explicit(atomic_uint *a, u32 v, int) { a->v = v; }
static u32 atomic_load_explicit(const atomic_uint *a, int) { return a->v; }
static u32 atomic_fetch_or_explicit(atomic_uint *a, u32 v, int) { u32 was = a->v; a->v |= v; return was; }
static u32 atomic_fetch_add_explicit(atomic_uint *a, u32 v, int) { u32 was = a->v; a->v += v; return was; }
static u32 popcount(u32 v) { return (u32)__builtin_popcount(v); }
using std::max;
using std::min;
static void barrier_at(int line);
#define threadgroup_barrier(flags) barrier_at(__LINE__)
#include "kernels.inc"
#undef device
#undef constant
#undef kernel
#undef threadgroup
#undef uint
#undef ulong

static std::mt19937 rng(20261226);
static u32 below(u32 n) { return n ? (u32)(rng() % n) : 0; }
#define CHECK(what) do { if (!(what)) { printf("line %d: %s\n", __LINE__, #what); exit(1); } } while (0)

// A thread group: its threads take turns, each running until a barrier or its end. Every thread has to come to the same
// barrier, as Metal asks.
struct Fiber { ucontext_t context; std::vector<char> stack; int at; bool done; };
static ucontext_t scheduler;
static Fiber *running;
static std::function<void(u32)> body;
static u32 body_thread;
static void barrier_at(int line)
{
    Fiber *me = running;
    me->at = line;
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
        t.at = 0;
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
        for (u32 i = 1; i < threads; i++) {
            CHECK(fibers[i].done == fibers[0].done);
            CHECK(fibers[i].done || fibers[i].at == fibers[0].at);
        }
    }
}

enum { HEAP = 256, FIRST = 40, BLOCK = 200, COPIED = 32, LIST = FIRST + 1, GRID = 7, GRID_AT = 2416, REPORT = 136 };
struct Case {
    u32 w = 32, h = 32, least = 512;
    std::vector<u32> n = std::vector<u32>(32, 0);
    std::vector<u32> list, counts, grid, out, report, strides;
    std::vector<uint4> words;
    std::vector<Entry> heap;
    Args a = {};

    // The lists of `n` tiles a class, each in a random order, with some data in the upper halves.
    void fill(bool high)
    {
        const u32 cells = w * h;
        list.assign(cells * 32, 0xfeedfad5u);
        counts.assign(256, 0xdeadu);
        for (u32 c = 0; c < 32; c++) {
            std::vector<u32> all(cells);
            for (u32 k = 0; k < cells; k++) all[k] = (k % w) | (k / w) << 8 | (high ? below(65536) << 16 : 0);
            std::shuffle(all.begin(), all.end(), rng);
            for (u32 k = 0; k < n[c] && k < cells; k++) list[cells * c + k] = all[k];
            counts[8 * c] = n[c];
            counts[8 * c + 1] = counts[8 * c + 2] = 1;
        }
    }
    void bind()
    {
        grid.assign(GRID_AT / 4 + 8, 0x5a5a5a5au);
        grid[GRID_AT / 4] = w;
        grid[GRID_AT / 4 + 1] = h;
        out.assign(list.size() + 64, 0xa3a3a3a3u);
        report.assign(REPORT + 8, 0xa3a3a3a3u);
        report[0] = 0;
        heap.resize(HEAP);
        strides.resize(HEAP);
        words.resize(HEAP);
        for (u32 i = 0; i < HEAP; i++) {
            heap[i] = { (u32 *)(uintptr_t)(0x1000 * (i + 1)), 0x10000ull + i, 0x20000ull + i };
            strides[i] = 0x300 + i;
            words[i] = { i, i + 1, i + 2, i + 3 };
        }
        heap[LIST] = { list.data(), 77, list.size() * 4 };
        heap[GRID] = { grid.data(), 0, grid.size() * 4 };
        a = { heap.data(), strides.data(), words.data(), counts.data(), out.data(), report.data(), 99, list.size() * 4,
              LIST, GRID, FIRST, BLOCK, COPIED, least, GRID_AT, 0 };
    }
    void run()
    {
        run_group(1, [&](u32) { ray_tiles_look(a); });
        std::vector<u32> order(32);
        for (u32 c = 0; c < 32; c++) order[c] = c;
        std::shuffle(order.begin(), order.end(), rng);
        for (u32 c : order) run_group(256, [&](u32 i) { ray_tiles_sort(a, c, i); });
        run_group(32, [&](u32 i) { ray_tiles_table(a, i); });
    }
    // Runs it and checks all of it. `want`: the state expected.
    void check(u32 want)
    {
        const std::vector<u32> list0 = list, counts0 = counts, grid0 = grid, strides0 = strides;
        const std::vector<Entry> heap0 = heap;
        run();
        if (report[0] != want) printf("state %u, expected %u (grid %u x %u)\n", report[0], want, w, h);
        CHECK(report[0] == want);
        // The title's own memory and descriptors, and what lies past ours, are as they were.
        CHECK(list == list0 && counts == counts0 && grid == grid0);
        for (u32 i = 0; i < 8; i++) CHECK(report[REPORT + i] == 0xa3a3a3a3u);
        for (size_t i = list.size(); i < out.size(); i++) CHECK(out[i] == 0xa3a3a3a3u);
        auto same = [](const Entry &p, const Entry &q) { return p.at == q.at && p.view == q.view && p.size == q.size; };
        for (u32 i = 0; i < HEAP; i++) {
            if (i >= BLOCK && i < BLOCK + COPIED) continue;
            CHECK(same(heap[i], heap0[i]) && strides[i] == strides0[i] && words[i].x == i);
        }
        // The copy of the table: the title's entries, but for the list when it is ours.
        for (u32 i = 0; i < COPIED; i++) {
            const u32 from = FIRST + i, to = BLOCK + i;
            const bool ours = from == LIST && want == SORTED;
            const Entry mine = { out.data(), 99, list.size() * 4 };
            CHECK(same(heap[to], ours ? mine : heap0[from]));
            CHECK(strides[to] == strides0[from] && words[to].x == from && words[to].w == from + 3);
        }
        CHECK(report[3] == COPIED);
        if (want != SORTED) return;
        CHECK(report[1] == w && report[2] == h && report[4] == *std::max_element(n.begin(), n.end()));
        const u32 cells = w * h;
        for (u32 c = 0; c < 32; c++) {
            CHECK(report[COUNTS + c] == n[c]);
            std::vector<u32> had(list.begin() + cells * c, list.begin() + cells * c + n[c]);
            std::vector<u32> now(out.begin() + cells * c, out.begin() + cells * c + n[c]);
            for (u32 k = n[c]; k < cells; k++) CHECK(out[cells * c + k] == 0xa3a3a3a3u);
            CHECK(report[RESULTS + c] == (n[c] == 0 ? 0u : n[c] < least ? 1u : 2u));
            if (n[c] >= least) {
                auto place = [&](u32 key) { return (key & 255) * h + (key >> 8 & 255); };
                std::sort(had.begin(), had.end(), [&](u32 p, u32 q) { return place(p) < place(q); });
            }
            CHECK(had == now); // the same words, each once
            u32 sum = 0, mixed = 0;
            for (u32 key : now) sum += key, mixed += (key ^ (key >> 15)) * 2654435761u;
            if (n[c]) CHECK(report[SUMS + c] == sum && report[MIXES + c] == mixed);
        }
    }
};

int main()
{
    int good = 0, left = 0;
    // Grids of every shape, lists from none to all of the screen, the limit from 1 to more than a list holds.
    const u32 grids[][2] = { {1, 1}, {1, 256}, {256, 1}, {31, 17}, {32, 32}, {33, 31}, {70, 39}, {80, 68}, {120, 135}, {140, 156}, {255, 256}, {256, 256} };
    for (auto &g : grids) for (int round = 0; round < 4; round++) {
        Case t;
        t.w = g[0], t.h = g[1];
        const u32 cells = t.w * t.h;
        t.least = round == 0 ? 1 : round == 1 ? min(512u, cells) : 1 + below(cells);
        for (u32 c = 0; c < 32; c++) t.n[c] = round == 1 && c % 3 ? 0 : below(cells + 1);
        t.n[below(32)] = cells;
        t.n[below(32)] = t.least;
        t.n[below(32)] = t.least - 1;
        t.fill(round & 1);
        t.bind();
        t.check(t.least <= *std::max_element(t.n.begin(), t.n.end()) ? SORTED : LEFT + 7);
        // Again over what the first run left behind, as a list that runs twice does.
        t.out.assign(t.out.size(), 0xa3a3a3a3u);
        t.bind();
        t.check(t.least <= *std::max_element(t.n.begin(), t.n.end()) ? SORTED : LEFT + 7);
        good += 2;
    }
    // Everything that is not as expected: the table keeps the title's list.
    struct Wrong { const char *what; u32 state; std::function<void(Case &)> make; };
    const std::vector<Wrong> wrongs = {
        { "no list", 1, [](Case &t) { t.heap[LIST].at = nullptr; } },
        { "an empty list", 1, [](Case &t) { t.heap[LIST].size = 3; } },
        { "no grid", 2, [](Case &t) { t.heap[GRID].at = nullptr; } },
        { "a constant buffer that ends before the grid", 2, [](Case &t) { t.heap[GRID].size = GRID_AT + 7; } },
        { "no width", 3, [](Case &t) { t.grid[GRID_AT / 4] = 0; } },
        { "a height past a byte", 3, [](Case &t) { t.grid[GRID_AT / 4 + 1] = 257; } },
        { "a grid that is no size", 3, [](Case &t) { t.grid[GRID_AT / 4] = 0x3f800000; } },
        { "a list shorter than its classes", 4, [](Case &t) { t.heap[LIST].size -= 4; } },
        { "a list longer than our copy", 5, [](Case &t) { t.a.bytes -= 4; } },
        { "a count past its class", 6, [](Case &t) { t.counts[8 * 5] = t.w * t.h + 1; } },
        { "a count that is no count", 6, [](Case &t) { t.counts[8 * 31] = 0xffffffffu; } },
        { "arguments that are no single row", 6, [](Case &t) { t.counts[8 * 18 + 1] = 2; } },
        { "short lists only", 7, [](Case &t) { t.a.least = 5000; } },
        { "a tile twice in a long list", 8, [](Case &t) { t.list[t.w * t.h * 18 + 700] = t.list[t.w * t.h * 18 + 3]; } },
        { "a tile twice in a short list", 8, [](Case &t) { t.list[t.w * t.h * 2 + 9] = t.list[t.w * t.h * 2 + 3] ^ 0x70000; } },
        { "a tile right of the grid", 8, [](Case &t) { t.list[t.w * t.h * 18 + 1] = t.w; } },
        { "a tile below the grid", 8, [](Case &t) { t.list[t.w * t.h * 18 + 1] = t.h << 8; } },
    };
    for (const Wrong &wrong : wrongs) for (int round = 0; round < 4; round++) {
        Case t;
        t.w = 40 + below(30), t.h = 30 + below(30);
        t.n[2] = 20 + below(100), t.n[18] = 800 + below(300), t.n[19] = 600;
        t.fill(round & 1);
        t.bind();
        wrong.make(t);
        t.check(LEFT + wrong.state);
        left++;
    }
    printf("ray tiles: %d runs sorted or left as they were, %d wrong inputs left to the title\n", good, left);
}
CPP
"${CXX:-c++}" -std=c++17 -O1 -g ${RAY_TILES_CFLAGS:-} -Wall -Wno-attributes -Wno-unknown-attributes -Wno-deprecated-declarations -D_XOPEN_SOURCE=700 -D_DARWIN_C_SOURCE \
    -I"$tmp" "$tmp/check.cpp" -o "$tmp/check"
"$tmp/check"
