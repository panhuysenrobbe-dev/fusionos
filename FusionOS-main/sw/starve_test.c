// starve_test.c — reproducer for a liveness weakness found while writing therm_test.c (both chips, L1 data cache):
// a load miss to a line that another core writes every few clocks never completes, because every write on the
// crossbar cancels the fill in progress (fx_l1d: "a write to the line being filled cancels that fill") and the load
// is retried from the start. Hart 1 stores to line A in a tight loop; hart 0 loads line A once; hart 2 is a watchdog:
// after 200,000 clocks it stops hart 1 and reports whether hart 0's load had finished before that.
// Output: "STARVE loaded_before_stop=<0|1> load_clocks=<n>"
#include <stdint.h>
#define SYS  0x10000000UL
#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define R8(a)  (*(volatile uint8_t *)(uintptr_t)(a))
static void putc_(char c) { while (!(R8(SYS + 5) & 0x20)) ; R8(SYS) = c; }
static void puts_(const char *s) { while (*s) putc_(*s++); }
static void putd(uint64_t v) { char b[24]; int n = 0; do b[n++] = '0' + v % 10; while (v /= 10); while (n) putc_(b[--n]); }
static uint64_t cycles(void) { uint64_t c; __asm__ volatile("csrr %0, mcycle" : "=r"(c)); return c; }

struct line { volatile uint64_t v; uint64_t pad[7]; } __attribute__((aligned(64)));
static struct line A, flags[4];                 // flags[0] go, [1] stop, [2] loaded, [3] t0
void trap_handler(void) { for (;;) ; }

void hart_main(int hart) {
    if (hart == 1) { while (!flags[0].v) ; uint64_t n = 0; while (!flags[1].v) A.v = ++n; for (;;) ; }
    if (hart == 2) {
        while (!flags[0].v) ;
        uint64_t c0 = cycles(); while (cycles() - c0 < 200000) ;
        uint64_t before = flags[2].v;
        flags[1].v = 1;
        while (!flags[2].v) ;
        puts_("STARVE loaded_before_stop="); putd(before); puts_(" load_clocks="); putd(flags[3].v); puts_("\n");
        R32(SYS + 4) = 0; for (;;) ;
    }
    if (hart == 0) {
        puts_("\nstarve_test\n");
        flags[0].v = 1;
        uint64_t c0 = cycles(); while (cycles() - c0 < 2000) ;   // let hart 1 start writing
        uint64_t t = cycles();
        uint64_t v = A.v;                                        // the load under test
        flags[3].v = cycles() - t; flags[2].v = 1 + (v & 0);
        for (;;) ;
    }
    for (;;) __asm__ volatile("wfi");
}
