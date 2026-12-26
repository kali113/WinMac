// WINMAC_METAL_MTL4_MACOS26=1 or 2: an integer divide by zero inside Metal.framework gives 0 and goes on, as in a native
// process, in place of ending the game (#391, #484, #516: macOS 26, the Metal 4 pipeline compiler).
//
// A Metal 4 render pipeline has no depth format, so Metal puts in a format of its own, "any depth" (651), whose size
// is 0, and macOS 26 divides by it. An arm64 divide by zero gives 0 with no fault, so native apps never notice. The
// same code built for x86_64 faults, and the bridge is x86_64 there. This gives the x86_64 process the arm64 answer:
// quotient 0, remainder the dividend. Metal's next instructions make a 1 of that 0.
//
// Only an unsigned 32 or 64-bit `div` in Metal's own code is stepped over, and only when its divisor is 0 and the
// upper half of its dividend is too. Every other fault goes to the handler that was there before, Wine's.
#ifndef WINMAC_ZERO_DIVIDE_H
#define WINMAC_ZERO_DIVIDE_H
#include <stdint.h>

#if defined(__x86_64__)
// The general registers in the order an instruction numbers them: rax rcx rdx rbx rsp rbp rsi rdi, r8 to r15.
struct zero_divide_regs { uint64_t r[16], rip; };

// Steps over the `div` at `g->rip`: 1, or 0 with nothing changed when it is anything else.
static int zero_divide_step(struct zero_divide_regs *g)
{
    const uint8_t *p = (const uint8_t *)(uintptr_t)g->rip;
    unsigned rex = 0;
    if ((*p & 0xf0) == 0x40) rex = *p++;
    if (*p++ != 0xf7) return 0;
    unsigned modrm = *p++, mod = modrm >> 6, rm = modrm & 7, wide = rex >> 3 & 1;
    if ((modrm >> 3 & 7) != 6) return 0; // 6: div, unsigned
    uint64_t divisor;
    if (mod == 3) {
        divisor = g->r[rm | (rex & 1) << 3];
        if (!wide) divisor = (uint32_t)divisor;
    } else {
        uint64_t at = 0;
        int rip_relative = 0, disp32 = mod == 2;
        if (rm == 4) {
            unsigned sib = *p++, base = sib & 7, index = (sib >> 3 & 7) | (rex >> 1 & 1) << 3;
            if (index != 4) at = g->r[index] << (sib >> 6);
            if (base == 5 && mod == 0) disp32 = 1;
            else at += g->r[base | (rex & 1) << 3];
        } else if (rm == 5 && mod == 0) {
            rip_relative = disp32 = 1;
        } else {
            at = g->r[rm | (rex & 1) << 3];
        }
        if (mod == 1) at += (uint64_t)(int64_t)(int8_t)*p++;
        if (disp32) { int32_t d; __builtin_memcpy(&d, p, 4); p += 4; at += (uint64_t)(int64_t)d; }
        if (rip_relative) at += (uint64_t)(uintptr_t)p;
        // The fault came from the divide, so the processor has read this address already.
        if (wide) __builtin_memcpy(&divisor, (const void *)(uintptr_t)at, 8);
        else { uint32_t d; __builtin_memcpy(&d, (const void *)(uintptr_t)at, 4); divisor = d; }
    }
    uint64_t high = wide ? g->r[2] : (uint32_t)g->r[2];
    if (divisor || high) return 0;
    g->r[2] = wide ? g->r[0] : (uint32_t)g->r[0];
    g->r[0] = 0;
    g->rip = (uint64_t)(uintptr_t)p;
    return 1;
}
#endif

#if defined(__APPLE__) && defined(__OBJC__)
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static _Atomic uint64_t zero_divides;

// WINMAC_METAL_MTL4_MACOS26: 0 off, 1 this and one compiler for everything (mtl4-pipeline.h), 2 only this.
static int mtl4_macos26_mode(void)
{
    const char *e = getenv("WINMAC_METAL_MTL4_MACOS26");
    return !e ? 0 : !strcmp(e, "1") ? 1 : !strcmp(e, "2") ? 2 : 0;
}

#if defined(__x86_64__)
#include <mach-o/dyld.h>
#include <mach-o/getsect.h>
#include <signal.h>
#include <sys/ucontext.h>

static struct sigaction zero_divide_before;
static uint64_t zero_divide_from, zero_divide_to;

// Runs on any thread, also in the middle of the title's own code: it touches no thread data and calls nothing
// before it knows that the fault is Metal's.
static void zero_divide_fault(int sig, siginfo_t *info, void *context)
{
    _STRUCT_X86_THREAD_STATE64 *s = &((ucontext_t *)context)->uc_mcontext->__ss;
    if (s->__rip >= zero_divide_from && s->__rip < zero_divide_to) {
        struct zero_divide_regs g = {{s->__rax, s->__rcx, s->__rdx, s->__rbx, s->__rsp, s->__rbp, s->__rsi, s->__rdi,
                                      s->__r8, s->__r9, s->__r10, s->__r11, s->__r12, s->__r13, s->__r14, s->__r15}, s->__rip};
        if (zero_divide_step(&g)) {
            s->__rax = g.r[0];
            s->__rdx = g.r[2];
            s->__rip = g.rip;
            atomic_fetch_add_explicit(&zero_divides, 1, memory_order_relaxed);
            return;
        }
    }
    if (zero_divide_before.sa_flags & SA_SIGINFO) {
        zero_divide_before.sa_sigaction(sig, info, context);
    } else if (zero_divide_before.sa_handler != SIG_DFL && zero_divide_before.sa_handler != SIG_IGN) {
        zero_divide_before.sa_handler(sig);
    } else {
        // Nobody else handles it: the divide faults again and ends the process, as without this.
        sigaction(sig, &zero_divide_before, NULL);
    }
}

// Once, before the first Metal 4 compiler: 1 when the handler is in place, or not needed (from macOS 27).
static int zero_divide_install(void)
{
    static int state = -1;
    if (state >= 0) return state;
    if (@available(macOS 27.0, *)) return state = 1;
    state = 0;
    for (uint32_t i = 0; i < _dyld_image_count(); i++) {
        const char *name = _dyld_get_image_name(i);
        const char *tail = "/Metal.framework/Versions/A/Metal";
        size_t n = name ? strlen(name) : 0, t = strlen(tail);
        if (n < t || strcmp(name + n - t, tail)) continue;
        unsigned long size = 0;
        const uint8_t *text = getsectiondata((const struct mach_header_64 *)_dyld_get_image_header(i), "__TEXT", "__text", &size);
        zero_divide_from = (uint64_t)(uintptr_t)text;
        zero_divide_to = text ? zero_divide_from + size : 0;
        break;
    }
    if (!zero_divide_to) return 0;
    // Wine's own flags and mask stay, its signal stack above all.
    if (sigaction(SIGFPE, NULL, &zero_divide_before)) return 0;
    struct sigaction ours = zero_divide_before;
    ours.sa_sigaction = zero_divide_fault;
    ours.sa_flags |= SA_SIGINFO | SA_ONSTACK;
    if (sigaction(SIGFPE, &ours, NULL)) return 0;
    fprintf(stderr, "winmac_metal: a divide by zero inside Metal goes on with 0 (WINMAC_METAL_MTL4_MACOS26)\n");
    return state = 1;
}
#else
static int zero_divide_install(void) { return 1; } // arm64: no fault to begin with
#endif

// One line for the log the first time it helped.
static void zero_divide_note(void)
{
    static _Atomic int said;
    uint64_t n = atomic_load_explicit(&zero_divides, memory_order_relaxed);
    if (n && !atomic_exchange(&said, 1))
        fprintf(stderr, "winmac_metal: Metal divided by zero %llu time%s and went on\n", (unsigned long long)n, n == 1 ? "" : "s");
}
#endif
#endif
