// smc_test.c — code written through a write-back data cache must reach the instruction cache.
//  1. one core: load a code line (so it sits in the L1D), store an instruction into it twice (the first store is
//     written through and makes the line dirty, the second stays in the cache), fence.i, call it: it must run the
//     second instruction. Repeated with 64 different values / lines.
//  2. two cores: hart 1 writes code the same way into a line hart 0 has executed before, hart 0 runs it after a flag.
//  3. dirty data seen by other masters: hart 1 dirties a buffer (load + 2 stores per doubleword); hart 0 reads it.
// Prints "SMC TEST PASS" / FAIL; exit code = failures.
#include <stdint.h>
#define SYS 0x10000000UL
#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define R8(a)  (*(volatile uint8_t *)(uintptr_t)(a))
static void putc_(char c) { while (!(R8(SYS + 5) & 0x20)) ; R8(SYS) = c; }
static void puts_(const char *s) { while (*s) putc_(*s++); }
static void putd(uint64_t v) { char b[24]; int n = 0; do b[n++] = '0' + v % 10; while (v /= 10); while (n) putc_(b[--n]); }
static int fails;

static uint32_t code[64 * 8] __attribute__((aligned(32)));        // 64 lines of 8 instructions
static volatile uint32_t flag, flag2;
static volatile uint64_t buf[512] __attribute__((aligned(32)));

// addi a0, zero, imm ; ret
static uint32_t li_a0(int imm) { return ((uint32_t)(imm & 0xFFF) << 20) | (10u << 7) | 0x13u; }
#define RET 0x00008067u
typedef int (*fn_t)(void);

static void put2(volatile uint32_t *p, int v) {
    uint32_t t = p[0]; (void)t;                                    // make the line resident in the data cache
    p[0] = li_a0(v + 1000);                                         // written through, line now dirty
    p[0] = li_a0(v);                                                // stays in the data cache
    p[1] = RET;
}

void trap_handler(void) { puts_("unexpected trap\n"); R32(SYS + 4) = 99; for (;;) ; }

void hart_main(int hart) {
    uint32_t nh = R32(SYS + 8);
    if (hart == 1) {
        while (flag != 1) ;
        put2((volatile uint32_t *)&code[8 * 63], 77);
        for (int i = 0; i < 512; i++) { uint64_t t = buf[i]; buf[i] = t + 1; buf[i] = 0x5000 + i; }
        __asm__ volatile("fence rw, rw" ::: "memory");
        flag = 2;
        for (;;) __asm__ volatile("wfi");
    }
    if (hart) for (;;) __asm__ volatile("wfi");
    puts_("\nsmc_test: "); putd(nh); puts_(" harts\n");
    int bad = 0;
    for (int k = 0; k < 64; k++) {
        volatile uint32_t *p = (volatile uint32_t *)&code[8 * k];
        p[0] = li_a0(5); p[1] = RET;                               // old code, executed once
        __asm__ volatile("fence.i" ::: "memory");
        int r0 = ((fn_t)(uintptr_t)p)();
        put2(p, 100 + k);
        __asm__ volatile("fence.i" ::: "memory");
        int r = ((fn_t)(uintptr_t)p)();
        if (r0 != 5 || r != 100 + k) bad++;
    }
    puts_("SMC single-core bad="); putd(bad); puts_("\n"); fails += bad != 0;
    if (nh > 1) {
        volatile uint32_t *p = (volatile uint32_t *)&code[8 * 63];
        p[0] = li_a0(9); p[1] = RET;
        __asm__ volatile("fence.i" ::: "memory");
        int r0 = ((fn_t)(uintptr_t)p)();
        for (int i = 0; i < 512; i++) buf[i] = i;
        __asm__ volatile("fence rw, rw" ::: "memory");
        flag = 1;
        while (flag != 2) ;
        __asm__ volatile("fence.i" ::: "memory");
        int r = ((fn_t)(uintptr_t)p)();
        int db = 0;
        for (int i = 0; i < 512; i++) if (buf[i] != (uint64_t)(0x5000 + i)) db++;
        puts_("SMC cross-core code="); putd(r0 == 9 && r == 77); puts_(" data_bad="); putd(db); puts_("\n");
        fails += !(r0 == 9 && r == 77) + (db != 0);
    }
    puts_(fails ? "SMC TEST FAIL\n" : "SMC TEST PASS\n");
    R32(SYS + 4) = fails;
    for (;;) ;
}
