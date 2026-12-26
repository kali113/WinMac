#!/bin/sh
# WINMAC_METAL_MTL4_MACOS26=1: a real divide by zero is stepped over with the arm64 answer (quotient 0, remainder the
# dividend) in every form of the instruction, and every other fault stays a fault. Needs an x86_64 process: Rosetta on
# a Mac, plain on an x86_64 Linux. On a Mac with Metal 4 it also makes Metal 4 pipelines with the handler in place.
set -eu
cd "$(dirname "$0")/../../.."
if [ "$(uname -s)" = Darwin ]; then
    arch -x86_64 /usr/bin/true 2>/dev/null || { echo "zero-divide: SKIPPED, no Rosetta"; exit 0; }
    x86="-arch x86_64"
else
    [ "$(uname -m)" = x86_64 ] || { echo "zero-divide: SKIPPED, not x86_64"; exit 0; }
    x86=""
fi
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cat > "$dir/step.c" <<'C'
#define _GNU_SOURCE
#include <setjmp.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#if defined(__APPLE__)
#include <sys/ucontext.h>
#else
#include <ucontext.h>
#endif
#include <unistd.h>
#include "tools/metal/bridge/zero-divide.h"

static sigjmp_buf out;
static volatile int stepped, refused;

static void fault(int sig, siginfo_t *info, void *context)
{
    (void)sig; (void)info;
    ucontext_t *u = context;
#if defined(__APPLE__)
#define R(name, NAME) u->uc_mcontext->__ss.__##name
#else
#define R(name, NAME) (*(uint64_t *)&u->uc_mcontext.gregs[REG_##NAME])
#endif
    struct zero_divide_regs g = {{R(rax, RAX), R(rcx, RCX), R(rdx, RDX), R(rbx, RBX), R(rsp, RSP), R(rbp, RBP), R(rsi, RSI), R(rdi, RDI),
        R(r8, R8), R(r9, R9), R(r10, R10), R(r11, R11), R(r12, R12), R(r13, R13), R(r14, R14), R(r15, R15)}, R(rip, RIP)};
    struct zero_divide_regs before = g;
    if (!zero_divide_step(&g)) {
        if (memcmp(&g, &before, sizeof g)) _exit(9);
        refused++;
        siglongjmp(out, 1);
    }
    stepped++;
    R(rax, RAX) = g.r[0]; R(rdx, RDX) = g.r[2]; R(rip, RIP) = g.rip;
}

static int fails;
// `insn` with the divisor `by` in `reg` (or in memory at an address held there); `after` proves that the next
// instruction is the right one.
#define TRY(what, insn, reg, by, low, high, steps, want_q, want_r) do { \
    volatile uint64_t q0 = (low), r0 = (high); uint64_t q = q0, r = r0, after = 0; stepped = refused = 0; \
    if (!sigsetjmp(out, 1)) { \
        register uint64_t d __asm__(reg) = (uint64_t)(by); \
        __asm__ volatile(insn "\n\tmov $0x5a, %2" : "+a"(q), "+d"(r), "=&c"(after) : "r"(d) : "cc", "memory"); \
    } \
    int good = (steps) ? stepped == 1 && !refused && after == 0x5a && q == (uint64_t)(want_q) && r == (uint64_t)(want_r) \
                       : refused == 1 && !stepped; \
    if (!good) { fails++; printf("zero-divide: %s: stepped %d refused %d q %llx r %llx\n", what, stepped, refused, (unsigned long long)q, (unsigned long long)r); } \
} while (0)

int main(void)
{
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = fault;
    sa.sa_flags = SA_SIGINFO;
    sigaction(SIGFPE, &sa, NULL);
    static uint64_t cells[8]; // all 0
    uint64_t at = (uint64_t)cells;
    const uint64_t big = 0x123456789abcdef0ull;
    // The registers of the reports: rax 1, rdx 0.
    TRY("div esi", "divl %%esi", "rsi", 0, 1, 0, 1, 0, 1);
    TRY("div rsi", "divq %%rsi", "rsi", 0, big, 0, 1, 0, big);
    TRY("div r9d", "divl %%r9d", "r9", 0, 7, 0, 1, 0, 7);
    TRY("div r12", "divq %%r12", "r12", 0, big, 0, 1, 0, big);
    TRY("32 bits only", "divl %%esi", "rsi", 0xff00000000ull, 0xff00000007ull, 0xff00000000ull, 1, 0, 7);
    TRY("[rdi]", "divl (%%rdi)", "rdi", at, 5, 0, 1, 0, 5);
    TRY("[rdi+8]", "divq 8(%%rdi)", "rdi", at, big, 0, 1, 0, big);
    TRY("[rdi-8]", "divq -8(%%rdi)", "rdi", at + 16, 5, 0, 1, 0, 5);
    TRY("[r13]", "divl (%%r13)", "r13", at, 5, 0, 1, 0, 5);
    TRY("[r12]", "divl (%%r12)", "r12", at, 5, 0, 1, 0, 5);
    TRY("[rdi+far]", "divq 0x1000(%%rdi)", "rdi", at - 0x1000, 5, 0, 1, 0, 5);
    TRY("[r14*2+far]", "divl 16(,%%r14,2)", "r14", (at - 16) / 2, 5, 0, 1, 0, 5);
    TRY("an own zero", "jmp 2f\n1: .long 0\n2: divl 1b(%%rip)", "rdi", 0, 5, 0, 1, 0, 5);
    // Not ours: a quotient too large, a signed divide, a dividend with an upper half.
    TRY("too large", "divl %%esi", "rsi", 1, 0, 1, 0, 0, 0);
    TRY("signed", "idivl %%esi", "rsi", 0, 1, 0, 0, 0, 0);
    TRY("upper half", "divq %%rsi", "rsi", 0, 1, 1, 0, 0, 0);
    if (fails) return 1;
    printf("zero-divide: the step ok\n");
    return 0;
}
C
cc $x86 -std=gnu11 -O1 -Wall -Wno-unused-function -I. "$dir/step.c" -o "$dir/step"
"$dir/step"

# The handler in a process that uses Metal, installed the way the bridge does it.
[ "$(uname -s)" = Darwin ] || exit 0
cat > "$dir/metal.m" <<'OBJC'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <assert.h>
#include "tools/metal/bridge/zero-divide.h"
static volatile sig_atomic_t wines;
static void wine(int sig, siginfo_t *info, void *context)
{
    (void)sig; (void)info;
    wines++;
    ((ucontext_t *)context)->uc_mcontext->__ss.__rip += 2; // over the two bytes of `div %esi`
}
int main(void)
{
    @autoreleasepool {
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        struct sigaction sa = {.sa_sigaction = wine, .sa_flags = SA_SIGINFO};
        sigaction(SIGFPE, &sa, NULL);
        assert(zero_divide_install());
        if (@available(macOS 27.0, *)) assert(!zero_divide_to);
        // A divide by zero outside Metal is still the earlier handler's.
        unsigned q = 1, r = 0;
        __asm__ volatile("divl %%esi" : "+a"(q), "+d"(r) : "S"(0));
        assert(wines == 1 && q == 1 && zero_divides == 0);
        if (@available(macOS 26.0, *)) {
            if (![device supportsFamily:(MTLGPUFamily)5002]) { puts("zero-divide: the handler ok, no Metal 4 here"); return 0; }
            NSError *e = nil;
            id<MTLLibrary> lib = [device newLibraryWithSource:
                @"#include <metal_stdlib>\nusing namespace metal;\nstruct V { float4 p [[position]]; };\n"
                 "vertex V vs(uint i [[vertex_id]]) { return {float4(i & 1, i >> 1, 0, 1)}; }\n"
                 "fragment float4 fs() { return 1; }\n" options:nil error:&e];
            MTL4LibraryFunctionDescriptor *v = [MTL4LibraryFunctionDescriptor new], *f = [MTL4LibraryFunctionDescriptor new];
            v.library = f.library = lib; v.name = @"vs"; f.name = @"fs";
            MTL4RenderPipelineDescriptor *d = [MTL4RenderPipelineDescriptor new];
            d.vertexFunctionDescriptor = v; d.fragmentFunctionDescriptor = f;
            d.colorAttachments[0].pixelFormat = MTLPixelFormatRGBA16Float;
            id<MTL4Compiler> c = [device newCompilerWithDescriptor:[MTL4CompilerDescriptor new] error:&e];
            assert([c newRenderPipelineStateWithDescriptor:d compilerTaskOptions:nil error:&e]);
            assert(wines == 1);
        }
        printf("zero-divide: a Metal 4 pipeline made, %llu divides by zero stepped over\n", (unsigned long long)zero_divides);
    }
    return 0;
}
OBJC
clang -arch x86_64 -fobjc-arc -O1 -Wall -Wno-unused-function -I. -framework Foundation -framework Metal "$dir/metal.m" -o "$dir/metal"
"$dir/metal"
