#!/bin/sh
# Check how the finished picture is scaled to the window, without starting Wine: the launcher's choice by GPU family, and
# the sizes the bridge uses MetalFX's spatial scaler for, and what it draws with at the others.
set -eu
cd "$(dirname "$0")/../../.."
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
mkdir -p "$root/tools/macos" "$root/target/metal"
cp tools/macos/play-main-mac.sh "$root/tools/macos/"
cat > "$root/tools/macos/winmac.sh" <<'STUB'
#!/bin/sh
printf '%s\n' "${WINMAC_METAL_PRESENT_FILTER-unset}"
STUB
chmod +x "$root/tools/macos/winmac.sh"
# The chip's name, as sysctl gives it.
mkdir "$root/bin"
printf '#!/bin/sh\necho "${CHIP:-Apple M5 Pro}"\n' > "$root/bin/sysctl"
chmod +x "$root/bin/sysctl"
check() {
    expected=$1
    shift
    actual=$(env -i PATH="$root/bin:/usr/bin:/bin:/usr/sbin:/sbin" WINMAC_GPU=metal RAYS=0 "$@" sh "$root/tools/macos/play-main-mac.sh" test.exe 2>/dev/null)
    [ "$actual" = "$expected" ] || { echo "Expected $expected for family ${family:-unknown} '$*', got $actual" >&2; exit 1; }
}
# No family helper (an old build): the cheap filter.
check linear
for family in 1007 1008 1009 1010; do
    printf '#!/bin/sh\necho %s\n' "$family" > "$root/target/metal/gpu-family"
    chmod +x "$root/target/metal/gpu-family"
    if [ "$family" = 1010 ]; then check metalfx; else check linear; fi
    # An M6 reports family 10 too, and stalls with metalfx (#517).
    check linear CHIP='Apple M6'
    for choice in nearest linear metalfx; do check "$choice" "WINMAC_METAL_PRESENT_FILTER=$choice"; done
done

{
    printf '%s\n' '#import <Metal/Metal.h>' '#import <MetalFX/MetalFX.h>' '#include <assert.h>' '#include <stdio.h>' 'static id<MTLDevice> device;' 'static id present_linear_pipeline;'
    sed -n '/^static BOOL present_linear(/,/^}/p' tools/metal/bridge/layer-hud.h
    # The Objective-C source is embedded in the bridge's build script.
    sed -n '/^static id<MTLFXSpatialScaler> fx_scaler;/,/^}/p' tools/macos/metal-bridge.sh
    cat <<'OBJC'
int main(void)
{
    @autoreleasepool {
        device = MTLCreateSystemDefaultDevice();
        if (!device || ![MTLFXSpatialScalerDescriptor supportsDevice:device]) { puts("no MetalFX spatial scaler here: sizes not checked"); return 0; }
        MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:1920 height:1080 mipmapped:NO];
        d.storageMode = MTLStorageModePrivate;
        id<MTLTexture> plane = [device newTextureWithDescriptor:d];
        assert(!fx_prepare(plane, MTLPixelFormatBGRA8Unorm, 1920, 1080)); // the same size: nothing to scale
        assert(!fx_prepare(plane, MTLPixelFormatBGRA8Unorm, 1512, 850));  // it cannot shrink
        id<MTLTexture> out = fx_prepare(plane, MTLPixelFormatBGRA8Unorm, 3024, 1701);
        assert(out && out.width == 3024 && out.height == 1701);
        assert(fx_prepare(plane, MTLPixelFormatBGRA8Unorm, 3024, 1701) == out); // kept for the next frame
        present_linear_pipeline = [NSObject new];
        #define LINEAR(filter, scaled, w, h) present_linear(filter, plane, scaled, (MTLViewport){0, 0, w, h, 0, 1})
        assert(LINEAR(2, nil, 1512, 850));    // MetalFX cannot shrink: linear, not nearest
        assert(LINEAR(2, nil, 1920, 1079));   // one side is enough
        assert(LINEAR(2, nil, 960, 540));     // half size: nearest would drop every other row
        assert(LINEAR(2, nil, 3024, 1701));   // MetalFX refused an uneven enlargement
        assert(!LINEAR(2, nil, 1920, 1080));  // the same size: nearest is exact
        assert(LINEAR(2, nil, 3840, 2160));   // refused at a whole multiple: as the generated frames
        assert(!LINEAR(2, out, 3024, 1701));  // MetalFX did the scaling
        assert(LINEAR(1, nil, 1920, 1080));   // linear and nearest stay as asked for
        assert(!LINEAR(0, nil, 1512, 850));
    }
    return 0;
}
OBJC
} > "$root/check.m"
/usr/bin/clang -fobjc-arc -Wall -Werror "$root/check.m" -framework Foundation -framework Metal -framework MetalFX -o "$root/check"
"$root/check"

# When the Metal 4 scaler may read the finished picture itself (WINMAC_METAL_PRESENT_DIRECT).
{
    printf '%s\n' '#include <assert.h>'
    sed -n '/^static int present_direct_ok(/,/^}/p' tools/metal/bridge/present-scale.h
    cat <<'C'
int main(void)
{
    assert(present_direct_ok(1, 1, 5, 1, 1));
    assert(!present_direct_ok(0, 1, 5, 1, 1)); // off: always the copy
    assert(!present_direct_ok(1, 0, 5, 1, 1)); // nothing has signalled the fence yet
    assert(!present_direct_ok(1, 1, 4, 1, 1)); // the scaler may not read it
    assert(!present_direct_ok(1, 1, 5, 3, 1)); // not in every way it needs
    assert(!present_direct_ok(1, 1, 5, 1, 0)); // an array or shared memory
    return 0;
}
C
} > "$root/direct.c"
cc -Wall -Werror "$root/direct.c" -o "$root/direct"
"$root/direct"
# Both pictures go through it, and no other place makes the copy.
[ "$(grep -c '^ *mtl4_fx4_encode(' tools/metal/bridge/mtl4-fx.h)" = 2 ] || { echo "the made and the real picture do not share the scaler's encoding" >&2; exit 1; }
if grep -q 'toTexture:fx4_in' tools/metal/bridge/mtl4-fx.h; then echo "a copy outside present-scale.h" >&2; exit 1; fi
echo 'Present filter tests passed'
