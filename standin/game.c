// Stands in for the game: named threads that run, yield, wait, and run code without a name.
#include <pthread.h>
#include <sched.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
static pthread_mutex_t m = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t c = PTHREAD_COND_INITIALIZER;
static volatile unsigned long sink;
__attribute__((noinline)) static void busy_code(void) { for (;;) sink++; }
static void *busy(void *p) { (void)p; pthread_setname_np("winmac metal submit"); busy_code(); return 0; }
static void *yields(void *p) { (void)p; pthread_setname_np("title-main"); for (;;) sched_yield(); return 0; }
static void *waits(void *p) { (void)p; pthread_setname_np("winmac pool 1"); pthread_mutex_lock(&m); for (;;) pthread_cond_wait(&c, &m); return 0; }
static void *naps(void *p) { (void)p; pthread_setname_np("xinput poller"); for (;;) usleep(4000); return 0; }
#ifdef __x86_64__
static void *nameless(void *p)
{
    (void)p; pthread_setname_np("made at run time");
    unsigned char *code = mmap(0, 4096, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANON, -1, 0);
    if (code == MAP_FAILED) return 0;
    memcpy(code, "\x48\xff\xc0\xeb\xfb", 5); // inc rax; jmp back
    ((void (*)(void))code)();
    return 0;
}
#endif
int main(void)
{
    void *(*all[])(void *) = { busy, yields, waits, naps,
#ifdef __x86_64__
        nameless,
#endif
    };
    pthread_t t;
    for (unsigned i = 0; i < sizeof all / sizeof *all; i++) pthread_create(&t, 0, all[i], 0);
    for (;;) pause();
}
