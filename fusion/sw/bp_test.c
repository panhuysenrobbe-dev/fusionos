// Branch-predictor microbenchmark: patterned branches gshare should learn.
typedef unsigned u32;
#define REG32(a) (*(volatile u32 *)(a))
#define csrr(csr) ({ u32 __v; __asm__ volatile("csrr %0, " #csr : "=r"(__v)); __v; })
static void putc_(char c) { REG32(0x10000000) = c; }
static void puts_(const char *s) { while (*s) putc_(*s++); }
static void putu(u32 v) { char b[11]; int i = 0; do { b[i++] = '0' + v % 10; v /= 10; } while (v); while (i) putc_(b[--i]); }
void trap_handler(void) {}
static volatile u32 sink;
static void run(const char *name, int which) {
    u32 b0 = csrr(0xB03), m0 = csrr(0xB04), c0 = csrr(mcycle);
    u32 acc = 0;
    for (u32 i = 0; i < 2000; i++) {
        if (which == 0) { for (int j = 0; j < 3; j++) acc += j; }            // short inner loop
        if (which == 1) { if (i & 1) acc += i; else acc ^= i; }             // alternating
        if (which == 2) { if ((i % 3) == 0) acc += 3; if ((i % 4) == 1) acc ^= 5; }  // periodic
        sink = acc;
    }
    u32 b = csrr(0xB03) - b0, m = csrr(0xB04) - m0, c = csrr(mcycle) - c0;
    puts_(name); puts_(": branches "); putu(b); puts_(" mispredicts "); putu(m); puts_(" cycles "); putu(c); putc_('\n');
}
void hart_main(int h) {
    if (h) while (1) ;
    run("inner-loop(3)", 0); run("alternating ", 1); run("periodic3/4 ", 2);
    REG32(0x10000004) = 0;
}
