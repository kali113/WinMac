// What the counters of passes that follow one another compare (WINMAC_METAL_CPU_TIMES), from the words of K_PASS: eight
// colour records of five words, depth (from 40) and stencil (from 44) of four, each a texture, its level and slice,
// its load and store actions and its clear value; then size, samples and layers.
#ifndef WINMAC_PASS_MERGE_H
#define WINMAC_PASS_MERGE_H

// Whether two passes draw into the same levels and slices of the same textures at the same size.
static inline int pass_same_targets(const u64 *o, const u64 *before)
{
    for (int q = 0; q < 8; q++)
        if (o[5 * q] != before[5 * q] || o[5 * q + 1] != before[5 * q + 1]) return 0;
    if (o[40] != before[40] || o[41] != before[41] || o[44] != before[44] || o[45] != before[45]) return 0;
    return o[48] == before[48] && o[49] == before[49] && o[50] == before[50] && o[51] == before[51];
}

// Whether a pass clears any of its targets.
static inline int pass_clears(const u64 *o)
{
    for (int q = 0; q < 8; q++)
        if (o[5 * q] && (o[5 * q + 2] & 0xff) % 3 == 1) return 1;
    return (o[40] && (o[42] & 0xff) % 3 == 1) || (o[44] && (o[46] & 0xff) % 3 == 1);
}

#endif // WINMAC_PASS_MERGE_H
