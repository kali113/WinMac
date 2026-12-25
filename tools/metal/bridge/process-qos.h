#include <mach/mach_error.h>

// WINMAC_METAL_PROCESS_QOS=1 (off unless set): asks macOS for its fastest latency and throughput tiers for the whole
// process, this one only and without root. A process that mostly waits for the GPU can be left at low processor clocks;
// whether the title's is, `powermetrics` tells. Says at start whether macOS took it.
static void process_qos(void)
{
    static int asked;
    const char *e = getenv("WINMAC_METAL_PROCESS_QOS");
    if (asked || !e || strcmp(e, "1")) return;
    asked = 1;
    struct task_qos_policy tiers = { .task_latency_qos_tier = LATENCY_QOS_TIER_0, .task_throughput_qos_tier = THROUGHPUT_QOS_TIER_0 };
    kern_return_t kr = task_policy_set(mach_task_self(), TASK_OVERRIDE_QOS_POLICY, (task_policy_t)&tiers, TASK_QOS_POLICY_COUNT);
    if (kr == KERN_SUCCESS) fprintf(stderr, "winmac_metal: fastest latency and throughput tiers for this process (WINMAC_METAL_PROCESS_QOS)\n");
    else fprintf(stderr, "winmac_metal: WINMAC_METAL_PROCESS_QOS refused: %s (%d)\n", mach_error_string(kr), kr);
}
