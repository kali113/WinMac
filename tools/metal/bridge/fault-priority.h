// `WINMAC_FAULT_PRIORITY=1`: the thread that every page fault of the process goes through runs ahead of the title's.
//
// Under Rosetta a fault does not go straight to the thread that made it. macOS hands it to a thread of Apple's runtime,
// com.apple.rosetta.exceptionserver, which works out the x86 state and only then lets the signal through that Wine's
// handler answers. There is one such thread, and macOS runs it at its ordinary rank, 31. Wine ranks the title's threads
// by their Windows priorities: in a process above normal (WINMAC_PROCESS_PRIORITY) NORMAL is 40 and the title's 13 job
// threads, which ask for HIGHEST, are 49. So while enough of those run to fill the cores, a thread that writes to a page
// WinMac guards (crates/winmac-gpu/src/watch.rs) can wait until one of them gives its core up: beside 14 busy threads on
// a MacBook Air M5 one write in a hundred took 35 to 54 ms, and the worst 0.2 to 0.3 s.
//
// At 63 the thread runs at once: the highest rank that is not real-time, a fixed one, as Wine's server gives the thread
// that carries its messages. It sleeps between faults and needs a few microseconds for each, so it takes nothing from
// the others. tools/macos/tests/fault-priority.sh shows both, without the title.
// Included by tools/macos/metal-bridge.sh and by that test.
#include <mach/mach.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// The rank of that thread, and with `raise` the one it had before; 0 without such a thread (no Rosetta).
static int fault_thread_rank(int raise)
{
    thread_act_array_t list = NULL;
    mach_msg_type_number_t n = 0;
    int rank = 0;
    if (task_threads(mach_task_self(), &list, &n) != KERN_SUCCESS) return 0;
    for (mach_msg_type_number_t i = 0; i < n; i++) {
        thread_extended_info_data_t who;
        mach_msg_type_number_t size = THREAD_EXTENDED_INFO_COUNT;
        if (thread_info(list[i], THREAD_EXTENDED_INFO, (thread_info_t)&who, &size) == KERN_SUCCESS
            && !strncmp(who.pth_name, "com.apple.rosetta.exceptionserver", sizeof who.pth_name)) {
            rank = who.pth_priority;
            if (raise) {
                thread_extended_policy_data_t fixed = { .timeshare = 0 };
                thread_precedence_policy_data_t ahead = { .importance = 63 }; // macOS stops at 63
                thread_policy_set(list[i], THREAD_EXTENDED_POLICY, (thread_policy_t)&fixed, THREAD_EXTENDED_POLICY_COUNT);
                thread_policy_set(list[i], THREAD_PRECEDENCE_POLICY, (thread_policy_t)&ahead, THREAD_PRECEDENCE_POLICY_COUNT);
            }
        }
        mach_port_deallocate(mach_task_self(), list[i]);
    }
    vm_deallocate(mach_task_self(), (vm_address_t)list, n * sizeof *list);
    return rank;
}

static void fault_priority(void)
{
    const char *on = getenv("WINMAC_FAULT_PRIORITY");
    if (!on || strcmp(on, "1")) return;
    const int was = fault_thread_rank(1);
    if (was)
        fprintf(stderr, "winmac_metal: Rosetta's exception thread runs ahead of the title's threads, rank %d instead of %d (WINMAC_FAULT_PRIORITY)\n",
                fault_thread_rank(0), was);
}
