// pmu_test.c — power management: all cores busy, then 9 cores asleep in WFI (clock on), then the same 9 clock-gated
// by the PMU; average power of each phase from the PMU's energy account; finally wake all 9 with software IPIs.
// Prints "PMU phase=<name> mw=<average mW> gated=<mask>" and per-core state counters; exit code = failures.
#include <stdint.h>
#define SYS   0x10000000UL
#define CLINT 0x02000000UL
#define PMU   0x10007000UL
#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define R8(a)  (*(volatile uint8_t *)(uintptr_t)(a))
static void putc_(char c) { while (!(R8(SYS + 5) & 0x20)) ; R8(SYS) = c; }
static void puts_(const char *s) { while (*s) putc_(*s++); }
static void putd(uint64_t v) { char b[24]; int n = 0; do b[n++] = '0' + v % 10; while (v /= 10); while (n) putc_(b[--n]); }
static void putx(uint32_t v) { for (int i = 28; i >= 0; i -= 4) putc_("0123456789abcdef"[(v >> i) & 15]); }
static uint64_t cycles(void) { uint64_t c; __asm__ volatile("csrr %0, mcycle" : "=r"(c)); return c; }
static int fails;
static void check(const char *w, uint32_t got, uint32_t want) {
    puts_(got == want ? "  ok   " : "  FAIL "); puts_(w); puts_(" = 0x"); putx(got);
    if (got != want) { puts_(" want 0x"); putx(want); fails++; }
    puts_("\n");
}
static uint64_t energy(void) { uint32_t lo = R32(PMU + 0x10); return (uint64_t)R32(PMU + 0x14) << 32 | lo; }

volatile uint32_t phase;            // 0 wait, 1 run busy, 2 sleep in WFI, 3 done
volatile uint32_t alive[16], woke[16];
volatile uint64_t work[16];

static uint32_t measure(const char *name, uint64_t window) {
    uint64_t e0 = energy(), c0 = cycles();
    while (cycles() - c0 < window) ;
    uint64_t e1 = energy(), c1 = cycles();
    uint32_t mw = (uint32_t)((e1 - e0) / (c1 - c0));          // pJ per clock = mW at 1 GHz
    puts_("PMU phase="); puts_(name); puts_(" mw="); putd(mw); puts_(" gated=0x"); putx(R32(PMU + 0x04));
    puts_(" wfi=0x"); putx(R32(PMU + 0x08)); puts_(" off=0x"); putx(R32(PMU + 0x80)); puts_(" npu_mw="); putd(R32(PMU + 0xB4));
    puts_("\n");
    return mw;
}

void trap_handler(void) { puts_("unexpected trap\n"); R32(SYS + 4) = 99; for (;;) ; }

void hart_main(int hart) {
    uint32_t n = R32(PMU + 0x0C);
    if (hart) {
        __asm__ volatile("csrs mie, %0" :: "r"(8));         // machine software interrupt can end WFI (MIE stays 0: no trap)
        alive[hart] = 1;
        for (;;) {
            uint32_t p = phase;
            if (p == 1) { uint64_t x = work[hart]; for (int i = 0; i < 64; i++) x = x * 6364136223846793005ull + 1442695040888963407ull; work[hart] = x; }
            else if (p == 2) {
                __asm__ volatile("wfi");
                if (R32(CLINT + 4 * hart)) { R32(CLINT + 4 * hart) = 0; woke[hart]++; }
            } else if (p == 3) for (;;) __asm__ volatile("wfi");
        }
    }
    puts_("\npmu_test: "); putd(n); puts_(" cores\n");
    if (R32(PMU + 0x78)) {                                   // X1: let the idle NPU memory reach self-refresh first
        uint64_t c1 = cycles(); while (!R32(PMU + 0xB8) && cycles() - c1 < 100000) ;
    }
    for (uint32_t h = 1; h < n; h++) while (!alive[h]) ;
    uint32_t all = (1u << n) - 2;                            // cores 1..n-1
    const uint64_t W = 100000;                               // 100 us windows
    phase = 1;
    uint32_t p_busy = measure("all_busy", W);
    check("nothing gated while busy", R32(PMU + 0x04), 0);
    // sleep with the clock on (gating off for them)
    R32(PMU + 0x00) = 1;
    phase = 2;
    uint64_t c0 = cycles(); while ((R32(PMU + 0x08) & all) != all && cycles() - c0 < 200000) ;
    check("9 cores in WFI", R32(PMU + 0x08) & all, all);
    uint32_t p_wfi = measure("9_in_wfi_clock_on", W);
    check("none gated with gating off", R32(PMU + 0x04), 0);
    // let the PMU stop their clocks (power gating held off for this phase)
    R32(PMU + 0x7C) = 0;
    R32(PMU + 0x00) = (1u << n) - 1;
    c0 = cycles(); while ((R32(PMU + 0x04) & all) != all && cycles() - c0 < 200000) ;
    check("9 cores clock-gated", R32(PMU + 0x04), all);
    uint32_t p_gated = measure("9_clock_gated", W);
    check("none switched off with power gating off", R32(PMU + 0x80), 0);
    // power gating: after PG_IDLE clocks clock-gated they are switched off
    R32(PMU + 0x7C) = (1u << n) - 1;
    c0 = cycles(); while ((R32(PMU + 0x80) & all) != all && cycles() - c0 < 200000) ;
    check("9 cores switched off", R32(PMU + 0x80), all);
    uint32_t p_off = measure("9_power_off", W);
    // per-core accounting
    for (uint32_t h = 0; h < n; h++) {
        R32(PMU + 0x1C) = h;
        puts_("PMU core="); putd(h); puts_(" run="); putd(R32(PMU + 0x20)); puts_(" wfi="); putd(R32(PMU + 0x24));
        puts_(" gated="); putd(R32(PMU + 0x28)); puts_(" mw_run="); putd(R32(PMU + 0x2C)); puts_(" mw_wfi="); putd(R32(PMU + 0x30));
        puts_(" mw_gated="); putd(R32(PMU + 0x34)); puts_(" off="); putd(R32(PMU + 0x84)); puts_(" mw_off="); putd(R32(PMU + 0x88));
        puts_("\n");
    }
    // wake everyone with a software interrupt
    phase = 3;
    for (uint32_t h = 1; h < n; h++) R32(CLINT + 4 * h) = 1;
    c0 = cycles();
    uint32_t ok = 0;
    while (cycles() - c0 < 200000) { ok = 0; for (uint32_t h = 1; h < n; h++) ok += woke[h] > 0; if (ok == n - 1) break; }
    uint64_t wake = cycles() - c0;
    check("all 9 woke up", ok, n - 1);
    puts_("PMU wake_from_off_cyc="); putd(wake); puts_(" pg_wake="); putd(R32(PMU + 0x94)); puts_(" pg_events="); putd(R32(PMU + 0x8C)); puts_("\n");
    if (wake < R32(PMU + 0x94)) { puts_("  FAIL woke faster than the power-up time\n"); fails++; }
    puts_("PMU drop_gated_vs_busy_mw="); putd(p_busy - p_gated); puts_(" drop_gated_vs_wfi_mw="); putd(p_wfi - p_gated);
    puts_(" gate_events="); putd(R32(PMU + 0x3C)); puts_("\n");
    puts_("PMU drop_off_vs_gated_mw="); putd(p_gated - p_off); puts_("\n");
    if (!(p_off < p_gated && p_gated < p_wfi && p_wfi < p_busy)) { puts_("  FAIL power not decreasing\n"); fails++; }
    puts_(fails ? "PMU TEST FAIL\n" : "PMU TEST PASS\n");
    R32(SYS + 4) = fails;
    for (;;) ;
}
