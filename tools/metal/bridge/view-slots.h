// The places of the texture view pools (view-pool.h): which are free, and how a place is told from an object in a handle.
// Plain C with no lock of its own; tools/macos/tests/view-pool.sh runs it without Metal.
#pragma once
#include <stdint.h>

enum { VIEW_POOL_BITS = 14, VIEW_POOL_SIZE = 1 << VIEW_POOL_BITS, VIEW_POOLS_MAX = 16, VIEW_SLOTS_MAX = VIEW_POOL_SIZE * VIEW_POOLS_MAX };

// `given`: places given back, the last one on top. `fresh`: places never handed out start here.
struct view_slots { uint32_t given[VIEW_SLOTS_MAX]; uint32_t given_n, fresh; };

// A free place, or -1 with all of them taken. One given back goes first, so few pools are ever made.
static int64_t view_slots_take(struct view_slots *s)
{
    if (s->given_n) return s->given[--s->given_n];
    if (s->fresh < VIEW_SLOTS_MAX) return s->fresh++;
    return -1;
}

static void view_slots_give(struct view_slots *s, uint32_t slot)
{
    if (slot < s->fresh && s->given_n < VIEW_SLOTS_MAX) s->given[s->given_n++] = slot;
}

// The handle of a place: odd, which the address of no object is, under a mark no address has in its top 16 bits.
#define VIEW_SLOT_MARK 0x5653ull
static uint64_t view_slot_handle(uint32_t slot) { return VIEW_SLOT_MARK << 48 | (uint64_t)slot << 1 | 1; }

// The place `handle` names, or -1 for an object's.
static int64_t view_slot_of(uint64_t handle)
{
    if ((handle & 1) == 0 || handle >> 48 != VIEW_SLOT_MARK) return -1;
    uint64_t slot = (handle & 0xffffffffffffull) >> 1;
    return slot < VIEW_SLOTS_MAX ? (int64_t)slot : -1;
}
