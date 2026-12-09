// therm_test.c — X1 sustained load under thermal limits: every core runs integer work, the NPU runs back-to-back
// 1024 x 4096 INT8 GEMVs (a Llama K/V projection), for 10 minutes of phone time (1.5 ms of chip time at the model's tscale of 400000).
// The PMU throttles with DVFS when the die passes 95 C or the skin passes 45 C (fx_therm_model gives the sensors).
// Hart 0 prints a trace every 50 us of chip time (= 20 s of phone time):
//   THERM t_us=<chip time> tj=<die mC> ts=<skin mC> lvl=<CPU DVFS level 0-7> mw=<power> work=<core work units> npu=<GEMVs>
//         nlv=<NPU DVFS level>
// and at the end THERMEND with totals. -DNOTHROT switches the throttle off (to show why it is needed);
// -DPOLICY=1 slows the NPU domain first (CPU priority), 0 (default) keeps both domains at the same level.
#include <stdint.h>
#define SYS  0x10000000UL
#define PMU  0x10007000UL
#define NPX  0x10005000UL
#define NMEM 0x60000000UL
#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define R8(a)  (*(volatile uint8_t *)(uintptr_t)(a))
static void putc_(char c) { while (!(R8(SYS + 5) & 0x20)) ; R8(SYS) = c; }
static void puts_(const char *s) { while (*s) putc_(*s++); }
static void putd(uint64_t v) { char b[24]; int n = 0; do b[n++] = '0' + v % 10; while (v /= 10); while (n) putc_(b[--n]); }

#ifndef T_END_US
#define T_END_US 1500            // chip time; x tscale (400000) = 600 s of phone time
#endif
#define T_STEP_US 50

struct slot { volatile uint64_t work; volatile uint64_t x; uint64_t pad[6]; };   // x keeps the work alive
static struct slot work[16];
static volatile uint32_t stop;

static uint64_t time_ns(void) { uint32_t lo = R32(PMU + 0x5C); return (uint64_t)R32(PMU + 0x60) << 32 | lo; }
static uint64_t energy(void) { uint32_t lo = R32(PMU + 0x10); return (uint64_t)R32(PMU + 0x14) << 32 | lo; }
static void npu_start(void) {
    R32(NPX + 0x08) = NMEM; R32(NPX + 0x0C) = 4096; R32(NPX + 0x10) = NMEM + 0x3C00000; R32(NPX + 0x14) = NMEM + 0x3E00000;
    R32(NPX + 0x1C) = 1024; R32(NPX + 0x20) = 4096; R32(NPX + 0x24) = 0; R32(NPX + 0x00) = 1;
}
static uint64_t crunch(uint64_t x) { for (int i = 0; i < 256; i++) x = x * 6364136223846793005ull + 1442695040888963407ull; return x; }

void trap_handler(void) { puts_("unexpected trap\n"); R32(SYS + 4) = 99; for (;;) ; }

void hart_main(int hart) {
    if (hart) {
        uint64_t x = hart, n = 0;
        while (!stop) { x = crunch(x); work[hart].x = x; work[hart].work = ++n; }
        for (;;) __asm__ volatile("wfi");
    }
    uint32_t nh = R32(PMU + 0x0C);
#ifdef NOTHROT
    R32(PMU + 0x58) = 0;
#endif
#ifdef POLICY
    R32(PMU + 0x98) = POLICY;
#endif
    puts_("\ntherm_test: "); putd(nh); puts_(" cores, throttle "); puts_(R32(PMU + 0x58) ? "on" : "off");
    puts_(", NPU model power "); putd(R32(PMU + 0x78)); puts_(" mW\n");
    uint64_t x = 0, n0 = 0, gemv = 0, next = T_STEP_US * 1000ull, tjmax = 0, tsmax = 0;
    npu_start();
    for (;;) {
        x = crunch(x); work[0].x = x; work[0].work = ++n0;
        if (!(R32(NPX + 0x04) & 1)) { gemv++; npu_start(); }
        uint64_t t = time_ns();
        if (t >= next) {
            uint64_t w = 0;
            for (uint32_t h = 0; h < nh; h++) w += work[h].work;
            uint32_t tj = R32(PMU + 0x40), ts = R32(PMU + 0x44);
            if (tj > tjmax) tjmax = tj; if (ts > tsmax) tsmax = ts;
            puts_("THERM t_us="); putd(t / 1000); puts_(" tj="); putd(tj); puts_(" ts="); putd(ts);
            uint32_t lv = R32(PMU + 0x54);
            puts_(" lvl="); putd(lv & 7); puts_(" mw="); putd(R32(PMU + 0x18)); puts_(" work="); putd(w);
            puts_(" npu="); putd(gemv); puts_(" nlv="); putd((lv >> 4) & 7); puts_("\n");
            next += T_STEP_US * 1000ull;
            if (t >= T_END_US * 1000ull) break;
        }
    }
    stop = 1;
    uint64_t w = 0;
    for (uint32_t h = 0; h < nh; h++) w += work[h].work;
    uint64_t t = time_ns(), e = energy();
    puts_("THERMEND t_ns="); putd(t); puts_(" energy_pj="); putd(e); puts_(" work="); putd(w); puts_(" npu="); putd(gemv);
    puts_(" tjmax="); putd(tjmax); puts_(" tsmax="); putd(tsmax);
    puts_(" lvl0="); putd(R32(PMU + 0x64)); puts_(" lvl1="); putd(R32(PMU + 0x68)); puts_(" lvl2="); putd(R32(PMU + 0x6C));
    puts_(" lvl3="); putd(R32(PMU + 0x70)); puts_(" changes="); putd(R32(PMU + 0x74));
    puts_(" nl0="); putd(R32(PMU + 0xA4)); puts_(" nl1="); putd(R32(PMU + 0xA8)); puts_(" nl2="); putd(R32(PMU + 0xAC));
    puts_(" nl3="); putd(R32(PMU + 0xB0)); puts_(" policy="); putd(R32(PMU + 0x98)); puts_("\n");
    R32(SYS + 4) = 0;
    for (;;) ;
}
