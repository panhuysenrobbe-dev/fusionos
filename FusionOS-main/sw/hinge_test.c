// hinge_test.c — foldable hinge: I2C Hall-effect angle sensor -> hinge angle register (0-180 degrees)
//   1. raw I2C: read the sensor's STATUS (magnet detected) and MAGNITUDE; a wrong address must NACK
//   2. calibrate: hinge closed -> HINGE_ZERO = sensor angle (the sensor is mounted at an arbitrary offset)
//   3. sweep the hinge with the board fixture (0 .. 180 .. back), read HINGE_X100 / HINGE_DEG after fresh samples
//   4. "moved" flag, magnet removed -> status shows it
// Every reading is printed as "HINGE set=<0.01 deg> read=<0.01 deg> deg=<whole degrees>"; exit code = failures.
#include <stdint.h>
#define SYS  0x10000000UL
#define I2C  0x10006000UL
#define FIX  0x1F000000UL
#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define R8(a)  (*(volatile uint8_t *)(uintptr_t)(a))
static void putc_(char c) { while (!(R8(SYS + 5) & 0x20)) ; R8(SYS) = c; }
static void puts_(const char *s) { while (*s) putc_(*s++); }
static void putd(uint64_t v) { char b[24]; int n = 0; do b[n++] = '0' + v % 10; while (v /= 10); while (n) putc_(b[--n]); }
static void putx(uint32_t v) { for (int i = 28; i >= 0; i -= 4) putc_("0123456789abcdef"[(v >> i) & 15]); }
static int fails;
static void check(const char *w, uint32_t got, uint32_t want) {
    puts_(got == want ? "  ok   " : "  FAIL "); puts_(w); puts_(" = 0x"); putx(got);
    if (got != want) { puts_(" want 0x"); putx(want); fails++; }
    puts_("\n");
}
static uint32_t xfer(uint32_t dev, uint32_t reg, uint32_t n, int wr, uint32_t wd) {
    R32(I2C + 0x0C) = wd;
    R32(I2C + 0x08) = dev | reg << 8 | n << 16 | (wr ? 1u << 24 : 0);
    while (R32(I2C + 0x04) & 1) ;
    return R32(I2C + 0x04);
}
static void fresh(int n) { uint32_t s0 = R32(I2C + 0x2C); while (R32(I2C + 0x2C) < s0 + n) ; }

void trap_handler(void) { puts_("unexpected trap\n"); R32(SYS + 4) = 99; for (;;) ; }

void hart_main(int hart) {
    if (hart) for (;;) __asm__ volatile("wfi");
    puts_("\nhinge_test: I2C Hall-effect hinge sensor (AS5600-style, 0x36) at 1 MHz\n");
    // 1. raw transfers (the monitor is paused so the bus is ours; it resumes afterwards)
    R32(I2C + 0x00) = 1;                                   // enable, monitor off
    uint32_t st = xfer(0x36, 0x0B, 1, 0, 0);
    check("sensor ACK", st & 4, 0);
    check("sensor STATUS magnet detected (bit5)", R32(I2C + 0x10) & 0x20, 0x20);
    xfer(0x36, 0x1B, 2, 0, 0);
    check("sensor MAGNITUDE", R32(I2C + 0x10), 0x0A00);
    st = xfer(0x37, 0x0B, 1, 0, 0);
    check("wrong address NACKs", st & 4, 4);
    st = xfer(0x36, 0x0B, 1, 0, 0);
    check("bus recovers after NACK", st & 4, 0);
    // 2. calibrate with the hinge closed
    R32(FIX + 0x00) = 0;
    R32(I2C + 0x00) = 3;                                   // monitor on
    fresh(2);
    uint32_t zero = R32(I2C + 0x20);
    puts_("  closed hinge: sensor angle "); putd(zero); puts_(" (mounting offset)\n");
    check("sensor angle at closed = mounting offset", zero, R32(FIX + 0x08));
    R32(I2C + 0x18) = zero;
    fresh(2);
    check("closed hinge reads 0.00 degrees", R32(I2C + 0x24), 0);
    R32(I2C + 0x04) = 1 << 6;                              // clear "moved"
    // 3. sweep
    // 18100 = over-opened by 1 degree (reads 180), 35990 = 0.1 degree past closed (reads 0)
#ifdef QUICK
    static const uint16_t ang[] = {0, 9000, 18100, 35990, 4321};
#else
    static const uint16_t ang[] = {0, 1500, 3000, 4500, 6000, 9000, 11250, 13500, 15000, 17000, 18000, 18100, 12345, 9000,
                                   4321, 35990, 0};
#endif
    for (unsigned i = 0; i < sizeof ang / sizeof ang[0]; i++) {
        R32(FIX + 0x00) = ang[i];
        fresh(2);
        uint32_t x = R32(I2C + 0x24), d = R32(I2C + 0x28);
        int want = ang[i] > 18000 ? (ang[i] > 27000 ? 0 : 18000) : ang[i];
        int err = (int)x - want;
        puts_("HINGE set="); putd(ang[i]); puts_(" read="); putd(x); puts_(" deg="); putd(d); puts_("\n");
        if (err < -9 || err > 9) { puts_("  FAIL angle off by more than 0.09 degree\n"); fails++; }
        int dr = (int)d - (int)((x + 50) / 100);
        if (dr) { puts_("  FAIL whole degrees\n"); fails++; }
    }
    check("moved flag set by the sweep", (R32(I2C + 0x04) >> 6) & 1, 1);
    // 4. magnet removed
    R32(FIX + 0x04) = 0;
    fresh(2);
    check("magnet missing shows in status", (R32(I2C + 0x04) >> 5) & 1, 0);
    R32(FIX + 0x04) = 1;
    fresh(2);
    check("magnet back", (R32(I2C + 0x04) >> 5) & 1, 1);
    check("sensor answered every poll", (R32(I2C + 0x04) >> 3) & 1, 0);
    puts_("  samples taken: "); putd(R32(I2C + 0x2C)); puts_("\n");
    puts_(fails ? "HINGE TEST FAIL\n" : "HINGE TEST PASS\n");
    R32(SYS + 4) = fails;
    for (;;) ;
}
