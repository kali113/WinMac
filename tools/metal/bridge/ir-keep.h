// The converted programs held in memory (`ir_cache`, under `ir_cache_lock`): a Metal library, its entry point and the
// converter's reflection text for each. Every program made or read since the start stays there, although a pipeline
// that is made keeps none of it and the IR folder on disk has it.
//
// WINMAC_METAL_IR_KEEP=<n> (off unless set): only the last <n> used stay (16 to 4096). One let go is read from disk
// again if another pipeline needs it, so one whose file isn't there is kept.

static NSMutableArray<NSString *> *ir_order; // with a limit: the keys that may go, the longest unused first
static _Atomic unsigned long long ir_let_go;

static unsigned long ir_keep_limit(void)
{
    static _Atomic long known = -1;
    long limit = atomic_load_explicit(&known, memory_order_relaxed);
    if (limit < 0) {
        const char *e = getenv("WINMAC_METAL_IR_KEEP");
        limit = e ? atol(e) : 0;
        limit = limit <= 0 ? 0 : limit < 16 ? 16 : limit > 4096 ? 4096 : limit;
        atomic_store_explicit(&known, limit, memory_order_relaxed);
    }
    return (unsigned long)limit;
}

// The program `key` names, if it is in memory: @[library, entry, reflection or @"", its file if it may go].
static NSArray *ir_find(NSString *key)
{
    os_unfair_lock_lock(&ir_cache_lock);
    NSArray *found = ir_cache[key];
    if (found && ir_keep_limit() && [ir_order containsObject:key]) {
        [ir_order removeObject:key];
        [ir_order addObject:key];
    }
    os_unfair_lock_unlock(&ir_cache_lock);
    return found;
}

// Keeps a program in memory. `path` is the file it came from or is about to be written to (nil: none).
static void ir_keep(NSString *key, id library, NSString *entry, NSString *reflected, NSString *path)
{
    unsigned long limit = path ? ir_keep_limit() : 0;
    NSArray *made = limit ? @[library, entry, reflected ?: @"", path] : @[library, entry, reflected ?: @""];
    // Freed after the lock is let go.
    NSMutableArray<NSArray *> *gone = limit ? [NSMutableArray array] : nil;
    os_unfair_lock_lock(&ir_cache_lock);
    ir_cache[key] = made;
    if (limit) {
        if (!ir_order) ir_order = [NSMutableArray new];
        [ir_order removeObject:key];
        [ir_order addObject:key];
        while (ir_order.count > limit) {
            NSArray *oldest = @[ir_order[0], ir_cache[ir_order[0]]];
            [gone addObject:oldest];
            [ir_cache removeObjectForKey:oldest[0]];
            [ir_order removeObjectAtIndex:0];
        }
    }
    os_unfair_lock_unlock(&ir_cache_lock);
    for (NSArray *g in gone) {
        NSArray *program = g[1];
        if (access([(NSString *)program[3] UTF8String], R_OK) == 0) {
            if (atomic_fetch_add(&ir_let_go, 1) == 0)
                fprintf(stderr, "winmac_metal: converted programs unused for longest leave memory past %lu (WINMAC_METAL_IR_KEEP)\n", limit);
            continue;
        }
        // Its file was never written or is gone: back to stay, unless it was made again meanwhile.
        os_unfair_lock_lock(&ir_cache_lock);
        if (!ir_cache[g[0]]) ir_cache[g[0]] = program;
        os_unfair_lock_unlock(&ir_cache_lock);
    }
}
