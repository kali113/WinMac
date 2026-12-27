#!/bin/sh
# Verifies the opt-in Metal 4 live command path (WINMAC_METAL4_CMD=1):
# 1. Builds the full dual-arch bridge (x86_64 .so + arm64 .dylib).
# 2. Compiles the bridge with -DWINMAC_HAVE_MTL4=0 at macOS 15.0 on both arches.
# 3. On macOS 26+ Apple Silicon, loads arm64-unix/winmac_metal.dylib with
#    WINMAC_METAL4_CMD=1 and WINMAC_METAL_GPU_TIMES=1 and runs live GPU
#    command streams exercising K_FILL, K_COPY, K_BARRIER, K_CLEAR_UAV,
#    K_UPLOAD, K_COPY_TEXTURE, K_CLEAR_RECT, K_PASS/K_END_PASS, K_RESOLVE,
#    K_DOWNLOAD, K_DRAIN, and wait_serial(), in two submissions.
# 4. Runs the same program with the main queue replaced between its submissions
#    (WINMAC_MTL4_TEST_QUEUE_REPLACE=1).
# 5. Checks how a lost queue is handled (tools/metal/bridge/mtl4-lifeline.h) from
#    inside the bridge: requests, epochs, fault reports and what follows from a
#    test, without the GPU.
# 6. The same on the GPU: queues that are said to be lost, or are held up by an
#    event, are replaced and work goes on. No queue is really lost.
set -eu

ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
TMP=$(mktemp -d "${TMPDIR:-/tmp}/mtl4-cmd-test.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

MINGW_CC=${WINDOWS_CC:-$(command -v x86_64-w64-mingw32-gcc || true)}
if [ -z "$MINGW_CC" ]; then
    echo "mtl4-cmd.sh: x86_64-w64-mingw32-gcc not found" >&2
    exit 1
fi

# 1. Full dual-arch bridge build.
sh "$ROOT/tools/macos/metal-bridge.sh" "$TMP/out" "$MINGW_CC"
test -f "$TMP/out/x86_64-unix/winmac_metal.so"
test -f "$TMP/out/arm64-unix/winmac_metal.dylib"
nm -gU "$TMP/out/x86_64-unix/winmac_metal.so" | grep -q ___wine_unix_call_funcs
nm -gU "$TMP/out/arm64-unix/winmac_metal.dylib" | grep -q ___wine_unix_call_funcs

# 2. Verify -DWINMAC_HAVE_MTL4=0 compiles cleanly on both x86_64 and arm64 at macOS 15.0.
sed -n '/^#import <AppKit\/AppKit.h>/,/^OBJC$/p' "$ROOT/tools/macos/metal-bridge.sh" | sed '$d' > "$TMP/bridge.m"
for arch in x86_64 arm64; do
    /usr/bin/clang -include "$TMP/out/winmac-family.h" -arch "$arch" \
        -mmacosx-version-min=15.0 -DWINMAC_HAVE_MTL4=0 -O2 -fobjc-arc -Wall -Wno-unused-function \
        -Werror=unguarded-availability-new \
        -iquote "$ROOT/tools/metal/frame-replay" -iquote "$ROOT/tools/metal/bridge" \
        -I"$ROOT" -c -x objective-c "$TMP/bridge.m" -o "$TMP/bridge-$arch.o"
done

# 3. Live Metal 4 execution smoke test on macOS 26+ Apple Silicon.
{
    cat <<'HDR'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <dlfcn.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
typedef uint64_t u64;
HDR
    sed -n '/^#define ABI /p; /^struct init_args /p; /^struct release_args /p; /^struct submit_args /p; /^struct wait_args /p; /^struct texture_args /p; /^struct new_buffer_args /p; /^struct memory_args /p; /^struct view_args /p; /^struct buffer_view_args /p' "$ROOT/tools/macos/metal-bridge.sh"
    cat <<'OBJC'
static u64 f32_bits(float v) { uint32_t u = 0; memcpy(&u, &v, 4); return (u64)u; }

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc != 2) return 2;
        void *lib = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
        if (!lib) { fprintf(stderr, "dlopen failed: %s\n", dlerror()); return 3; }
        uint32_t (**calls)(void *) = dlsym(lib, "__wine_unix_call_funcs");
        if (!calls) { fprintf(stderr, "missing __wine_unix_call_funcs\n"); return 4; }

        _Atomic u64 comp = 0, errs = 0, gpu_ns = 0;
        struct init_args ia;
        memset(&ia, 0, sizeof(ia));
        ia.abi = ABI;
        ia.completion = (u64)(uintptr_t)&comp;
        ia.errors = (u64)(uintptr_t)&errs;
        ia.gpu_ns = (u64)(uintptr_t)&gpu_ns;
        if (calls[0](&ia) || !ia.ok) {
            fprintf(stderr, "init failed: %s\n", ia.err);
            return 5;
        }

        // Create two 64 KiB shared buffers (A and B) and one 64 KiB readback buffer (C).
        struct new_buffer_args ba = { .len = 65536 }, bb = { .len = 65536 }, bc = { .len = 65536 };
        if (calls[16](&ba) || !ba.ok || calls[16](&bb) || !bb.ok || calls[16](&bc) || !bc.ok) {
            fprintf(stderr, "make_buffer failed\n");
            return 6;
        }
        memset((void *)(uintptr_t)ba.cpu, 0, 65536);
        memset((void *)(uintptr_t)bb.cpu, 0, 65536);
        memset((void *)(uintptr_t)bc.cpu, 0, 65536);

        // Create 2D RGBA8Unorm textures: t_src, t_dst, t_msaa (4x), t_res (1x).
        // MTLTextureType2D = 2, MTLTextureType2DMultisample = 4, MTLPixelFormatRGBA8Unorm = 70
        // Usage: ShaderRead(1) | ShaderWrite(2) | RenderTarget(4) = 7; storage: Private = 2
        struct texture_args t_src = { .type = 2, .format = 70, .width = 16, .height = 16, .depth = 1, .layers = 1, .levels = 1, .samples = 1, .usage = 7, .storage = 2 };
        struct texture_args t_dst = t_src;
        struct texture_args t_msaa = { .type = 4, .format = 70, .width = 16, .height = 16, .depth = 1, .layers = 1, .levels = 1, .samples = 4, .usage = 4, .storage = 2 };
        struct texture_args t_res = { .type = 2, .format = 70, .width = 16, .height = 16, .depth = 1, .layers = 1, .levels = 1, .samples = 1, .usage = 5, .storage = 2 };
        if (calls[9](&t_src) || !t_src.ok || calls[9](&t_dst) || !t_dst.ok
            || calls[9](&t_msaa) || !t_msaa.ok || calls[9](&t_res) || !t_res.ok) {
            fprintf(stderr, "make_texture failed\n");
            return 7;
        }

        // Stream 1: K_FILL(A, 0x5A), K_COPY(A->B), K_CLEAR_UAV(mode 0 buf B[256..512] = 0x11223344),
        //           K_BARRIER, K_UPLOAD(A->t_src), K_COPY_TEXTURE(t_src->t_dst),
        //           K_CLEAR_RECT(t_dst [0..8, 0..8] = (1,0,0,1)), K_DRAIN(1),
        //           K_DOWNLOAD(t_dst -> C[0..]),
        //           K_PASS(t_msaa clear green) + K_END_PASS + K_RESOLVE(t_msaa->t_res) + K_DOWNLOAD(t_res -> C[4096..]).
        u64 s[512];
        u64 n = 0;
        // K_FILL = 4, len 5
        s[n++] = 4ull | (5ull << 16); s[n++] = ba.handle; s[n++] = 0; s[n++] = 4096; s[n++] = 0x5A;
        // K_COPY = 3, len 6 (A[0..1024] -> B[0..1024])
        s[n++] = 3ull | (6ull << 16); s[n++] = ba.handle; s[n++] = 0; s[n++] = bb.handle; s[n++] = 0; s[n++] = 1024;
        // K_CLEAR_UAV = 25, len 8 (mode 0 buffer B, off 256, 64 dwords = 0x11223344)
        s[n++] = 25ull | (8ull << 16); s[n++] = 0; s[n++] = bb.handle; s[n++] = 256; s[n++] = 64; s[n++] = 0; s[n++] = 0x11223344ull; s[n++] = 0;
        // K_BARRIER = 2, len 1
        s[n++] = 2ull | (1ull << 16);
        // K_UPLOAD = 17, len 14 (A -> t_src, 16x16 RGBA8, bpr=256, bpi=4096)
        s[n++] = 17ull | (14ull << 16);
        s[n++] = ba.handle; s[n++] = 0; s[n++] = 256; s[n++] = 4096;
        s[n++] = t_src.handle; s[n++] = 0; s[n++] = 0;
        s[n++] = 0; s[n++] = 0; s[n++] = 0;
        s[n++] = 16; s[n++] = 16; s[n++] = 1;
        // K_COPY_TEXTURE = 20, len 16 (t_src -> t_dst)
        s[n++] = 20ull | (16ull << 16);
        s[n++] = t_src.handle; s[n++] = 0; s[n++] = 0; s[n++] = 0; s[n++] = 0; s[n++] = 0;
        s[n++] = 16; s[n++] = 16; s[n++] = 1;
        s[n++] = t_dst.handle; s[n++] = 0; s[n++] = 0; s[n++] = 0; s[n++] = 0; s[n++] = 0;
        // K_CLEAR_RECT = 44, len 10 (t_dst [0..8, 0..8] float (1.0, 0.0, 0.0, 1.0))
        s[n++] = 44ull | (10ull << 16);
        s[n++] = t_dst.handle; s[n++] = 0; s[n++] = 0; s[n++] = 1; s[n++] = 0;
        s[n++] = 0; s[n++] = 8ull | (8ull << 32);
        s[n++] = f32_bits(1.0f) | (f32_bits(0.0f) << 32);
        s[n++] = f32_bits(0.0f) | (f32_bits(1.0f) << 32);
        // K_DRAIN = 42, len 2 (wait_cpu = 1)
        s[n++] = 42ull | (2ull << 16); s[n++] = 1;
        // K_DOWNLOAD = 18, len 14 (t_dst -> C[0..4096])
        s[n++] = 18ull | (14ull << 16);
        s[n++] = t_dst.handle; s[n++] = 0; s[n++] = 0;
        s[n++] = 0; s[n++] = 0; s[n++] = 0;
        s[n++] = 16; s[n++] = 16; s[n++] = 1;
        s[n++] = bc.handle; s[n++] = 0; s[n++] = 256; s[n++] = 4096;
        // K_PASS = 5, len 53 (clear t_msaa to (0, 1, 0, 1))
        u64 pass_at = n;
        s[n++] = 5ull | (53ull << 16);
        memset(&s[n], 0, 52 * sizeof(u64));
        s[pass_at + 1] = t_msaa.handle;
        s[pass_at + 2] = 0;
        s[pass_at + 3] = 1ull | (0ull << 8); // Clear | Store
        s[pass_at + 4] = f32_bits(0.0f) | (f32_bits(1.0f) << 32);
        s[pass_at + 5] = f32_bits(0.0f) | (f32_bits(1.0f) << 32);
        s[pass_at + 49] = 16; s[pass_at + 50] = 16; s[pass_at + 51] = 4; s[pass_at + 52] = 1;
        n += 52;
        // K_END_PASS = 6, len 1
        s[n++] = 6ull | (1ull << 16);
        // K_RESOLVE = 43, len 7 (t_msaa -> t_res)
        s[n++] = 43ull | (7ull << 16);
        s[n++] = t_msaa.handle; s[n++] = 0; s[n++] = 0;
        s[n++] = t_res.handle; s[n++] = 0; s[n++] = 0;
        // K_DOWNLOAD = 18, len 14 (t_res -> C[4096..8192])
        s[n++] = 18ull | (14ull << 16);
        s[n++] = t_res.handle; s[n++] = 0; s[n++] = 0;
        s[n++] = 0; s[n++] = 0; s[n++] = 0;
        s[n++] = 16; s[n++] = 16; s[n++] = 1;
        s[n++] = bc.handle; s[n++] = 4096; s[n++] = 256; s[n++] = 4096;

        struct submit_args sa = { .stream = (u64)(uintptr_t)s, .words = n };
        if (calls[7](&sa) || !sa.ok) {
            fprintf(stderr, "submit failed at word %llu\n", sa.bad);
            return 8;
        }
        struct wait_args wa = { .serial = sa.serial, .timeout_ms = 5000 };
        if (calls[8](&wa) || wa.done < sa.serial) {
            fprintf(stderr, "wait failed: done=%llu serial=%llu\n", wa.done, sa.serial);
            return 9;
        }
        // Allow feedback handler a moment to finish updating completion_word & CounterHeap.
        for (int i = 0; i < 100 && atomic_load(&comp) < sa.serial; i++) usleep(1000);
        if (atomic_load(&comp) < sa.serial) {
            fprintf(stderr, "completion_word did not advance: %llu < %llu\n", atomic_load(&comp), sa.serial);
            return 10;
        }
        if (atomic_load(&errs) != 0) {
            fprintf(stderr, "GPU error count non-zero: %llu\n", atomic_load(&errs));
            return 11;
        }

        // Verify K_FILL + K_COPY + K_CLEAR_UAV on buffer B.
        const uint8_t *bptr = (const uint8_t *)(uintptr_t)bb.cpu;
        for (int i = 0; i < 256; i++) {
            if (bptr[i] != 0x5A) { fprintf(stderr, "B[%d] = 0x%02x != 0x5A\n", i, bptr[i]); return 12; }
        }
        const uint32_t *bu32 = (const uint32_t *)(bptr + 256);
        for (int i = 0; i < 64; i++) {
            if (bu32[i] != 0x11223344u) { fprintf(stderr, "B_u32[%d] = 0x%08x != 0x11223344\n", i, bu32[i]); return 13; }
        }

        // Verify K_UPLOAD + K_COPY_TEXTURE + K_CLEAR_RECT + K_DOWNLOAD on t_dst -> C[0..].
        const uint8_t *cptr = (const uint8_t *)(uintptr_t)bc.cpu;
        // (0,0) inside [0..8, 0..8] must be red (255, 0, 0, 255).
        if (cptr[0] != 255 || cptr[1] != 0 || cptr[2] != 0 || cptr[3] != 255) {
            fprintf(stderr, "t_dst(0,0) = (%u,%u,%u,%u) != (255,0,0,255)\n", cptr[0], cptr[1], cptr[2], cptr[3]);
            return 14;
        }
        // (12,12) outside clear rect must retain 0x5A uploaded from A.
        const uint8_t *p12 = cptr + 12 * 256 + 12 * 4;
        if (p12[0] != 0x5A || p12[1] != 0x5A || p12[2] != 0x5A || p12[3] != 0x5A) {
            fprintf(stderr, "t_dst(12,12) = (%u,%u,%u,%u) != 0x5A\n", p12[0], p12[1], p12[2], p12[3]);
            return 15;
        }

        // Verify K_PASS(MSAA clear green) + K_RESOLVE + K_DOWNLOAD on t_res -> C[4096..].
        const uint8_t *rptr = cptr + 4096;
        if (rptr[0] != 0 || rptr[1] != 255 || rptr[2] != 0 || rptr[3] != 255) {
            fprintf(stderr, "t_res(0,0) = (%u,%u,%u,%u) != (0,255,0,255)\n", rptr[0], rptr[1], rptr[2], rptr[3]);
            return 16;
        }

        // A second submission, on a new queue when WINMAC_MTL4_TEST_QUEUE_REPLACE=1: new bytes through A to B, and the
        // texture of the first one to C again.
        memset((void *)(uintptr_t)bb.cpu, 0, 65536);
        memset((void *)(uintptr_t)bc.cpu, 0, 65536);
        n = 0;
        s[n++] = 4ull | (5ull << 16); s[n++] = ba.handle; s[n++] = 0; s[n++] = 4096; s[n++] = 0x3C;
        s[n++] = 3ull | (6ull << 16); s[n++] = ba.handle; s[n++] = 0; s[n++] = bb.handle; s[n++] = 0; s[n++] = 1024;
        s[n++] = 18ull | (14ull << 16);
        s[n++] = t_dst.handle; s[n++] = 0; s[n++] = 0;
        s[n++] = 0; s[n++] = 0; s[n++] = 0;
        s[n++] = 16; s[n++] = 16; s[n++] = 1;
        s[n++] = bc.handle; s[n++] = 0; s[n++] = 256; s[n++] = 4096;
        struct submit_args sb = { .stream = (u64)(uintptr_t)s, .words = n };
        if (calls[7](&sb) || !sb.ok || sb.serial <= sa.serial) {
            fprintf(stderr, "second submit went wrong at word %llu\n", sb.bad);
            return 17;
        }
        struct wait_args wb = { .serial = sb.serial, .timeout_ms = 5000 };
        if (calls[8](&wb) || wb.done < sb.serial) {
            fprintf(stderr, "second wait: done=%llu serial=%llu\n", wb.done, sb.serial);
            return 18;
        }
        for (int i = 0; i < 100 && atomic_load(&comp) < sb.serial; i++) usleep(1000);
        if (atomic_load(&comp) < sb.serial || atomic_load(&errs) != 0) {
            fprintf(stderr, "second submission: completion_word %llu, serial %llu, %llu GPU errors\n",
                    atomic_load(&comp), sb.serial, atomic_load(&errs));
            return 19;
        }
        for (int i = 0; i < 1024; i++) {
            if (bptr[i] != 0x3C) { fprintf(stderr, "second B[%d] = 0x%02x != 0x3C\n", i, bptr[i]); return 20; }
        }
        if (cptr[0] != 255 || cptr[1] != 0 || p12[0] != 0x5A) {
            fprintf(stderr, "second t_dst: (0,0) = (%u,%u), (12,12) = %u\n", cptr[0], cptr[1], p12[0]);
            return 21;
        }

        // Release handles cleanly.
        u64 handles[] = { ba.handle, bb.handle, bc.handle, t_src.handle, t_dst.handle, t_msaa.handle, t_res.handle };
        for (size_t i = 0; i < sizeof(handles) / sizeof(handles[0]); i++) {
            struct release_args ra = { .handle = handles[i] };
            calls[5](&ra);
        }
        return 0;
    }
}
OBJC
} > "$TMP/smoke.m"

/usr/bin/clang -arch arm64 -O2 -fobjc-arc -framework Foundation -framework Metal \
    -x objective-c "$TMP/smoke.m" -o "$TMP/smoke"

WINMAC_METAL4_CMD=1 WINMAC_METAL_GPU_TIMES=1 WINMAC_METAL_NO_CACHE=1 \
    "$TMP/smoke" "$TMP/out/arm64-unix/winmac_metal.dylib" > "$TMP/smoke.log" 2>&1 || {
    cat "$TMP/smoke.log"
    exit 1
}

grep -q 'Metal 4 command path active' "$TMP/smoke.log"
if grep -qE 'mtl4 .* failed|MTL4CommandQueueError' "$TMP/smoke.log"; then
    cat "$TMP/smoke.log"
    exit 1
fi

if grep -q 'mtl4 main queue replaced' "$TMP/smoke.log"; then
    echo "mtl4-cmd.sh: a queue was replaced without being asked for" >&2
    cat "$TMP/smoke.log"
    exit 1
fi

# 4. The same program, its second submission on a new queue.
WINMAC_MTL4_TEST_QUEUE_REPLACE=1 WINMAC_METAL4_CMD=1 WINMAC_METAL_GPU_TIMES=1 WINMAC_METAL_NO_CACHE=1 \
    "$TMP/smoke" "$TMP/out/arm64-unix/winmac_metal.dylib" > "$TMP/replace.log" 2>&1 || {
    cat "$TMP/replace.log"
    exit 1
}
if [ "$(grep -c 'mtl4 main queue replaced (1 so far.*WINMAC_MTL4_TEST_QUEUE_REPLACE; now epoch 2; its test ran' "$TMP/replace.log")" != 1 ] \
    || grep -qE 'mtl4 .* failed|MTL4CommandQueueError|mtl4 trail|did not run' "$TMP/replace.log"; then
    cat "$TMP/replace.log"
    exit 1
fi

# 5 and 6. A program with the whole bridge in it, so that it reaches the static functions and their state.
{
    cat "$TMP/bridge.m"
    cat <<'OBJC'
#if !WINMAC_HAVE_MTL4 || !WINMAC_HAVE_MTL4FX
int main(void) { puts("mtl4-lifeline: no Metal 4 in this SDK"); return 0; }
#else
#define CHECK(x) do { if (!(x)) { printf("mtl4-lifeline: line %d: %s\n", __LINE__, #x); exit(1); } } while (0)
static const char *log_path;
// How many lines on stderr so far hold both texts.
static int said(const char *a, const char *b)
{
    fflush(stderr);
    FILE *f = fopen(log_path, "r");
    char line[2048];
    int n = 0;
    while (f && fgets(line, sizeof(line), f)) n += strstr(line, a) && strstr(line, b);
    if (f) fclose(f);
    return n;
}
static struct m4q_life *const lives = m4q_lives;
static void fresh(void)
{
    for (int i = 0; i < 2; i++) {
        atomic_store(&lives[i].epoch, 1);
        atomic_store(&lives[i].extra, 0);
        atomic_store(&lives[i].request, 0);
        lives[i].pause_until = 0;
    }
    atomic_store(&m4q_ended, 0);
    atomic_store(&mtl4_gpu_halted, 0);
    m4q_forget_timeouts();
}
// The cause of the request for a queue, -1 without one; takes it.
static int asked(int which)
{
    enum m4q_cause c;
    return m4q_take(&lives[which], &c) ? (int)c : -1;
}

static void check_decisions(void)
{
    static const struct { enum m4q_cause cause; enum m4q_step step[4]; } want[] = {
        //                untested     ran          no effect    silent
        { M4Q_REVOKED,  { M4Q_ABANDON, M4Q_ABANDON, M4Q_ABANDON, M4Q_ABANDON } },
        { M4Q_TIMEOUTS, { M4Q_TEST,    M4Q_KEEP,    M4Q_FOLLOW,  M4Q_ABANDON } },
        { M4Q_SKIPPED,  { M4Q_TEST,    M4Q_ONE_OFF, M4Q_FOLLOW,  M4Q_LEAVE } },
        { M4Q_FORCED,   { M4Q_FOLLOW,  M4Q_FOLLOW,  M4Q_FOLLOW,  M4Q_FOLLOW } },
    };
    for (int c = 0; c < 4; c++)
        for (int a = 0; a < 4; a++) CHECK(m4q_decide(want[c].cause, (enum m4q_answer)a) == want[c].step[a]);
}

static void check_requests(void)
{
    fresh();
    CHECK(m4q_epoch(M4Q_MAIN) == 1 && m4q_epoch(M4Q_SCREEN) == 1);
    CHECK(asked(M4Q_MAIN) == -1);
    CHECK(m4q_lost(M4Q_MAIN, 1, 0) == 1);
    CHECK(asked(M4Q_SCREEN) == -1); // the other queue has its own
    CHECK(asked(M4Q_MAIN) == M4Q_TIMEOUTS && asked(M4Q_MAIN) == -1);
    // Revoked outranks timeouts, first or last.
    m4q_lost(M4Q_MAIN, 1, 0); m4q_lost(M4Q_MAIN, 1, 1);
    CHECK(asked(M4Q_MAIN) == M4Q_REVOKED);
    m4q_lost(M4Q_MAIN, 1, 1); m4q_lost(M4Q_MAIN, 1, 0);
    CHECK(asked(M4Q_MAIN) == M4Q_REVOKED && asked(M4Q_MAIN) == -1);
    // One queue's epoch says nothing about the other's.
    atomic_store(&lives[M4Q_MAIN].epoch, 3);
    CHECK(m4q_lost(M4Q_SCREEN, 1, 1) == 1 && asked(M4Q_SCREEN) == M4Q_REVOKED && asked(M4Q_MAIN) == -1);
    // An older epoch asks for nothing, and the caller need not halt.
    CHECK(m4q_lost(M4Q_MAIN, 2, 1) == 1 && asked(M4Q_MAIN) == -1);
    // A thread that was held up between looking at the epoch and storing its request: before the current one, and after it.
    m4q_request(&lives[M4Q_MAIN], 2, 1); m4q_lost(M4Q_MAIN, 3, 0);
    CHECK(asked(M4Q_MAIN) == M4Q_TIMEOUTS);
    m4q_lost(M4Q_MAIN, 3, 0); m4q_request(&lives[M4Q_MAIN], 2, 1);
    CHECK(asked(M4Q_MAIN) == M4Q_TIMEOUTS);
    m4q_request(&lives[M4Q_MAIN], 2, 1);
    CHECK(asked(M4Q_MAIN) == -1);
    // A request for a queue that is replaced before it was served.
    m4q_lost(M4Q_MAIN, 3, 1); atomic_fetch_add(&lives[M4Q_MAIN].epoch, 1);
    CHECK(asked(M4Q_MAIN) == -1);
    // Many threads at once: one says revoked, the others are late or report timeouts.
    for (int round = 0; round < 200; round++) {
        dispatch_apply(64, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t i) {
            if (i == 31) m4q_lost(M4Q_MAIN, 4, 1);
            else if (i & 1) m4q_lost(M4Q_MAIN, 4, 0);
            else m4q_request(&lives[M4Q_MAIN], 3, 1);
        });
        CHECK(asked(M4Q_MAIN) == M4Q_REVOKED && asked(M4Q_MAIN) == -1);
    }
    // While no replacement may be tried, the request stays.
    lives[M4Q_MAIN].pause_until = now_ns() + 1000000000ull;
    m4q_lost(M4Q_MAIN, 4, 1);
    CHECK(asked(M4Q_MAIN) == -1);
    lives[M4Q_MAIN].pause_until = 0;
    CHECK(asked(M4Q_MAIN) == M4Q_REVOKED);
    // 32 replacements, not counting a forced one; then the caller halts, for both queues.
    atomic_store(&lives[M4Q_MAIN].epoch, 32);
    CHECK(m4q_lost(M4Q_MAIN, 32, 1) == 1);
    atomic_store(&lives[M4Q_MAIN].epoch, 33);
    atomic_store(&lives[M4Q_MAIN].extra, 1);
    CHECK(m4q_lost(M4Q_MAIN, 33, 1) == 1 && !atomic_load(&m4q_ended));
    atomic_store(&lives[M4Q_MAIN].extra, 0);
    CHECK(m4q_lost(M4Q_MAIN, 32, 1) == 1 && !atomic_load(&m4q_ended));
    CHECK(m4q_lost(M4Q_MAIN, 33, 0) == 0 && atomic_load(&m4q_ended));
    CHECK(m4q_lost(M4Q_SCREEN, 1, 1) == 0);
}

static int fault(const char *where, u64 serial, uint32_t epoch, long code) API_AVAILABLE(macos(26.0))
{
    return mtl4_note_fault_gen(where, serial, epoch, [NSError errorWithDomain:MTL4CommandQueueErrorDomain code:code userInfo:nil]);
}
static int reported(int serial)
{
    char text[64];
    snprintf(text, sizeof(text), "serial %d failed", serial);
    return said(text, "winmac_metal: mtl4 ");
}

static void check_faults(void) API_AVAILABLE(macos(26.0))
{
    const long internal = MTL4CommandQueueErrorInternal, revoked = MTL4CommandQueueErrorAccessRevoked,
               timeout = MTL4CommandQueueErrorTimeout;
    const int notes = m4q_notes_on();
    fresh();
    for (int i = 0; i < 20; i++) CHECK(!fault("submit", 9100 + (u64)i, 1, internal));
    for (int i = 0; i < 20; i++) CHECK(reported(9100 + i) == (i < 16));
    // The first replacement of each queue: an old epoch is not a word, the first fault of the new one is.
    atomic_store(&lives[M4Q_MAIN].epoch, 2);
    u64 count = atomic_load(&mtl4_fault_logged);
    CHECK(!fault("submit", 9201, 1, revoked) && !reported(9201));
    CHECK(atomic_load(&mtl4_fault_logged) == count && asked(M4Q_MAIN) == -1);
    fault("submit", 9202, 2, internal); fault("submit", 9203, 2, internal);
    CHECK(reported(9202) == notes && !reported(9203));
    fault("present_real", 9204, 1, internal);
    CHECK(!reported(9204)); // the display queue is still its first
    atomic_store(&lives[M4Q_SCREEN].epoch, 2);
    fault("present_real", 9205, 2, internal); fault("present_fg_disp", 9206, 2, internal);
    CHECK(reported(9205) == notes && !reported(9206));
    atomic_store(&lives[M4Q_MAIN].epoch, 3);
    fault("present_fg", 9207, 2, internal); fault("mid_cb", 9208, 3, internal);
    CHECK(!reported(9207) && reported(9208) == notes);

    // What ends in a request, and for which queue.
    CHECK(!fault("submit", 9301, 3, revoked) && asked(M4Q_SCREEN) == -1 && asked(M4Q_MAIN) == M4Q_REVOKED);
    CHECK(!fault("present_real", 9302, 2, revoked) && asked(M4Q_MAIN) == -1 && asked(M4Q_SCREEN) == M4Q_REVOKED);
    for (int i = 0; i < 3; i++) {
        CHECK(asked(M4Q_MAIN) == -1);
        CHECK(!fault("submit", 9303, 3, timeout));
        usleep(360000);
    }
    CHECK(asked(M4Q_MAIN) == M4Q_TIMEOUTS && !atomic_load(&mtl4_gpu_halted));
    // Out of replacements: halted, said once.
    atomic_store(&lives[M4Q_MAIN].epoch, 33);
    CHECK(fault("submit", 9304, 33, revoked) == 1 && fault("submit", 9305, 33, revoked) == 1);
    CHECK(atomic_load(&mtl4_gpu_halted) && said("mtl4 halting further submissions", "") == 1);
}

static void check_switched_off(void) API_AVAILABLE(macos(26.0))
{
    fresh();
    CHECK(m4q_lost(M4Q_MAIN, 1, 0) == 0 && m4q_lost(M4Q_SCREEN, 1, 1) == 0);
    fresh();
    CHECK(fault("submit", 9401, 1, MTL4CommandQueueErrorAccessRevoked) == 1 && atomic_load(&mtl4_gpu_halted));
    CHECK(asked(M4Q_MAIN) == -1);
}

// --- On the GPU ---

typedef uint32_t (*entry)(void *);
static struct new_buffer_args shown = { .len = 65536 }, hidden = { .len = 65536 };
static _Atomic u64 comp, errs, busy;
static u64 fill(struct new_buffer_args *b, uint8_t byte)
{
    u64 s[5] = { 4ull | (5ull << 16), b->handle, 0, 4096, byte };
    struct submit_args a = { .stream = (u64)(uintptr_t)s, .words = 5 };
    CHECK(!((entry)__wine_unix_call_funcs[7])(&a) && a.ok);
    return a.serial;
}
static int ends(u64 serial, u64 ms)
{
    struct wait_args w = { .serial = serial, .timeout_ms = ms };
    ((entry)__wine_unix_call_funcs[8])(&w);
    // Done for the bridge is after the callback too, which comes a little later than the event.
    for (int i = 0; i < 200 && w.done >= serial && mtl4_safe_done_serial() < serial; i++) usleep(1000);
    return w.done >= serial;
}
// Submits a fill, waits for it and looks at the bytes.
static void works(uint8_t byte)
{
    CHECK(ends(fill(&shown, byte), 3000));
    const uint8_t *p = (const uint8_t *)(uintptr_t)shown.cpu;
    CHECK(p[0] == byte && p[4095] == byte && !atomic_load(&errs) && !atomic_load(&mtl4_gpu_halted));
}
static double seconds(void) { return (double)now_ns() / 1e9; }

static void check_live(void) API_AVAILABLE(macos(26.0))
{
    struct init_args ia;
    memset(&ia, 0, sizeof(ia));
    ia.abi = ABI;
    ia.completion = (u64)(uintptr_t)&comp;
    ia.errors = (u64)(uintptr_t)&errs;
    ia.gpu_ns = (u64)(uintptr_t)&busy;
    CHECK(!((entry)__wine_unix_call_funcs[0])(&ia) && ia.ok && mtl4_cmd_is_active && mtl4_fx_is_ready);
    CHECK(!((entry)__wine_unix_call_funcs[16])(&shown) && shown.ok);
    CHECK(!((entry)__wine_unix_call_funcs[16])(&hidden) && hidden.ok);
    works(1);

    // Revoked: replaced before the next submission, which runs.
    id first = mtl4_queue;
    CHECK(m4q_lost(M4Q_MAIN, 1, 1));
    works(2);
    CHECK(m4q_epoch(M4Q_MAIN) == 2 && mtl4_queue != first && said("main queue replaced", "macOS revoked it") == 1);
    CHECK(said("macOS revoked it", "its test ran") == 1);

    // Timeouts on a queue that is well: kept.
    mtl4_fault_count = 3;
    m4q_lost(M4Q_MAIN, 2, 0);
    works(3);
    CHECK(m4q_epoch(M4Q_MAIN) == 2 && !mtl4_fault_count && said("keeping the queue", "repeated timeouts") == 1);

    // Metal makes nothing new (no device): nothing changes, and the request waits.
    id second = mtl4_queue;
    id<MTLFence> second_fence = mtl4_fence;
    id<MTLDevice> real = device;
    m4q_lost(M4Q_MAIN, 2, 1);
    pthread_mutex_lock(&submit_lock);
    device = nil;
    m4q_tend(); m4q_tend();
    device = real;
    pthread_mutex_unlock(&submit_lock);
    CHECK(mtl4_queue == second && mtl4_fence == second_fence && m4q_epoch(M4Q_MAIN) == 2);
    CHECK(said("main queue cannot be replaced", "") == 1);
    works(4);
    CHECK(mtl4_queue == second);
    lives[M4Q_MAIN].pause_until = 0;
    works(5);
    CHECK(m4q_epoch(M4Q_MAIN) == 3);

    // Timeouts on a queue that stands still with work in it: given up. Nothing waits for it, not even its slots, and what
    // it does later harms nothing.
    id<MTLSharedEvent> gate = [device newSharedEvent];
    [(id<MTL4CommandQueue>)mtl4_queue waitForEvent:gate value:1];
    u64 stuck = 0;
    for (int i = 0; i < 5; i++) stuck = fill(&hidden, 7);
    CHECK(!ends(stuck, 100));
    m4q_lost(M4Q_MAIN, 3, 0);
    double t = seconds();
    u64 next = fill(&shown, 6);
    CHECK(seconds() - t > 1.9 && seconds() - t < 4 && m4q_epoch(M4Q_MAIN) == 4);
    CHECK(event.signaledValue >= stuck && mtl4_xev.signaledValue >= mtl4_xval && ends(next, 1000));
    t = seconds();
    for (int i = 0; i < 2 * MTL4_CMD_RING; i++) works((uint8_t)(i + 10)); // every slot, twice
    CHECK(seconds() - t < 5);
    CHECK(((const uint8_t *)(uintptr_t)hidden.cpu)[0] == 0);
    gate.signaledValue = 1;
    for (int i = 0; i < 1000 && ((const uint8_t *)(uintptr_t)hidden.cpu)[0] != 7; i++) usleep(1000);
    usleep(50000);
    CHECK(((const uint8_t *)(uintptr_t)hidden.cpu)[0] == 7 && event.signaledValue >= next);
    for (int i = 0; i < 2 * MTL4_CMD_RING; i++) works((uint8_t)(i + 90));

    // Replaced while the old queue still works: the new one starts behind it.
    gate = [device newSharedEvent];
    [(id<MTL4CommandQueue>)mtl4_queue waitForEvent:gate value:1];
    stuck = fill(&hidden, 8);
    pthread_mutex_lock(&submit_lock);
    CHECK(m4q_replace(M4Q_MAIN, (struct m4q_place){ &mtl4_queue, &mtl4_fence, &mtl4_rfence }, M4Q_FORCED, 0));
    pthread_mutex_unlock(&submit_lock);
    CHECK(m4q_epoch(M4Q_MAIN) == 5 && atomic_load(&lives[M4Q_MAIN].extra) == 1);
    next = fill(&shown, 9);
    CHECK(!ends(next, 200) && !ends(stuck, 1));
    gate.signaledValue = 1;
    CHECK(ends(next, 1000) && ((const uint8_t *)(uintptr_t)hidden.cpu)[0] == 8);

    // A submission that counts as done and left no mark: the queue is tested once, and the gap said once.
    works(40);
    CHECK(!said("counts as done", ""));
    u64 lost = last_serial;
    ((u64 *)m4q_marks.contents)[2 * m4q_trails[lost % M4Q_TRAIL].slot + 1] = 0;
    works(41); works(42);
    CHECK(said("counts as done", "") == 1 && said("a one-off", "macOS skipped its work") == 1 && m4q_epoch(M4Q_MAIN) == 5);
    CHECK(said("mtl4 trail (skipped work): first submission", "") == 1);

    // The display queue, held up, with a present the main queue may be waiting for.
    id screen = mtl4_disp_queue;
    id<MTLFence> screen_fence = mtl4_disp_fence;
    static id<MTLSharedEvent> never; // a queue does not keep the event it waits for
    never = [device newSharedEvent];
    [(id<MTL4CommandQueue>)screen waitForEvent:never value:1];
    atomic_store(&mtl4_disp_val, 5);
    mtl4_disp_done_val = 5;
    mtl4_disp_fence_armed = 1;
    // Another thread takes the queue and its epoch as mtl4-fx.h does: they always belong together.
    static _Atomic int stop, bad;
    pthread_mutex_lock(&submit_lock);
    m4q_tend_screen(&mtl4_disp_queue, &mtl4_disp_fence, &mtl4_disp_fence_armed, &mtl4_disp_done_val);
    CHECK(mtl4_disp_queue == screen && mtl4_disp_done_val == 5 && mtl4_disp_fence_armed); // nothing was asked
    dispatch_group_t others = dispatch_group_create();
    dispatch_group_async(others, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        while (!atomic_load(&stop)) {
            pthread_mutex_lock(&m4q_screen_commit);
            if ((mtl4_disp_queue == screen) != (m4q_epoch(M4Q_SCREEN) == 1)) atomic_store(&bad, 1);
            pthread_mutex_unlock(&m4q_screen_commit);
        }
    });
    m4q_lost(M4Q_SCREEN, 1, 0);
    m4q_tend_screen(&mtl4_disp_queue, &mtl4_disp_fence, &mtl4_disp_fence_armed, &mtl4_disp_done_val);
    CHECK(mtl4_disp_queue != screen && mtl4_disp_fence != screen_fence && m4q_epoch(M4Q_SCREEN) == 2);
    CHECK(!mtl4_disp_done_val && !mtl4_disp_fence_armed && mtl4_disp_ev.signaledValue == 5);
    CHECK(said("display queue replaced", "repeated timeouts") == 1 && said("display queue replaced", "its test ran") == 1);
    m4q_lost(M4Q_SCREEN, 2, 1);
    m4q_tend_screen(&mtl4_disp_queue, &mtl4_disp_fence, &mtl4_disp_fence_armed, &mtl4_disp_done_val);
    CHECK(m4q_epoch(M4Q_SCREEN) == 3 && m4q_epoch(M4Q_MAIN) == 5);
    pthread_mutex_unlock(&submit_lock);
    atomic_store(&stop, 1);
    dispatch_group_wait(others, DISPATCH_TIME_FOREVER);
    CHECK(!atomic_load(&bad));
    works(43);

    // Skipped work, and no answer from the queue: left alone, and not tested again at once.
    lost = last_serial;
    ((u64 *)m4q_marks.contents)[2 * m4q_trails[lost % M4Q_TRAIL].slot + 1] = 0;
    gate = [device newSharedEvent];
    [(id<MTL4CommandQueue>)mtl4_queue waitForEvent:gate value:1];
    next = fill(&shown, 44);
    CHECK(said("looking again in 10 s", "") == 1);
    t = seconds();
    next = fill(&shown, 45);
    CHECK(seconds() - t < 1 && m4q_epoch(M4Q_MAIN) == 5);
    gate.signaledValue = 1;
    CHECK(ends(next, 1000));
    works(46);
    CHECK(said("counts as done", "") == 2);

    // Out of replacements with a request already taken in: halted, said once, and nobody is left waiting.
    atomic_store(&lives[M4Q_MAIN].epoch, 34);
    m4q_request(&lives[M4Q_MAIN], 34, 1);
    next = fill(&shown, 47);
    CHECK(atomic_load(&mtl4_gpu_halted) && said("mtl4 halting further submissions", "") == 1 && ends(next, 100));
    m4q_request(&lives[M4Q_SCREEN], 3, 1);
    fill(&shown, 48);
    CHECK(atomic_load(&mtl4_gpu_halted) && m4q_epoch(M4Q_MAIN) == 34);
    CHECK(!atomic_load(&errs) && !said("mtl4", "failed"));
}

int main(int argc, char **argv)
{
    @autoreleasepool {
        if (argc != 3) return 2;
        log_path = argv[2];
        if (!freopen(log_path, "w", stderr)) return 3;
        if (@available(macOS 26.0, *)) {
            if (!strcmp(argv[1], "plain")) { check_decisions(); check_requests(); check_faults(); }
            else if (!strcmp(argv[1], "off")) check_switched_off();
            else check_live();
        }
        fflush(NULL);
        _exit(0);
    }
}
#endif
OBJC
} > "$TMP/lifeline.m"
/usr/bin/clang -include "$TMP/out/winmac-family.h" -arch arm64 -mmacosx-version-min=15.0 -O1 -w -fobjc-arc \
    -Werror=unguarded-availability-new -iquote "$ROOT/tools/metal/frame-replay" -iquote "$ROOT/tools/metal/bridge" \
    -I"$ROOT" -x objective-c "$TMP/lifeline.m" "$ROOT/tools/metal/bridge/dualsense.m" -framework CoreAudio \
    -framework GameController -framework CoreHaptics -framework Metal -framework MetalFX -framework QuartzCore \
    -framework Foundation -framework AppKit -o "$TMP/lifeline"

lifeline() { # name, mode, then the environment
    name=$1 mode=$2
    shift 2
    env "$@" "$TMP/lifeline" "$mode" "$TMP/$name.log" || {
        cat "$TMP/$name.log"
        echo "mtl4-cmd.sh: queue recovery, $name" >&2
        exit 1
    }
}
# 5. Without the GPU deciding anything.
lifeline notes-on plain WINMAC_MTL4_GPU_TRAIL=1
lifeline notes-off plain WINMAC_MTL4_GPU_TRAIL=0
lifeline recovery-off off WINMAC_MTL4_QUEUE_RECOVERY=0
# 6. On the GPU.
lifeline live live WINMAC_METAL4_CMD=1 WINMAC_METAL_NO_CACHE=1

echo "mtl4-cmd.sh: dual-arch build, WINMAC_HAVE_MTL4=0 check, live Metal 4 GPU smoke test and queue replacement passed"
