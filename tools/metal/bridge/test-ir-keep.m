// The converted programs kept in memory (ir-keep.h), without a GPU: tools/macos/tests/ir-keep.sh builds and runs it, with
// WINMAC_METAL_IR_KEEP unset and at 16.
#import <Foundation/Foundation.h>
#include <os/lock.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

static NSMutableDictionary<NSString *, NSArray *> *ir_cache;
static os_unfair_lock ir_cache_lock = OS_UNFAIR_LOCK_INIT;
#include "ir-keep.h"

#define CHECK(x) do { if (!(x)) { fprintf(stderr, "ir-keep: line %d: %s\n", __LINE__, #x); exit(1); } } while (0)

static _Atomic int alive;
@interface Library : NSObject
@end
@implementation Library
- (instancetype)init { if ((self = [super init])) atomic_fetch_add(&alive, 1); return self; }
- (void)dealloc
{
    atomic_fetch_sub(&alive, 1);
#if !__has_feature(objc_arc)
    [super dealloc];
#endif
}
@end

static NSString *folder;
static NSString *name(int n) { return [NSString stringWithFormat:@"%064d", n]; }
static NSString *file(int n) { return [folder stringByAppendingPathComponent:[name(n) stringByAppendingString:@".ir"]]; }
static void add(int n, int with_path)
{
    @autoreleasepool {
        Library *library = [Library new];
        ir_keep(name(n), library, @"main", n % 2 ? @"{}" : nil, with_path ? file(n) : nil);
#if !__has_feature(objc_arc)
        [library release];
#endif
    }
}
static int in_memory(int n)
{
    @autoreleasepool {
        NSArray *found = ir_find(name(n));
        if (!found) return 0;
        CHECK([found[0] isKindOfClass:[Library class]] && [found[1] isEqual:@"main"] && [found[2] isEqual:n % 2 ? @"{}" : @""]);
        return 1;
    }
}

static _Atomic int reads;
static void *busy(void *seed)
{
    unsigned at = (unsigned)(uintptr_t)seed;
    for (int i = 0; i < 4000; i++) {
        int n = 100 + rand_r(&at) % 60;
        if (!in_memory(n)) { atomic_fetch_add(&reads, 1); add(n, 1); }
    }
    return NULL;
}

int main(int argc, char **argv)
{
    CHECK(argc == 2);
    @autoreleasepool {
        folder = [[NSString alloc] initWithUTF8String:argv[1]];
        ir_cache = [NSMutableDictionary new];
        for (int n = 0; n < 160; n++)
            if (n != 5) CHECK([[NSData data] writeToFile:file(n) atomically:NO]);
    }
    unsigned long limit = ir_keep_limit();
    if (!limit) {
        // As ever: everything stays, and nothing is ordered.
        for (int n = 0; n < 100; n++) add(n, 1);
        for (int n = 0; n < 100; n++) CHECK(in_memory(n));
        CHECK(!in_memory(100) && !ir_order && alive == 100);
        puts("ir-keep: ok, no limit");
        return 0;
    }
    CHECK(limit == 16);
    for (int n = 0; n < 16; n++) add(n, n != 6);
    CHECK(alive == 16 && ir_let_go == 0);
    add(16, 1);
    CHECK(alive == 17); // 6 has no file, so it doesn't count: 0 to 16 without it are 16
    CHECK(in_memory(0)); // used now, so 1 is the longest unused
    add(17, 1);
    CHECK(in_memory(0) && !in_memory(1) && in_memory(2) && ir_let_go == 1 && alive == 17);
    add(17, 1); // made twice: one place, and the first of the two is freed
    CHECK(alive == 17 && ir_order.count == 16);
    for (int n = 18; n < 100; n++) add(n, 1);
    CHECK(!in_memory(0) && !in_memory(2) && !in_memory(83) && in_memory(84) && in_memory(99));
    CHECK(in_memory(5)); // its file was never written: reading it again would mean converting it again
    CHECK(in_memory(6));
    CHECK(alive == 18 && ir_cache.count == 18 && ir_order.count == 16);
    pthread_t threads[4];
    for (int t = 0; t < 4; t++) CHECK(!pthread_create(&threads[t], NULL, busy, (void *)(uintptr_t)(t + 1)));
    for (int t = 0; t < 4; t++) pthread_join(threads[t], NULL);
    CHECK(alive == 18 && ir_cache.count == 18 && ir_order.count == 16 && in_memory(5) && in_memory(6));
    printf("ir-keep: ok, 16 kept, %llu let go, %d read again\n", (unsigned long long)ir_let_go, reads);
    return 0;
}
