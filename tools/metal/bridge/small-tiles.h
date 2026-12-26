// WINMAC_METAL_TILE16=1 (off unless set; a number above 1 sets the size): a render pass of at most 65,536 pixels
// gets tiles of 16x16 pixels in place of the driver's 32x32. The GPU hands a target to its cores tile by tile, so a
// small target has fewer tiles than the GPU has cores: 36x23 is 2 tiles, 120x68 is 12, and with 16x16 they are 6 and
// 40. A larger pass has tiles enough and would only sort its triangles into four times as many. The picture is the
// same: a tile's size changes no pixel.
static unsigned long long small_tiles_max(const char *value)
{
    if (!value) return 0;
    char *end;
    long long n = strtoll(value, &end, 10);
    if (end == value || *end || n <= 0) return 0;
    return n == 1 ? 65536 : (unsigned long long)n;
}

static int small_tiles(unsigned long long width, unsigned long long height)
{
    static long long max = -1;
    if (max < 0) {
        max = (long long)small_tiles_max(getenv("WINMAC_METAL_TILE16"));
        if (max) fprintf(stderr, "winmac_metal: render passes of at most %lld pixels have 16x16 tiles (WINMAC_METAL_TILE16)\n", max);
    }
    return width && height && width <= (unsigned long long)max && height <= (unsigned long long)max / width;
}
