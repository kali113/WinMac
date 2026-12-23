#!/bin/sh
# WINMAC_FAULT_PRIORITY (tools/metal/bridge/fault-priority.h): Rosetta's exception thread, which every page fault of an x86
# process goes through, gets the highest rank that is not real-time, and only with the switch at 1. Prints how long a
# write to a guarded page takes without and with it: alone, and beside busy threads that rank above that thread, as the
# title's job threads do. Each fault opens its page and the write goes on, as in WinMac's own guard. Needs Rosetta; no
# Wine, GPU or title. FAULT_SECONDS=<s> for each of the four figures, 1 unless set.
set -eu

ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
if ! arch -x86_64 /usr/bin/true 2> /dev/null; then
    echo "SKIP: no Rosetta"
    exit 0
fi
TMP=$(mktemp -d "${TMPDIR:-/tmp}/fault-priority-test.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

cat > "$TMP/test.c" <<'C'
#include "tools/metal/bridge/fault-priority.h"
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

enum { BLOCKS = 64, BLOCK = 1 << 16, MOST = 1 << 20 };
static char *memory;
static _Atomic int stop;
static double took[MOST];

static void rank(int importance, int timeshare)
{
    thread_extended_policy_data_t share = { timeshare };
    thread_precedence_policy_data_t ahead = { importance };
    const thread_act_t self = pthread_mach_thread_np(pthread_self());
    thread_policy_set(self, THREAD_EXTENDED_POLICY, (thread_policy_t)&share, THREAD_EXTENDED_POLICY_COUNT);
    thread_policy_set(self, THREAD_PRECEDENCE_POLICY, (thread_policy_t)&ahead, THREAD_PRECEDENCE_POLICY_COUNT);
}

static void on_fault(int number, siginfo_t *info, void *context)
{
    (void)context;
    const uintptr_t at = (uintptr_t)info->si_addr, from = (uintptr_t)memory;
    if (at < from || at >= from + BLOCKS * BLOCK) { signal(number, SIG_DFL); return; }
    mprotect(memory + (at - from) / BLOCK * BLOCK, BLOCK, PROT_READ | PROT_WRITE);
}

static void *busy(void *unused)
{
    rank(18, 1); // 49: HIGHEST in a process above normal, as Wine ranks the title's job threads
    for (volatile uint64_t x = 1; !atomic_load_explicit(&stop, memory_order_relaxed);) for (int i = 0; i < 20000; i++) x = x * 6364136223846793005u + 1;
    return unused;
}

static int shorter_first(const void *a, const void *b) { const double x = *(const double *)a, y = *(const double *)b; return (x > y) - (x < y); }

static int faults(const char *how, int threads, double seconds)
{
    pthread_t thread[64];
    atomic_store(&stop, 0);
    for (int i = 0; i < threads; i++) pthread_create(&thread[i], NULL, busy, NULL);
    usleep(100000);
    const uint64_t from = clock_gettime_nsec_np(CLOCK_UPTIME_RAW), end = from + (uint64_t)(seconds * 1e9);
    int n = 0, wrong = 0;
    while (n + BLOCKS <= MOST && clock_gettime_nsec_np(CLOCK_UPTIME_RAW) < end) {
        mprotect(memory, BLOCKS * BLOCK, PROT_READ);
        for (int i = 0; i < BLOCKS; i++) {
            const char value = (char)(n + 1);
            const uint64_t t = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
            *(volatile char *)(memory + i * BLOCK + 64) = value;
            took[n++] = (clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - t) / 1e3;
            wrong += memory[i * BLOCK + 64] != value;
        }
        usleep(1000);
    }
    atomic_store(&stop, 1);
    for (int i = 0; i < threads; i++) pthread_join(thread[i], NULL);
    double all = 0;
    for (int i = 0; i < n; i++) all += took[i];
    qsort(took, (size_t)n, sizeof *took, shorter_first);
    printf("%s, beside %2d busy threads: a fault takes %8.1f us (median %5.1f, one in a hundred over %8.1f, most %8.1f)\n",
           how, threads, all / n, took[n / 2], took[n - 1 - n / 100], took[n - 1]);
    return wrong;
}

int main(void)
{
    const char *const say = getenv("FAULT_SECONDS");
    const double seconds = say && atof(say) > 0 ? atof(say) : 1;
    int threads = (int)sysconf(_SC_NPROCESSORS_ONLN) + 4, wrong = 0;
    if (threads > 64) threads = 64;
    struct sigaction action = { .sa_sigaction = on_fault, .sa_flags = SA_SIGINFO };
    sigaction(SIGBUS, &action, NULL);
    sigaction(SIGSEGV, &action, NULL);
    memory = mmap(NULL, BLOCKS * BLOCK, PROT_READ | PROT_WRITE, MAP_ANON | MAP_PRIVATE, -1, 0);
    for (int i = 0; i < BLOCKS; i++) memory[i * BLOCK] = 1;
    rank(63, 0); // the title's render thread, TIME_CRITICAL
    const int before = fault_thread_rank(0);
    if (!before) { puts("SKIP: no exception thread in this process"); return 0; }
    unsetenv("WINMAC_FAULT_PRIORITY");
    fault_priority();
    setenv("WINMAC_FAULT_PRIORITY", "0", 1);
    fault_priority();
    if (fault_thread_rank(0) != before) { puts("FAIL: the rank changed with the switch off"); return 1; }
    wrong += faults("as macOS ranks it", 0, seconds) + faults("as macOS ranks it", threads, seconds);
    setenv("WINMAC_FAULT_PRIORITY", "1", 1);
    fault_priority();
    if (fault_thread_rank(0) != 63) { printf("FAIL: rank %d with the switch on, not 63\n", fault_thread_rank(0)); return 1; }
    wrong += faults("at the top rank  ", 0, seconds) + faults("at the top rank  ", threads, seconds);
    if (wrong) { printf("FAIL: %d writes were lost\n", wrong); return 1; }
    puts("ok");
    return 0;
}
C
/usr/bin/clang -arch x86_64 -O2 -Wall -Wextra -Wno-missing-field-initializers -I"$ROOT" "$TMP/test.c" -o "$TMP/test"
"$TMP/test"
