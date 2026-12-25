// WINMAC_METAL_PIPELINE_STATS=<n> (off by default): why the n compute programs at the top of each
// WINMAC_METAL_GPU_TIMES report are slow, as far as Apple's compiler says it: the registers a program takes and the
// bytes it spills to memory because the registers ran out. One line for each program, once. Numbers only: no code of
// a program is written.
// Metal has no public call for them. They are the figures Xcode shows for a captured program ("performanceStatistics"
// of the reflection, filled in when an option bit without a name is set). Where a macOS version does not know the bit
// or the property, the line says so and nothing else changes.
// Each program is compiled a second time for this, off the title's threads, from the function and settings its own
// pipeline has. That pipeline comes from the Metal 4 compiler or the archive, this one from the older call, so the
// figures are close to the running program's but need not be the same.
#define PS_LINE 320
#define PS_NONE (-1ll)
struct ps_figures { long long registers, uniform, spilled, spilled_shared, instructions, group_bytes; };

// The switch's value: 0 (off) to 256.
static int ps_parse(const char *v)
{
    if (!v || v[0] < '0' || v[0] > '9') return 0;
    char *end = NULL;
    long n = strtol(v, &end, 10);
    return *end ? 0 : n > 256 ? 256 : (int)n;
}

static const char *ps_figure(char *out, size_t size, long long v)
{
    if (v < 0) snprintf(out, size, "?");
    else snprintf(out, size, "%lld", v);
    return out;
}

// `tools/macos/score-compute.py --stats` reads this line. The hash is the one of the "compute pipeline ... fnv" line,
// since Metal reuses a released pipeline's address.
static void ps_format(char *line, size_t size, uint64_t fnv, const struct ps_figures *f, const char *trouble)
{
    if (trouble) {
        snprintf(line, size, "winmac_metal: program stats fnv %016llx: none (%s)", (unsigned long long)fnv, trouble);
        return;
    }
    char t[6][24];
    snprintf(line, size, "winmac_metal: program stats fnv %016llx: %s registers, %s spilled bytes, %s instructions, "
             "%s shared registers, %s shared spilled bytes, %s bytes of group memory", (unsigned long long)fnv,
             ps_figure(t[0], sizeof t[0], f->registers), ps_figure(t[1], sizeof t[1], f->spilled),
             ps_figure(t[2], sizeof t[2], f->instructions), ps_figure(t[3], sizeof t[3], f->uniform),
             ps_figure(t[4], sizeof t[4], f->spilled_shared), ps_figure(t[5], sizeof t[5], f->group_bytes));
}

#ifdef __OBJC__
static int ps_programs(void)
{
    static int n = -1;
    if (n < 0) n = ps_parse(getenv("WINMAC_METAL_PIPELINE_STATS"));
    return n;
}

// What a program's second compile needs, held from the making of its pipeline until it is measured or released.
@interface WMPipelineStatsSource : NSObject {
@public
    id<MTLFunction> function;
    u64 fnv, x, y, z;
}
@end
@implementation WMPipelineStatsSource
@end
static NSMutableDictionary<NSNumber *, WMPipelineStatsSource *> *ps_kept;
static os_unfair_lock ps_lock = OS_UNFAIR_LOCK_INIT;

static void ps_keep(u64 handle, u64 fnv, id<MTLFunction> function, u64 x, u64 y, u64 z)
{
    if (!ps_programs() || !function) return;
    WMPipelineStatsSource *s = [WMPipelineStatsSource new];
    s->function = function; s->fnv = fnv; s->x = x; s->y = y; s->z = z;
    os_unfair_lock_lock(&ps_lock);
    if (!ps_kept) ps_kept = [NSMutableDictionary new];
    ps_kept[@(handle)] = s;
    os_unfair_lock_unlock(&ps_lock);
}

static WMPipelineStatsSource *ps_take(u64 handle)
{
    if (!ps_programs()) return nil;
    os_unfair_lock_lock(&ps_lock);
    WMPipelineStatsSource *s = ps_kept[@(handle)];
    if (s) [ps_kept removeObjectForKey:@(handle)];
    os_unfair_lock_unlock(&ps_lock);
    return s;
}

static long long ps_number(NSDictionary *d, NSString *key)
{
    id v = d[key];
    return [v isKindOfClass:[NSNumber class]] ? [v longLongValue] : PS_NONE;
}

static void ps_measure(WMPipelineStatsSource *s)
{
    char line[PS_LINE];
    struct ps_figures f = { PS_NONE, PS_NONE, PS_NONE, PS_NONE, PS_NONE, PS_NONE };
    const char *trouble = NULL;
    @try {
        MTLComputePipelineDescriptor *d = [MTLComputePipelineDescriptor new];
        d.computeFunction = s->function;
        u64 threads = s->x * s->y * s->z;
        if (threads > 0 && threads <= 1024) {
            d.maxTotalThreadsPerThreadgroup = (NSUInteger)threads;
            if ((threads & 31) == 0) d.threadGroupSizeIsMultipleOfThreadExecutionWidth = YES;
        }
        apply_compute_hints(d, s->x, s->y, s->z);
        MTLComputePipelineReflection *reflection = nil;
        NSError *error = nil;
        // Bits 0 and 1 are the public ones for argument and buffer types, bit 18 asks for the compiler's figures.
        id<MTLComputePipelineState> made = [device newComputePipelineStateWithDescriptor:d
                                                                                 options:(MTLPipelineOption)((1u << 18) | 3u)
                                                                              reflection:&reflection
                                                                                   error:&error];
        NSDictionary *figures = nil;
        if (made && [reflection respondsToSelector:NSSelectorFromString(@"performanceStatistics")])
            figures = [reflection valueForKey:@"performanceStatistics"];
        if (!made) trouble = "it did not compile again";
        else if (![figures isKindOfClass:[NSDictionary class]] || !figures.count) trouble = "this macOS version does not give them";
        else {
            f.registers = ps_number(figures, @"Temporary register count");
            f.uniform = ps_number(figures, @"Uniform register count");
            f.spilled = ps_number(figures, @"Spilled bytes");
            f.spilled_shared = ps_number(figures, @"Thread invariant spilled bytes");
            f.instructions = ps_number(figures, @"Instruction count");
            f.group_bytes = (long long)made.staticThreadgroupMemoryLength;
            if (f.registers < 0 && f.spilled < 0) trouble = "this macOS version names them differently";
        }
    } @catch (NSException *e) {
        trouble = "Metal refused the question";
    }
    ps_format(line, sizeof line, s->fnv, &f, trouble);
    fprintf(stderr, "%s\n", line);
}

// A program among the first n of a report. The bridge's own programs were never kept and are passed over.
static void ps_wanted(u64 handle)
{
    WMPipelineStatsSource *s = ps_take(handle);
    if (!s) return;
    static dispatch_queue_t queue;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        queue = dispatch_queue_create("winmac.pipeline-stats", dispatch_queue_attr_make_with_qos_class(
            DISPATCH_QUEUE_SERIAL, QOS_CLASS_UTILITY, 0));
    });
    dispatch_async(queue, ^{ @autoreleasepool { ps_measure(s); } });
}
#endif
