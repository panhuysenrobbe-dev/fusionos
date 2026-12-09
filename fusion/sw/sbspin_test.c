// sbspin_test.c — store, then spin: hart 0 stores A = 1 and spins until B is set; hart 1 spins until A is set, then
// stores B = 1. Hart 2 is a watchdog: after 200,000 clocks it reports whether the handshake finished.
// Without store-buffer aging (fx_ooo SBAGE) hart 0's store can stay in its committed-store buffer while its load loop
// owns the cache port, and both cores wait forever. Output: "SBSPIN done=<0|1> clocks=<n>"
#include <stdint.h>
#define SYS  0x10000000UL
#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define R8(a)  (*(volatile uint8_t *)(uintptr_t)(a))
static void putc_(char c) { while (!(R8(SYS + 5) & 0x20)) ; R8(SYS) = c; }
static void puts_(const char *s) { while (*s) putc_(*s++); }
static void putd(uint64_t v) { char b[24]; int n = 0; do b[n++] = '0' + v % 10; while (v /= 10); while (n) putc_(b[--n]); }
static uint64_t cycles(void) { uint64_t c; __asm__ volatile("csrr %0, mcycle" : "=r"(c)); return c; }
struct line { volatile uint64_t v; uint64_t pad[7]; } __attribute__((aligned(64)));
static struct line A, B, go, done, t;
void trap_handler(void) { for (;;) ; }
void hart_main(int hart) {
    if (hart == 0) {
        puts_("\nsbspin_test\n"); go.v = 1;
        uint64_t c0 = cycles(); while (cycles() - c0 < 1000) ;
        uint64_t s = cycles();
        A.v = 1; while (!B.v) ;
        t.v = cycles() - s; done.v = 1; for (;;) ;
    }
    if (hart == 1) { while (!go.v) ; while (!A.v) ; B.v = 1; for (;;) ; }
    if (hart == 2) {
        while (!go.v) ; uint64_t c0 = cycles(); while (cycles() - c0 < 200000 && !done.v) ;
        puts_("SBSPIN done="); putd(done.v); puts_(" clocks="); putd(t.v); puts_("\n"); R32(SYS + 4) = 0; for (;;) ;
    }
    for (;;) __asm__ volatile("wfi");
}
