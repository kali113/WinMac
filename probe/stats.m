// Whether this Mac's Metal hands out the compiler's figures for a program (registers, spilled bytes), and under which name.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <objc/runtime.h>
int main(void) { @autoreleasepool {
    id<MTLDevice> d = MTLCreateSystemDefaultDevice();
    printf("%s, %s\n", d.name.UTF8String, NSProcessInfo.processInfo.operatingSystemVersionString.UTF8String);
    NSError *e = nil;
    id<MTLLibrary> l = [d newLibraryWithSource:@"kernel void k(device float *a [[buffer(0)]], uint i [[thread_position_in_grid]]) { float x = a[i]; for (uint n = 0; n < 9; n++) x = x * a[n] + float(n); a[i] = x; }" options:nil error:&e];
    MTLComputePipelineDescriptor *p = [MTLComputePipelineDescriptor new];
    p.computeFunction = [l newFunctionWithName:@"k"];
    for (int bit = 0; bit < 24; bit++) {
        MTLComputePipelineReflection *r = nil;
        @try {
            id s = [d newComputePipelineStateWithDescriptor:p options:(MTLPipelineOption)((1u << bit) | 3u) reflection:&r error:&e];
            id f = [r respondsToSelector:NSSelectorFromString(@"performanceStatistics")] ? [(id)r valueForKey:@"performanceStatistics"] : @"no such property";
            NSString *t = [f description] ?: @"nil";
            printf("bit %d: %s, class %s, figures: %s\n", bit, s ? "made" : "not made", object_getClassName(r), [t stringByReplacingOccurrencesOfString:@"\n" withString:@" "].UTF8String);
        } @catch (NSException *x) { printf("bit %d: %s\n", bit, x.reason.UTF8String); }
        if (bit == 18 && r) for (Class c = object_getClass(r); c && c != NSObject.class; c = class_getSuperclass(c)) {
            unsigned n = 0; Method *m = class_copyMethodList(c, &n);
            for (unsigned i = 0; i < n; i++) { NSString *q = NSStringFromSelector(method_getName(m[i])); if ([q.lowercaseString containsString:@"stat"]) printf("  %s has %s\n", class_getName(c), q.UTF8String); }
            free(m);
        }
    }
} return 0; }
