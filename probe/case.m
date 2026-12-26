// One pipeline per run: ./case <3|4|scan|names> <case number>. A crash shows as this process's signal.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <dlfcn.h>
#include <mach-o/dyld.h>
#include <mach-o/getsect.h>
#include <mach-o/loader.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ucontext.h>
#include <unistd.h>
#include "zero-divide.h"
#include <pthread.h>

struct shape { const char *name; int color[8]; int kind; int alpha; int blend; };
static const struct shape shapes[] = {
    {"BGRA8", {80}}, {"RGBA16F", {115}}, {"RG11B10F", {92}}, {"RGB9E5", {93}}, {"R32Uint", {53}},
    {"RGB10A2", {90}}, {"R16F", {25}}, {"R8", {10}}, {"RGBA32F", {125}}, {"A8", {1}}, {"sRGB", {71}},
    {"four targets", {70, 115, 92, 25}}, {"gap", {70, 0, 92}}, {"second only", {0, 70}},
    {"no target", {0}}, {"alpha to coverage", {70}, 0, 1}, {"blend", {115}, 0, 0, 1}, {"mesh BGRA8", {80}, 1},
};
enum { SHAPES = sizeof(shapes) / sizeof(shapes[0]) };

static void where(void *pc)
{
    Dl_info i = {0};
    if (dladdr(pc, &i))
        dprintf(1, "   at %s  %s+0x%lx\n", i.dli_fname, i.dli_sname ?: "?", (unsigned long)((char *)pc - (char *)i.dli_saddr));
}

static void trap(int sig, siginfo_t *info, void *uc)
{
    ucontext_t *u = uc;
#if defined(__x86_64__)
    dprintf(1, "   signal %d code %d rax=%llx rdx=%llx rdi=%llx rip=%llx\n", sig, info->si_code, u->uc_mcontext->__ss.__rax,
            u->uc_mcontext->__ss.__rdx, u->uc_mcontext->__ss.__rdi, u->uc_mcontext->__ss.__rip);
    where((void *)u->uc_mcontext->__ss.__rip);
    unsigned char *p = (unsigned char *)u->uc_mcontext->__ss.__rip;
    dprintf(1, "   bytes %02x %02x %02x %02x %02x %02x\n", p[0], p[1], p[2], p[3], p[4], p[5]);
    // Callers, by the frame pointer.
    void **fp = (void **)u->uc_mcontext->__ss.__rbp;
    for (int i = 0; i < 9 && fp; i++) { where(fp[1]); fp = fp[0]; }
#else
    (void)u; dprintf(1, "   signal %d\n", sig);
#endif
    _exit(99);
}

// `compilers` Metal 4 compilers used by 8 threads at once, 1200 pipelines that differ: time, and whether the process lives.
API_AVAILABLE(macos(26.0)) static int stress4(id<MTLDevice> dev, int compilers)
{
    NSMutableString *src = [NSMutableString stringWithString:@"#include <metal_stdlib>\nusing namespace metal;\nstruct V { float4 p [[position]]; };\nvertex V vs(uint i [[vertex_id]]) { return {float4(i & 1, i >> 1, 0, 1)}; }\n"];
    enum { N = 1200 };
    unsigned salt = arc4random() % 100000;
    for (int i = 0; i < N; i++) [src appendFormat:@"fragment float4 f%d(V v [[stage_in]]) { return sin(v.p * %d.5) + %d; }\n", i, i, salt];
    NSError *e = nil;
    id<MTLLibrary> lib = [dev newLibraryWithSource:src options:nil error:&e];
    if (!lib) { printf("library: %s\n", e.localizedDescription.UTF8String); return 3; }
    NSMutableArray *cs = [NSMutableArray new];
    for (int i = 0; i < compilers; i++) { id c = [dev newCompilerWithDescriptor:[MTL4CompilerDescriptor new] error:&e]; if (!c) { printf("no compiler: %s\n", e.localizedDescription.UTF8String); return 4; } [cs addObject:c]; }
    static _Atomic int next, made, bad;
    CFAbsoluteTime t = CFAbsoluteTimeGetCurrent();
    dispatch_apply(8, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t w) {
        for (int i; (i = atomic_fetch_add(&next, 1)) < N;) @autoreleasepool {
            MTL4LibraryFunctionDescriptor *v = [MTL4LibraryFunctionDescriptor new], *f = [MTL4LibraryFunctionDescriptor new];
            v.library = f.library = lib; v.name = @"vs"; f.name = [NSString stringWithFormat:@"f%d", i];
            MTL4RenderPipelineDescriptor *d = [MTL4RenderPipelineDescriptor new];
            d.vertexFunctionDescriptor = v; d.fragmentFunctionDescriptor = f;
            d.colorAttachments[0].pixelFormat = MTLPixelFormatRGBA16Float;
            id<MTL4Compiler> c = cs[w % compilers];
            atomic_fetch_add([c newRenderPipelineStateWithDescriptor:d compilerTaskOptions:nil error:nil] ? &made : &bad, 1);
        }
    });
    printf("compilers %d: %d made, %d failed, %.2f s, divides %llu\n", compilers, made, bad, CFAbsoluteTimeGetCurrent() - t, (unsigned long long)zero_divides);
    return 0;
}
static int stress(id<MTLDevice> dev, int compilers) { if (@available(macOS 26.0, *)) return stress4(dev, compilers); return 4; }

// Apple's own function, called with format 651 and its real info, as in the reports.
typedef void (*adjust_fn)(unsigned long, const void *, unsigned long *, unsigned long *, unsigned char *, _Bool, _Bool);
static void *named(const char *want, int print)
{
    for (uint32_t i = 0; i < _dyld_image_count(); i++) {
        if (!strstr(_dyld_get_image_name(i), "Metal.framework/Versions/A/Metal")) continue;
        unsigned long n = 0;
        uint8_t *t = getsectiondata((const struct mach_header_64 *)_dyld_get_image_header(i), "__TEXT", "__text", &n);
        const void *last = NULL;
        for (unsigned long k = 0; t && k < n; k += 4) {
            Dl_info d;
            if (!dladdr(t + k, &d) || d.dli_saddr == last || !d.dli_sname) continue;
            last = d.dli_saddr;
            if (!strstr(d.dli_sname, want)) continue;
            if (print) printf("  %s\n", d.dli_sname); else return d.dli_saddr;
        }
    }
    return NULL;
}
static int direct(int fix)
{
    named("MTLPixelFormatGetInfo", 1);
    uint8_t *f = named("adjustPixelFormatForiOSDevice", 0);
    printf("function %s\n", f ? "found" : "missing");
    if (!f) return 6;
    printf("code"); for (int i = 0; i < 112; i++) printf(" %02x", f[i]); printf("\n");
    if (fix) printf("handler %d\n", zero_divide_install());
    fflush(stdout);
    for (int flags = 0; flags < 4; flags++) {
        static uint8_t info[512];
        unsigned long a = 64, b = 64; unsigned char c = 0;
        ((adjust_fn)f)(651, info, &a, &b, &c, flags & 1, flags >> 1);
        printf("flags %d: returned, %lu %lu %d, divides %llu\n", flags, a, b, c, (unsigned long long)zero_divides);
        fflush(stdout);
    }
    return 0;
}

int main(int argc, char **argv)
{
    @autoreleasepool {
        struct sigaction sa = {.sa_sigaction = trap, .sa_flags = SA_SIGINFO};
        sigaction(SIGFPE, &sa, NULL); sigaction(SIGSEGV, &sa, NULL); sigaction(SIGABRT, &sa, NULL);
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        const char *what = argc > 1 ? argv[1] : "about";
        if (!strcmp(what, "about")) {
            printf("device %s metal4=%d shapes=%d\n", dev.name.UTF8String ?: "none", [dev supportsFamily:(MTLGPUFamily)5002], SHAPES);
            for (int f = 1001; f <= 1011; f++) if ([dev supportsFamily:(MTLGPUFamily)f]) printf(" family %d\n", f);
            return 0;
        }
        if (!strcmp(what, "direct")) return direct(argc > 2);
        if (!strcmp(what, "names")) {
            const char *(*name)(unsigned long) = dlsym(RTLD_DEFAULT, "MTLPixelFormatGetName");
            printf("MTLPixelFormatGetName %s\n", name ? "found" : "missing");
            if (name) for (unsigned long f = 640; f < 660; f++) printf(" %lu %s\n", f, name(f) ?: "-");
            return 0;
        }
        if (!strcmp(what, "scan")) {
            // Where Metal's own code names format 651.
            for (uint32_t i = 0; i < _dyld_image_count(); i++) {
                if (!strstr(_dyld_get_image_name(i), "Metal.framework/Versions/A/Metal")) continue;
                unsigned long n = 0;
                uint8_t *t = getsectiondata((const struct mach_header_64 *)_dyld_get_image_header(i), "__TEXT", "__text", &n);
                printf("%s text %lu bytes\n", _dyld_get_image_name(i), n);
                static const uint8_t want[4] = {0x8b, 0x02, 0, 0};
                for (unsigned long k = 0; t && k + 4 < n; k++) if (!memcmp(t + k, want, 4)) where(t + k);
            }
            return 0;
        }
        if (argc > 3 && !strcmp(argv[3], "fix")) printf(" (handler %d)", zero_divide_install());
        if (!strcmp(what, "stress")) return stress(dev, atoi(argv[2]));
        int at = argc > 2 ? atoi(argv[2]) : 0;
        const struct shape *s = &shapes[at % SHAPES];
        NSMutableString *src = [NSMutableString stringWithString:
            @"#include <metal_stdlib>\nusing namespace metal;\nstruct V { float4 p [[position]]; };\n"
             "vertex V vs(uint i [[vertex_id]]) { return {float4(i & 1, i >> 1, 0, 1)}; }\n"
             "using M = mesh<V, void, 3, 1, topology::triangle>;\n"
             "[[mesh]] void ms(M m) { m.set_primitive_count(1); for (uint i = 0; i < 3; i++) { m.set_vertex(i, {float4(i & 1, i >> 1, 0, 1)}); m.set_index(i, i); } }\n"
             "struct F {"];
        int any = 0;
        for (int i = 0; i < 8; i++) if (s->color[i]) { any = 1; [src appendFormat:@" %s c%d [[color(%d)]];", s->color[i] == 53 ? "uint4" : "float4", i, i]; }
        [src appendString:@"};\n"];
        if (any) [src appendString:@"fragment F fs() { F f = {}; return f; }\n"];
        else [src appendString:@"fragment void fs() {}\n"];
        NSError *e = nil;
        id<MTLLibrary> lib = [dev newLibraryWithSource:src options:nil error:&e];
        if (!lib) { printf("  library: %s\n", e.localizedDescription.UTF8String); return 3; }
        id pso = nil;
        if (what[0] == '3') {
            MTLRenderPipelineDescriptor *d = [MTLRenderPipelineDescriptor new];
            d.vertexFunction = [lib newFunctionWithName:@"vs"];
            d.fragmentFunction = [lib newFunctionWithName:@"fs"];
            for (int i = 0; i < 8; i++) if (s->color[i]) d.colorAttachments[i].pixelFormat = s->color[i];
            pso = [dev newRenderPipelineStateWithDescriptor:d error:&e];
        } else if (@available(macOS 26.0, *)) {
            id<MTL4Compiler> c = [dev newCompilerWithDescriptor:[MTL4CompilerDescriptor new] error:&e];
            if (!c) { printf("  no compiler: %s\n", e.localizedDescription.UTF8String); return 4; }
            MTL4LibraryFunctionDescriptor *(^fn)(NSString *) = ^(NSString *n) {
                MTL4LibraryFunctionDescriptor *f = [MTL4LibraryFunctionDescriptor new]; f.library = lib; f.name = n; return f; };
            MTL4PipelineDescriptor *any4;
            MTL4RenderPipelineColorAttachmentDescriptorArray *colors;
            if (s->kind) {
                MTL4MeshRenderPipelineDescriptor *d = [MTL4MeshRenderPipelineDescriptor new];
                d.meshFunctionDescriptor = fn(@"ms"); d.fragmentFunctionDescriptor = fn(@"fs");
                colors = d.colorAttachments; any4 = d;
            } else {
                MTL4RenderPipelineDescriptor *d = [MTL4RenderPipelineDescriptor new];
                d.vertexFunctionDescriptor = fn(@"vs"); d.fragmentFunctionDescriptor = fn(@"fs");
                d.inputPrimitiveTopology = MTLPrimitiveTopologyClassTriangle;
                if (s->alpha) d.alphaToCoverageState = MTL4AlphaToCoverageStateEnabled;
                colors = d.colorAttachments; any4 = d;
            }
            for (int i = 0; i < 8; i++) if (s->color[i]) {
                colors[i].pixelFormat = s->color[i];
                if (s->blend) { colors[i].blendingState = MTL4BlendStateEnabled; colors[i].destinationRGBBlendFactor = MTLBlendFactorOne; }
            }
            pso = [c newRenderPipelineStateWithDescriptor:any4 compilerTaskOptions:nil error:&e];
        }
        printf("  %s\n", pso ? "made" : e.localizedDescription.UTF8String ?: "nothing");
        if (zero_divides) printf("   divides stepped over: %llu\n", (unsigned long long)zero_divides);
        return pso ? 0 : 5;
    }
}
