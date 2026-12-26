// WinMac by sahib453 and the WinMac contributors, https://github.com/sahib453/WinMac. GPL-3.0-or-later, credit required: see NOTICE.
// Keeps the Metal 4 path going when macOS drops one of its two command queues: the main queue (mtl4_queue) or the
// display queue (mtl4-fx.h). Included by mtl4-cmd-state.h.
//
// Who does what:
// - Any thread, mostly Metal's feedback callbacks, asks for a queue to be looked after (m4q_lost). That stores one word.
// - The thread that holds submit_lock acts on it before it encodes anything (m4q_tend, m4q_tend_screen). Nothing else
//   replaces a queue, so whoever holds submit_lock sees a queue, its fences and its epoch that belong together.
// - The thread that hands presents over later (present_in_turn, mtl4-fx.h) does not hold submit_lock. It holds
//   m4q_screen_commit instead, and the display queue and its epoch change only under that lock as well.
// Order of the locks: submit_lock, then m4q_screen_commit or residency_lock or m4q_trail_lock. None of the last three is
// held while waiting for the GPU.
//
// The trail: the GPU writes each submission's serial to memory behind the submission's work. A submission that counts as
// done and left no serial never ran, whatever its events say.

enum { M4Q_MAIN, M4Q_SCREEN };
enum { M4Q_DISPATCH, M4Q_PIPE, M4Q_DRAW, M4Q_RT };
enum {
    M4Q_LIMIT = 32,       // replacements of one queue
    M4Q_TEST_MS = 2000,   // how long a test may take
    M4Q_TRAIL = 64,       // submissions remembered; more than can be under way (MTL4_CMD_RING)
    M4Q_TRAIL_PIPES = 6,
};
static const u64 M4Q_PAUSE_NS = 10000000000ull; // after an attempt that led nowhere

static int m4q_revive_on(void)
{
    static int on = -1;
    if (on < 0) {
        const char *e = getenv("WINMAC_MTL4_QUEUE_RECOVERY");
        on = !(e && !strcmp(e, "0"));
    }
    return on;
}

static int m4q_notes_on(void)
{
    static int on = -1;
    if (on < 0) {
        const char *e = getenv("WINMAC_MTL4_GPU_TRAIL");
        on = !(e && !strcmp(e, "0"));
    }
    return on;
}

// --- What to do: no Metal and no state in here ---

enum m4q_cause { M4Q_REVOKED, M4Q_TIMEOUTS, M4Q_SKIPPED, M4Q_FORCED };
enum m4q_answer { M4Q_UNTESTED, M4Q_RAN, M4Q_NO_EFFECT, M4Q_SILENT };
enum m4q_step {
    M4Q_TEST,          // test the queue, then ask again
    M4Q_KEEP,          // the queue is well: forget the timeouts
    M4Q_ONE_OFF,       // the queue is well: do not report this gap again
    M4Q_LEAVE,         // it may only be busy: look again later
    M4Q_FOLLOW,        // replace it; the new queue starts when the old one has finished
    M4Q_ABANDON,       // replace it; nothing waits for the old one
};

static enum m4q_step m4q_decide(enum m4q_cause cause, enum m4q_answer answer)
{
    if (cause == M4Q_REVOKED) return M4Q_ABANDON;
    if (cause == M4Q_FORCED) return M4Q_FOLLOW;
    switch (answer) {
    case M4Q_UNTESTED: return M4Q_TEST;
    case M4Q_RAN: return cause == M4Q_TIMEOUTS ? M4Q_KEEP : M4Q_ONE_OFF;
    case M4Q_NO_EFFECT: return M4Q_FOLLOW; // it runs nothing, but its signals still come, in order
    case M4Q_SILENT: return cause == M4Q_TIMEOUTS ? M4Q_ABANDON : M4Q_LEAVE;
    }
    return M4Q_LEAVE;
}

// --- Requests ---

struct m4q_life {
    const char *name;
    _Atomic uint32_t epoch;  // 1 for the first queue
    _Atomic uint32_t extra;  // replacements the limit does not count (the forced one)
    // The request: epoch * 2 + (revoked ? 1 : 0), 0 for none. Only ever raised by those who ask, so a later epoch wins over
    // an older one and, within an epoch, a revoked queue over timeouts, in whatever order the threads arrive.
    _Atomic u64 request;
    u64 pause_until;         // submit_lock: no replacement is tried before this
};
static struct m4q_life m4q_lives[2] = {
    { .name = "main queue", .epoch = 1 },
    { .name = "display queue", .epoch = 1 },
};
static pthread_mutex_t m4q_screen_commit = PTHREAD_MUTEX_INITIALIZER;
// Submissions are halted for good: a caller was told to halt, or a queue used up its replacements. A replacement of the
// other queue must not start them again.
static _Atomic int m4q_ended;

static uint32_t m4q_epoch(int which)
{
    return atomic_load(&m4q_lives[which].epoch);
}

// `epoch`: the queue's epoch, read before this call. A forced replacement changes `extra` first and the epoch second, so a
// thread that runs in between counts one replacement too few, never one too many.
static int m4q_used_up(struct m4q_life *q, uint32_t epoch)
{
    return epoch - 1 >= M4Q_LIMIT + atomic_load(&q->extra);
}

static void m4q_request(struct m4q_life *q, uint32_t epoch, int gone)
{
    u64 want = (u64)epoch * 2 + (gone != 0), seen = atomic_load(&q->request);
    while (seen < want && !atomic_compare_exchange_weak(&q->request, &seen, want)) {}
}

static int m4q_lost(int which, uint32_t epoch, int gone)
{
    struct m4q_life *q = &m4q_lives[which];
    uint32_t now = atomic_load(&q->epoch);
    if (epoch < now) return 1; // that queue is replaced already
    if (!m4q_revive_on() || m4q_used_up(q, now) || atomic_load(&m4q_ended)) {
        atomic_store(&m4q_ended, 1);
        return 0;
    }
    m4q_request(q, now, gone);
    return 1;
}

// Takes the request for the queue in use, with its cause. One for an older queue is dropped here.
static int m4q_take(struct m4q_life *q, enum m4q_cause *cause)
{
    if (!atomic_load_explicit(&q->request, memory_order_relaxed) || now_ns() < q->pause_until) return 0;
    u64 got = atomic_exchange(&q->request, 0);
    if (got / 2 != atomic_load(&q->epoch)) return 0;
    *cause = got & 1 ? M4Q_REVOKED : M4Q_TIMEOUTS;
    return 1;
}

// --- The trail ---

struct m4q_trail {
    u64 serial;
    int slot;
    uint8_t sent;     // committed
    uint8_t settled;  // its slot is in use again: `landed` has the answer
    uint8_t landed;
    uint32_t dispatches, draws, builds;
    uint32_t pipe_n;  // changes of pipeline; the last few are in `pipes`
    u64 pipes[M4Q_TRAIL_PIPES];
};
static _Atomic int m4q_trail_open;   // submissions are recorded
static struct m4q_trail m4q_current; // submit_lock: the submission being encoded
static os_unfair_lock m4q_trail_lock = OS_UNFAIR_LOCK_INIT;
// Under m4q_trail_lock:
static struct m4q_trail m4q_trails[M4Q_TRAIL]; // by serial
static u64 m4q_slot_serial[MTL4_CMD_RING];     // the last serial written from each slot
static u64 m4q_trail_floor;                    // up to here every submission ran or was reported
static u64 m4q_trail_last;
static id<MTLBuffer> m4q_marks;                // for each slot the serial to write, then the serial the GPU wrote

static inline int m4q_recording(void)
{
    return atomic_load_explicit(&m4q_trail_open, memory_order_relaxed);
}

static u64 m4q_mark_of(int slot)
{
    return ((_Atomic u64 *)m4q_marks.contents)[2 * slot + 1];
}

static int m4q_landed(const struct m4q_trail *t)
{
    return t->settled ? t->landed : m4q_mark_of(t->slot) == t->serial;
}

static inline void m4q_note_begin(u64 serial)
{
    if (!m4q_recording()) return;
    m4q_current = (struct m4q_trail){ .serial = serial };
}

static inline void m4q_note_work(int kind, u64 pipe)
{
    if (!m4q_recording()) return;
    struct m4q_trail *t = &m4q_current;
    if (kind == M4Q_DRAW) { t->draws++; return; }
    if (kind == M4Q_RT) { t->builds++; return; }
    if (kind == M4Q_DISPATCH) t->dispatches++;
    if (!t->pipe_n || t->pipes[(t->pipe_n - 1) % M4Q_TRAIL_PIPES] != pipe)
        t->pipes[t->pipe_n++ % M4Q_TRAIL_PIPES] = pipe;
}

static int m4q_note_stamp(id<MTL4ComputeCommandEncoder> ce, int slot, u64 serial) API_AVAILABLE(macos(26.0))
{
    if (!m4q_recording() || !ce || slot < 0 || slot >= MTL4_CMD_RING) return 0;
    os_unfair_lock_lock(&m4q_trail_lock);
    // The slot's last submission is finished: read what it left before this one can write over it.
    u64 before = m4q_slot_serial[slot];
    struct m4q_trail *old = &m4q_trails[before % M4Q_TRAIL];
    if (before && old->serial == before && !old->settled) {
        old->landed = m4q_mark_of(slot) == before;
        old->settled = 1;
    }
    m4q_slot_serial[slot] = serial;
    ((_Atomic u64 *)m4q_marks.contents)[2 * slot] = serial;
    m4q_current.serial = serial;
    m4q_current.slot = slot;
    m4q_trails[serial % M4Q_TRAIL] = m4q_current; // from here on, so that a fault that comes at once finds it
    os_unfair_lock_unlock(&m4q_trail_lock);
    [ce copyFromBuffer:m4q_marks sourceOffset:(NSUInteger)slot * 16
              toBuffer:m4q_marks destinationOffset:(NSUInteger)slot * 16 + 8 size:8];
    return 1;
}

static void m4q_note_sent(u64 serial)
{
    os_unfair_lock_lock(&m4q_trail_lock);
    struct m4q_trail *t = &m4q_trails[serial % M4Q_TRAIL];
    if (t->serial == serial) t->sent = 1;
    if (serial > m4q_trail_last) m4q_trail_last = serial;
    os_unfair_lock_unlock(&m4q_trail_lock);
}

// The first submission up to `last` that was committed and has left no mark, 0 for none. m4q_trail_lock is held. With
// `settle`, the floor moves up over those that did: only for a `last` that counts as done.
static u64 m4q_first_missing(u64 last, int settle)
{
    u64 s = m4q_trail_floor + 1;
    if (last >= M4Q_TRAIL && s < last - M4Q_TRAIL + 1) s = last - M4Q_TRAIL + 1;
    for (; s <= last; s++) {
        const struct m4q_trail *t = &m4q_trails[s % M4Q_TRAIL];
        if (t->serial == s && t->sent && !m4q_landed(t)) return s;
        if (settle) m4q_trail_floor = s;
    }
    return 0;
}

static void m4q_trail_say(const char *why, const char *what, const struct m4q_trail *t)
{
    char pipes[M4Q_TRAIL_PIPES * 20 + 1] = "";
    uint32_t n = t->pipe_n < M4Q_TRAIL_PIPES ? t->pipe_n : M4Q_TRAIL_PIPES;
    for (uint32_t i = 0, at = 0; i < n; i++)
        at += (uint32_t)snprintf(pipes + at, sizeof(pipes) - at, " %llx", t->pipes[(t->pipe_n - n + i) % M4Q_TRAIL_PIPES]);
    fprintf(stderr, "winmac_metal: mtl4 trail (%s): %s %llu: %u dispatches, %u draws, %u structure builds, %u pipeline changes, last pipelines:%s\n",
            why ?: "?", what, t->serial, t->dispatches, t->draws, t->builds, t->pipe_n, n ? pipes : " none");
}

// `serial` 0: no submission to name.
static void m4q_note_print(const char *why, u64 serial)
{
    if (!m4q_recording()) return;
    static _Atomic u64 last_ns;
    u64 now = now_ns(), last = atomic_load(&last_ns);
    if ((last && now < last + 500000000ull) || !atomic_compare_exchange_strong(&last_ns, &last, now)) return;
    struct m4q_trail missing = {0}, named = {0};
    os_unfair_lock_lock(&m4q_trail_lock);
    u64 first = m4q_first_missing(m4q_trail_last, 0);
    if (first) missing = m4q_trails[first % M4Q_TRAIL];
    if (serial && serial != first && m4q_trails[serial % M4Q_TRAIL].serial == serial) named = m4q_trails[serial % M4Q_TRAIL];
    int ran = named.serial && m4q_landed(&named);
    os_unfair_lock_unlock(&m4q_trail_lock);
    if (missing.serial) m4q_trail_say(why, "first submission the GPU has not finished is", &missing);
    else fprintf(stderr, "winmac_metal: mtl4 trail (%s): the GPU finished every submission it was sent\n", why ?: "?");
    if (named.serial) m4q_trail_say(why, ran ? "named, and finished:" : "named, and not finished:", &named);
}

// Forgets every submission up to `serial`. After a queue was replaced the old one may still write its marks, so the new
// one gets memory of its own; without any, the trail ends here.
static void m4q_trail_restart(u64 serial, NSMutableArray *kept)
{
    id<MTLBuffer> marks = [device newBufferWithLength:MTL4_CMD_RING * 16
                                              options:MTLResourceStorageModeShared | MTLResourceHazardTrackingModeUntracked];
    if (marks) {
        memset(marks.contents, 0, marks.length);
        make_resident(marks);
    }
    os_unfair_lock_lock(&m4q_trail_lock);
    if (m4q_marks) [kept addObject:m4q_marks];
    if (marks) m4q_marks = marks; // else the old one stays, for a fault that is being printed
    memset(m4q_trails, 0, sizeof(m4q_trails));
    memset(m4q_slot_serial, 0, sizeof(m4q_slot_serial));
    m4q_trail_floor = m4q_trail_last = serial;
    os_unfair_lock_unlock(&m4q_trail_lock);
    atomic_store(&m4q_trail_open, marks != nil);
}

// --- Slots ---

// The command buffers, allocators and memory of a ring, a slot of which is free while its semaphore is up.
struct m4q_ring {
    int n;
    __strong id *alloc, *cb;
    __strong dispatch_semaphore_t *sem;
    __strong id<MTLBuffer> *memory;
    NSUInteger bytes; // of the memory; 0 where the ring makes it when it needs it
};
static struct m4q_ring m4q_rings[2];

// submit_lock is held (everything below). What a queue that was given up may still use: kept for the life of the process.
static NSMutableArray *m4q_kept;

// Gives the slots that a queue has not handed back new contents, so that nobody waits for that queue. A callback that
// comes after all raises the semaphore it was made with.
static void m4q_renew_slots(struct m4q_ring *r) API_AVAILABLE(macos(26.0))
{
    for (int i = 0; i < r->n; i++) {
        if (!dispatch_semaphore_wait(r->sem[i], DISPATCH_TIME_NOW)) {
            dispatch_semaphore_signal(r->sem[i]);
            continue;
        }
        id alloc = [device newCommandAllocator], cb = [device newCommandBuffer];
        dispatch_semaphore_t sem = dispatch_semaphore_create(1);
        id<MTLBuffer> memory = r->bytes ? [device newBufferWithLength:r->bytes
            options:MTLResourceStorageModeShared | MTLResourceHazardTrackingModeUntracked] : nil;
        if (!alloc || !cb || !sem || (r->bytes && !memory)) continue; // then this slot is waited for
        if (memory) make_resident(memory);
        [m4q_kept addObject:r->alloc[i]];
        [m4q_kept addObject:r->cb[i]];
        [m4q_kept addObject:r->sem[i]]; // it may not be freed while it is down
        if (r->memory[i]) [m4q_kept addObject:r->memory[i]];
        r->alloc[i] = alloc;
        r->cb[i] = cb;
        r->sem[i] = sem;
        r->memory[i] = memory;
    }
}

// --- Testing a queue ---

// Has `queue` write to memory the CPU then looks at. What the test used is let go only once it ran.
static enum m4q_answer m4q_try(id<MTL4CommandQueue> queue, double *ms) API_AVAILABLE(macos(26.0))
{
    enum { BYTES = 64, MARK = 0xA5 };
    *ms = 0;
    id<MTLBuffer> memory = [device newBufferWithLength:BYTES
                                               options:MTLResourceStorageModeShared | MTLResourceHazardTrackingModeUntracked];
    id<MTL4CommandAllocator> alloc = [device newCommandAllocator];
    id<MTL4CommandBuffer> cb = [device newCommandBuffer];
    id<MTLSharedEvent> done = [device newSharedEvent];
    if (!queue || !memory || !alloc || !cb || !done) return M4Q_SILENT;
    memset(memory.contents, 0, BYTES);
    make_resident(memory);
    os_unfair_lock_lock(&residency_lock);
    drain_pending_residency();
    if (residency_dirty) { pace_residency(residency); if (keep_ms() || detach_on()) keep_resident(); residency_dirty = 0; }
    os_unfair_lock_unlock(&residency_lock);

    [cb beginCommandBufferWithAllocator:alloc];
    id<MTL4ComputeCommandEncoder> ce = [cb computeCommandEncoder];
    if (!ce) { [cb endCommandBuffer]; return M4Q_SILENT; }
    [ce fillBuffer:memory range:NSMakeRange(0, BYTES) value:MARK];
    [ce endEncoding];
    [cb endCommandBuffer];
    MTL4CommitOptions *opts = [MTL4CommitOptions new];
    [opts addFeedbackHandler:^(id<MTL4CommitFeedback> fb) {
        (void)fb; (void)alloc; (void)cb; (void)memory;
    }];
    u64 began = now_ns();
    [queue commit:&cb count:1 options:opts];
    [queue signalEvent:done value:1];
    BOOL answered = [done waitUntilSignaledValue:1 timeoutMS:M4Q_TEST_MS];
    *ms = (double)(now_ns() - began) / 1e6;
    int wrote = 0;
    for (int i = 0; i < BYTES; i++) wrote += ((const volatile uint8_t *)memory.contents)[i] == MARK;
    if (answered && wrote == BYTES) {
        unresident(memory);
        return M4Q_RAN;
    }
    [m4q_kept addObject:@[ memory, alloc, cb, done ]];
    return answered ? M4Q_NO_EFFECT : M4Q_SILENT;
}

// --- Replacing a queue ---

// Where a queue's owner keeps it and its fences (`rfence` NULL: it has one).
struct m4q_place {
    __strong id *queue;
    __strong id<MTLFence> *fence, *rfence;
};

static const char *m4q_cause_text(enum m4q_cause cause)
{
    switch (cause) {
    case M4Q_REVOKED: return "macOS revoked it";
    case M4Q_TIMEOUTS: return "repeated timeouts";
    case M4Q_SKIPPED: return "macOS skipped its work";
    case M4Q_FORCED: return "WINMAC_MTL4_TEST_QUEUE_REPLACE";
    }
    return "?";
}

static const char *m4q_answer_text(enum m4q_answer answer)
{
    switch (answer) {
    case M4Q_RAN: return "ran";
    case M4Q_NO_EFFECT: return "was signalled as done but did not run";
    default: return "gave no answer";
    }
}

static void m4q_raise(id<MTLSharedEvent> ev, u64 value)
{
    if (ev && ev.signaledValue < value) ev.signaledValue = value;
}

static void m4q_forget_timeouts(void)
{
    os_unfair_lock_lock(&mtl4_fault_lock);
    mtl4_fault_count = 0;
    os_unfair_lock_unlock(&mtl4_fault_lock);
}

// The main queue's part: `mtl4_queue` and the fences are the new ones already.
static void m4q_restart_main(int abandon) API_AVAILABLE(macos(26.0))
{
    mtl4_bootstrap_fence((id<MTL4CommandQueue>)mtl4_queue, mtl4_fence);
    mtl4_rfence_armed = 0;
    mtl4_last_was_render = 0;
    mtl4_last_on_m3 = 0;     // the next Metal 3 work waits for the new queue
    mtl4_need_queue_bar = 1; // the first encoder sees all that was written before
    if (abandon) {
        // No signal of the old queue may be needed any more, nor a callback of it. One that comes later changes nothing: a
        // shared event does not go down when the GPU signals a lower value.
        m4q_raise(event, last_serial);
        m4q_raise(mtl4_xev, atomic_load(&mtl4_xval));
        for (u64 s = atomic_load(&mtl4_comp_head) + 1; s <= last_serial; s++) mtl4_comp_mark(s);
        m4q_renew_slots(&m4q_rings[M4Q_MAIN]);
        m4q_renew_slots(&m4q_rings[M4Q_SCREEN]); // frame generation's work for the main queue is in there
        for (int i = 0; i < MTL4_CMD_RING; i++) {
            if (mtl4_tlab_buf[i]) continue;
            mtl4_tlab_ptr[i] = NULL;
            mtl4_tlab_gpu[i] = 0;
            mtl4_tlab_cap[i] = 0;
        }
    }
    if (m4q_recording()) m4q_trail_restart(last_serial, m4q_kept);
}

static int m4q_replace(int which, struct m4q_place at, enum m4q_cause cause, int abandon) API_AVAILABLE(macos(26.0))
{
    struct m4q_life *q = &m4q_lives[which];
    id<MTL4CommandQueue> new_queue = [device newMTL4CommandQueue], old = (id<MTL4CommandQueue>)*at.queue;
    id<MTLFence> fence4 = [device newFence], rfence4 = at.rfence ? [device newFence] : nil;
    // An event of its own: a late signal on a shared one could come after a higher value.
    id<MTLSharedEvent> baton = abandon ? nil : [device newSharedEvent];
    if (!new_queue || !fence4 || (at.rfence && !rfence4) || (!abandon && !baton)) {
        fprintf(stderr, "winmac_metal: mtl4 %s cannot be replaced (%s): Metal made no new one; the next try is in %llu s\n",
                q->name, m4q_cause_text(cause), M4Q_PAUSE_NS / 1000000000ull);
        q->pause_until = now_ns() + M4Q_PAUSE_NS;
        return 0;
    }
    if (which == M4Q_SCREEN) pthread_mutex_lock(&m4q_screen_commit);
    if (baton) {
        [old signalEvent:baton value:1];
        [new_queue waitForEvent:baton value:1];
        [m4q_kept addObject:baton];
    }
    if (residency && !detach_on()) {
        os_unfair_lock_lock(&residency_lock);
        [new_queue addResidencySet:residency];
        [old removeResidencySet:residency];
        os_unfair_lock_unlock(&residency_lock);
    }
    [m4q_kept addObject:old];
    [m4q_kept addObject:*at.fence];
    if (at.rfence) [m4q_kept addObject:*at.rfence];
    *at.queue = new_queue;
    *at.fence = fence4;
    if (at.rfence) *at.rfence = rfence4;
    if (cause == M4Q_FORCED) atomic_fetch_add(&q->extra, 1);
    uint32_t epoch = atomic_fetch_add(&q->epoch, 1) + 1;
    if (which == M4Q_SCREEN) pthread_mutex_unlock(&m4q_screen_commit);

    m4q_forget_timeouts();
    if (which == M4Q_MAIN) {
        m4q_restart_main(abandon);
    } else {
        if (abandon) m4q_renew_slots(&m4q_rings[M4Q_SCREEN]);
        // The main queue may be waiting for a present that the old queue never ends.
        m4q_raise(mtl4_disp_ev, atomic_load(&mtl4_disp_val));
    }
    // Go on, unless a callback has told its caller to halt meanwhile: it sets m4q_ended first, mtl4_gpu_halted second.
    atomic_store(&mtl4_gpu_halted, 0);
    if (atomic_load(&m4q_ended)) atomic_store(&mtl4_gpu_halted, 1);

    double ms;
    enum m4q_answer answer = m4q_try(new_queue, &ms);
    fprintf(stderr, "winmac_metal: mtl4 %s replaced (%u so far, at most %d): %s; now epoch %u; its test %s (%.1f ms)\n",
            q->name, epoch - 1, M4Q_LIMIT, m4q_cause_text(cause), epoch, m4q_answer_text(answer), ms);
    return 1;
}

// Sees `cause` through to its end. Returns the last step; M4Q_LEAVE also where a replacement could not be made.
static enum m4q_step m4q_look_after(int which, struct m4q_place at, enum m4q_cause cause) API_AVAILABLE(macos(26.0))
{
    struct m4q_life *q = &m4q_lives[which];
    enum m4q_step step = m4q_decide(cause, M4Q_UNTESTED);
    if (step == M4Q_TEST) {
        double ms;
        enum m4q_answer answer = m4q_try((id<MTL4CommandQueue>)*at.queue, &ms);
        step = m4q_decide(cause, answer);
        fprintf(stderr, "winmac_metal: mtl4 %s tested (%s): the test %s (%.1f ms)%s\n",
                q->name, m4q_cause_text(cause), m4q_answer_text(answer), ms,
                step == M4Q_KEEP ? "; keeping the queue" : step == M4Q_ONE_OFF ? "; a one-off, keeping the queue"
                : step == M4Q_LEAVE ? "; looking again in 10 s at the earliest" : "");
    }
    if (step == M4Q_KEEP) {
        m4q_forget_timeouts();
        mtl4_need_queue_bar = 1;
        // Callbacks of the same timeouts may have asked again while the test ran.
        u64 same = (u64)atomic_load(&q->epoch) * 2;
        atomic_compare_exchange_strong(&q->request, &same, 0);
    }
    if (step != M4Q_FOLLOW && step != M4Q_ABANDON) return step;
    if (cause != M4Q_FORCED && m4q_used_up(q, atomic_load(&q->epoch))) {
        atomic_store(&m4q_ended, 1);
        if (!atomic_exchange(&mtl4_gpu_halted, 1))
            fprintf(stderr, "winmac_metal: mtl4 halting further submissions: the %s was replaced %d times\n", q->name, M4Q_LIMIT);
        mtl4_wake_all_waiters();
        return step;
    }
    return m4q_replace(which, at, cause, step == M4Q_ABANDON) ? step : M4Q_LEAVE;
}

// Serves the request for a queue, if there is one.
static int m4q_serve(int which, struct m4q_place at) API_AVAILABLE(macos(26.0))
{
    struct m4q_life *q = &m4q_lives[which];
    enum m4q_cause cause;
    if (!m4q_take(q, &cause)) return 0;
    if (m4q_look_after(which, at, cause) == M4Q_LEAVE) m4q_request(q, atomic_load(&q->epoch), cause == M4Q_REVOKED);
    return 1;
}

static void m4q_look_for_skipped(struct m4q_place at) API_AVAILABLE(macos(26.0))
{
    static u64 pause_until;
    if (!m4q_recording()) return;
    u64 done = mtl4_safe_done_serial();
    os_unfair_lock_lock(&m4q_trail_lock);
    u64 missing = m4q_first_missing(done, 1);
    os_unfair_lock_unlock(&m4q_trail_lock);
    if (!missing) return;
    u64 now = now_ns();
    if (now < pause_until || now < m4q_lives[M4Q_MAIN].pause_until) return;
    fprintf(stderr, "winmac_metal: mtl4 submission %llu counts as done, but the GPU did not run it to its end\n", missing);
    m4q_note_print("skipped work", missing);
    enum m4q_step step = m4q_revive_on() ? m4q_look_after(M4Q_MAIN, at, M4Q_SKIPPED) : M4Q_ONE_OFF;
    if (step == M4Q_LEAVE) pause_until = now_ns() + M4Q_PAUSE_NS;
    if (step != M4Q_ONE_OFF) return;
    os_unfair_lock_lock(&m4q_trail_lock);
    m4q_trail_floor = done;
    os_unfair_lock_unlock(&m4q_trail_lock);
}

static u64 m4q_force_at; // WINMAC_MTL4_TEST_QUEUE_REPLACE, 0 once done

static void m4q_tend(void) API_AVAILABLE(macos(26.0))
{
    if (!mtl4_queue || atomic_load(&m4q_ended)) return;
    struct m4q_place at = { &mtl4_queue, &mtl4_fence, &mtl4_rfence };
    if (m4q_serve(M4Q_MAIN, at)) return;
    if (m4q_force_at && last_serial >= m4q_force_at && now_ns() >= m4q_lives[M4Q_MAIN].pause_until) {
        if (m4q_look_after(M4Q_MAIN, at, M4Q_FORCED) != M4Q_LEAVE) m4q_force_at = 0;
        return;
    }
    if (!atomic_load(&mtl4_gpu_halted)) m4q_look_for_skipped(at);
}

static void m4q_tend_screen(__strong id *queue, id<MTLFence> __strong *fence4, int *fence_armed, u64 *done_val)
    API_AVAILABLE(macos(26.0))
{
    if (!*queue || atomic_load(&m4q_ended)) return;
    uint32_t before = m4q_epoch(M4Q_SCREEN);
    m4q_serve(M4Q_SCREEN, (struct m4q_place){ queue, fence4, NULL });
    if (m4q_epoch(M4Q_SCREEN) == before) return;
    *fence_armed = 0;
    *done_val = 0;
}

static void m4q_start(void)
{
    m4q_kept = [NSMutableArray new];
    m4q_rings[M4Q_MAIN] = (struct m4q_ring){ MTL4_CMD_RING, mtl4_alloc, mtl4_cb, mtl4_sem, mtl4_tlab_buf, 0 };
    if (m4q_notes_on()) m4q_trail_restart(last_serial, m4q_kept);
    const char *e = getenv("WINMAC_MTL4_TEST_QUEUE_REPLACE");
    long long n = e ? atoll(e) : 0;
    m4q_force_at = n > 0 ? (u64)n : 0;
}
