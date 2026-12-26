#!/bin/sh
# WINMAC_METAL_MTL4_MACOS26=1: one compiler, one slot and one set of files for every kind of pipeline on macOS 26, and
# MetalFX's own compiler waits its turn. Unset, or on macOS 27, every kind keeps its own. The Metal part needs Metal 4.
set -eu
cd "$(dirname "$0")/../../.."
repo=$PWD
dir=$(mktemp -d "${TMPDIR:-/tmp}/winmac-one-compiler.XXXXXXXX")
trap 'rm -rf "$dir"' EXIT
cat > "$dir/check.m" <<'OBJC'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <objc/message.h>
#include <assert.h>
#include <errno.h>
#include <os/lock.h>
#include <pthread.h>
#include <stdatomic.h>
#include <sys/stat.h>
#include <unistd.h>
typedef unsigned long long u64;
static id<MTLDevice> device;
#include "mtl4-pipeline.h"
int main(int argc, char **argv)
{
    assert(argc == 3);
    @autoreleasepool {
        int one = atoi(argv[2]);
        if (@available(macOS 27.0, *)) one = 0;
        if (@available(macOS 26.0, *)) {} else one = 0;
        if (@available(macOS 26.0, *)) assert(mtl4_wants_one_compiler() == one);
        device = MTLCreateSystemDefaultDevice();
        if (![device supportsFamily:(MTLGPUFamily)5002]) { puts("one-compiler: the choice ok, no Metal 4 here"); return 0; }
        if (@available(macOS 26.0, *)) {
            init_cache(argv[1], YES);
            assert(mtl4_compiler_active && mtl4_one_compiler == one);
            for (int kind = 0; kind < ARCHIVE_KINDS; kind++) {
                assert(mtl4_kind(kind) == (one ? 0 : kind));
                assert((mtl4_compilers[kind][0] == mtl4_compilers[0][0]) == (one || !kind));
            }
            if (!one) { puts("one-compiler: every kind has its own"); return 0; }
            assert(mtl4_slot_count == 1);
            NSError *e = nil;
            MTL4LibraryFunctionDescriptor *f = [MTL4LibraryFunctionDescriptor new];
            f.library = [device newLibraryWithSource:@"kernel void basic() {}" options:nil error:&e];
            f.name = @"basic";
            MTL4ComputePipelineDescriptor *d = [MTL4ComputePipelineDescriptor new];
            d.computeFunctionDescriptor = f;
            assert([mtl4_compilers[ARCHIVE_KIND_COMPUTE][0] newComputePipelineStateWithDescriptor:d compilerTaskOptions:nil error:&e]);
            atomic_fetch_add(&mtl4_slot_dirty[mtl4_kind(ARCHIVE_KIND_COMPUTE)][0], 1);
            mtl4_fx_compile_begin();
            assert(pthread_rwlock_tryrdlock(&mtl4_slot_rwlock[0][0]) != 0);
            mtl4_fx_compile_end();
            flush_all_archives();
            assert(atomic_load(&archive_shards_written) == 1);
            assert(file_size_bytes(archive_shard_path(ARCHIVE_KIND_RENDER, 0)) > 0);
            puts("one-compiler: one for every kind");
        }
    }
    return 0;
}
OBJC
clang -fobjc-arc -Wno-unused-function -DWINMAC_HAVE_MTL4=1 -iquote "$repo/tools/metal/bridge" \
    -framework Foundation -framework Metal "$dir/check.m" -o "$dir/check"
env -u WINMAC_METAL_MTL4_MACOS26 WINMAC_METAL_MTL4_COMPILER=1 "$dir/check" "$dir/several" 0
WINMAC_METAL_MTL4_MACOS26=2 WINMAC_METAL_MTL4_COMPILER=1 "$dir/check" "$dir/two" 0
WINMAC_METAL_MTL4_MACOS26=1 WINMAC_METAL_MTL4_COMPILER=1 "$dir/check" "$dir/one" 1
