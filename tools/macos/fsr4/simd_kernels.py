# Used by build.sh: the port's runtime with WinMac's version of its simdgroup kernels (tools/metal/fsr4).
from pathlib import Path


def patch(source, sources, out):
    """`source`: the port's fsr411_runtime.h; writes what it now includes to `out`. Apple family 9 runs it; WINMAC_FSR4_KERNELS=winmac or =port names one on any family."""
    sources, out = Path(sources), Path(out)
    kernels = (sources / "simd_kernels.metal").read_text()
    if ')KERNELS"' in kernels:
        raise SystemExit("simd_kernels.metal: unexpected text")
    # Raw strings have a length limit in some compilers: one literal per 200 lines.
    lines = kernels.splitlines(keepends=True)
    parts = ['R"KERNELS(' + "".join(lines[i:i + 200]) + ')KERNELS"' for i in range(0, len(lines), 200)]
    (out / "winmac_simd_kernels.h").write_text("static const char kWinMacSimdKernels[] =\n" + "\n".join(parts) + ";\n")
    (out / "simd_epilogue.h").write_text((sources / "simd_epilogue.h").read_text())
    for old, new in [
        ('#include "fsr411_simd_weights.h"\n',
         '#include "fsr411_simd_weights.h"\n#include "simd_epilogue.h"\n#include "winmac_simd_kernels.h"\n'),
        ("        NSString *source=[NSString stringWithContentsOfFile:ns(sourcePath) encoding:NSUTF8StringEncoding error:nil];\n",
         """        const char *whose=std::getenv("WINMAC_FSR4_KERNELS");
        // Measured on an M4 Pro (Apple family 9) only: families 7 and 8 keep the port's until asked (`winmac`).
        const bool ownKernels=useSimd && !s.neuralTileSize
            && (whose && *whose ? !std::strcmp(whose,"winmac") : [device_ supportsFamily:MTLGPUFamilyApple9]);
        NSString *source=ownKernels ? @(kWinMacSimdKernels)
            : [NSString stringWithContentsOfFile:ns(sourcePath) encoding:NSUTF8StringEncoding error:nil];
"""),
        ("        if (useSimd && !verify_simd(lib,error)) return false;\n",
         """        if (useSimd && !verify_simd(lib,error)) return false;
        const bool floatRound=ownKernels && verify_simd_rounding(lib);
        unsigned floatRounded=0;
"""),
        ("            if([key intValue]==13 && !s.modelLite && !post_cnb_tensors_match_layout(",
         """            if (floatRound)
                floatRounded+=prepare_simd_float_epilogues((const uint8_t *)weights.bytes,weights.length,utf8(entry[@"kind"]),
                                                           np.parameters,(_Float16 *)s.halfWeights.contents);
            if([key intValue]==13 && !s.modelLite && !post_cnb_tensors_match_layout("""),
        ("        // Legacy caches may omit a native pass and fall back to an imported\n",
         """        if (ownKernels) fsr4_logf("FSR simd kernels: WinMac's, %u rounding steps in float",floatRounded);
        // Legacy caches may omit a native pass and fall back to an imported
"""),
        ("    bool verify_simd(id<MTLLibrary> lib, std::string &error) {\n",
         """    // Does the float epilogue give the integer one's results on this GPU? Sums -2^19 .. 2^19 for every shift, once.
    int roundingVerified_ = -1;
    bool verify_simd_rounding(id<MTLLibrary> lib) {
        if (roundingVerified_ >= 0) return roundingVerified_ == 1;
        roundingVerified_ = 0;
        NSError *e = nil;
        id<MTLFunction> fn = [lib newFunctionWithName:@"fsr411_simd_round_probe"];
        id<MTLComputePipelineState> pso = fn ? [device_ newComputePipelineStateWithFunction:fn error:&e] : nil;
        id<MTLBuffer> wrong = [device_ newBufferWithLength:4 options:MTLResourceStorageModeShared];
        id<MTLCommandBuffer> cb = [[device_ newCommandQueue] commandBuffer];
        id<MTLComputeCommandEncoder> enc = pso && wrong ? [cb computeCommandEncoder] : nil;
        if (!enc) return false;
        *(uint32_t *)wrong.contents = 0;
        [enc setComputePipelineState:pso]; [enc setBuffer:wrong offset:0 atIndex:0];
        for (uint32_t shift = 1; shift <= kFloatRoundShifts; ++shift) {
            [enc setBytes:&shift length:4 atIndex:1];
            [enc dispatchThreads:MTLSizeMake(1u << 20,1,1) threadsPerThreadgroup:MTLSizeMake(256,1,1)];
        }
        [enc endEncoding]; [cb commit]; [cb waitUntilCompleted];
        if (cb.status != MTLCommandBufferStatusCompleted || *(uint32_t *)wrong.contents) {
            fsr4_logf("FSR simd kernels: the float rounding differs on this GPU (%u); keeping integers", *(uint32_t *)wrong.contents);
            return false;
        }
        roundingVerified_ = 1; return true;
    }
    bool verify_simd(id<MTLLibrary> lib, std::string &error) {
"""),
    ]:
        if source.count(old) != 1:
            raise SystemExit("WinMac FSR4 encountered an incompatible runtime layout (simd kernels): " + old.strip()[:60])
        source = source.replace(old, new)
    return source
