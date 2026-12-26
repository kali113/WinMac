// WINMAC_METAL_TEX_PLAIN=<sum>, Apple family 10 (M5) only: textures the GPU keeps as plain texels, without its lossless
// compression. From family 10 on the GPU also compresses what compute programs write, which saves memory traffic where
// neighbours are read and written together, and costs some where the texels are scattered: a write of one texel can
// read and pack a whole block again. 1: volumes that programs write (froxels, irradiance). 2: volumes that programs only
// read (noise). 4: flat textures that compute programs write and nothing draws into.
// Plain C, so tools/macos/tests/plain-textures.sh runs it without Metal.
#pragma once

enum { TEX_PLAIN_VOLUMES_WRITTEN = 1, TEX_PLAIN_VOLUMES_READ = 2, TEX_PLAIN_FLAT_WRITTEN = 4 };

// Whether a texture is to be plain: `family` as winmac_family gives it (1010: M5), `volume` for a 3D texture, `usage` as
// MTLTextureUsage (1 read, 2 write, 4 render target), `samples` a texel.
static int tex_plain(unsigned kinds, int family, int volume, unsigned long usage, unsigned long samples)
{
    if (!kinds || family < 1010 || samples > 1 || (usage & 4)) return 0;
    if (volume) return (kinds & ((usage & 2) ? TEX_PLAIN_VOLUMES_WRITTEN : TEX_PLAIN_VOLUMES_READ)) != 0;
    return (kinds & TEX_PLAIN_FLAT_WRITTEN) != 0 && (usage & 2) != 0;
}

#ifdef __OBJC__
// Applies the switch to a texture's descriptor, its size query included: both must say the same.
static void tex_plain_apply(MTLTextureDescriptor *d)
{
    static dispatch_once_t once;
    static unsigned kinds;
    dispatch_once(&once, ^{
        const char *e = getenv("WINMAC_METAL_TEX_PLAIN");
        int n = e ? atoi(e) : 0;
        kinds = n > 0 && n < 8 ? (unsigned)n : 0;
        if (n && winmac_family(device) < 1010) fprintf(stderr, "winmac_metal: WINMAC_METAL_TEX_PLAIN is for Apple family 10 (M5): off here\n");
        else if (kinds) fprintf(stderr, "winmac_metal: textures without the GPU's compression (WINMAC_METAL_TEX_PLAIN=%u)\n", kinds);
    });
    if (kinds && tex_plain(kinds, winmac_family(device), d.textureType == MTLTextureType3D, d.usage, d.sampleCount)) d.allowGPUOptimizedContents = NO;
}
#endif
