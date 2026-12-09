// m4_selftest.c — stand-in for the fusionOS M4 binary: checks the phone-class platform and draws one frame.
//   console banner (SYS 0x1000_0000, polled like a 16550), RAM size, the top of 512 MB RAM,
//   display registers, a 1080x2340 ARGB8888 frame at 0x4000_0000 drawn with 64/32/8-bit stores and
//   read-modify-write blending, one tile moved by the DMA engine, a vsync wait, then power-off.
// Exit code = number of failed checks (0 = pass).
#include <stdint.h>

#define SYS    0x10000000UL
#define DMA    0x10001000UL
#define DISP   0x10004000UL
#define FB     0x40000000UL
#define R32(a) (*(volatile uint32_t *)(a))
#define R8(a)  (*(volatile uint8_t *)(a))

static void putc_(char c) { while (!(R8(SYS + 5) & 0x20)) ; R8(SYS) = c; }   // 16550 style: wait THRE, write THR
static void puts_(const char *s) { while (*s) putc_(*s++); }
static void putx(uint64_t v) { for (int i = 60; i >= 0; i -= 4) putc_("0123456789abcdef"[(v >> i) & 15]); }
static void putd(uint64_t v) { char b[24]; int n = 0; do b[n++] = '0' + v % 10; while (v /= 10); while (n) putc_(b[--n]); }
static uint64_t cycles(void) { uint64_t c; __asm__ volatile("csrr %0, mcycle" : "=r"(c)); return c; }

static int fails;
static void check(const char *what, uint64_t got, uint64_t want) {
    puts_(got == want ? "  ok   " : "  FAIL "); puts_(what); puts_(" = 0x"); putx(got);
    if (got != want) { puts_(" (want 0x"); putx(want); puts_(")"); fails++; }
    puts_("\n");
}

static uint32_t W, H, STRIDE;
static inline volatile uint32_t *px(uint32_t x, uint32_t y) { return (volatile uint32_t *)(FB + y * STRIDE + x * 4); }
static inline uint32_t argb(uint32_t a, uint32_t r, uint32_t g, uint32_t b) { return a << 24 | r << 16 | g << 8 | b; }
// out = dst + (src - dst) * alpha / 256, per channel; result opaque
static inline uint32_t blend(uint32_t d, uint32_t s, uint32_t al) {
    uint32_t o = 0xFF000000u;
    for (int sh = 0; sh < 24; sh += 8) {
        int dc = (d >> sh) & 255, sc = (s >> sh) & 255;
        o |= (uint32_t)(dc + (((sc - dc) * (int)al) >> 8)) << sh;
    }
    return o;
}
static int in_rrect(int x, int y, int x0, int y0, int x1, int y1, int r) {
    if (x < x0 || x >= x1 || y < y0 || y >= y1) return 0;
    int cx = x < x0 + r ? x0 + r : x >= x1 - r ? x1 - r - 1 : x;
    int cy = y < y0 + r ? y0 + r : y >= y1 - r ? y1 - r - 1 : y;
    return (x - cx) * (x - cx) + (y - cy) * (y - cy) <= r * r;
}

static uint32_t tile[128 * 128];                           // in RAM, moved into the frame by the DMA engine

void trap_handler(void) { puts_("unexpected trap\n"); R32(SYS + 4) = 99; for (;;) ; }

void hart_main(int hart) {
    if (hart != 0) for (;;) __asm__ volatile("wfi");     // other harts park
    uint64_t t0 = cycles();
    puts_("\nFusion M4 platform self-test (stand-in for fusionOS)\n");
    uint32_t ram = R32(SYS + 0x1C);
    puts_("  harts "); putd(R32(SYS + 8)); puts_(", RAM "); putd(ram >> 20); puts_(" MB\n");
    check("RAM size (bytes)", ram, 512u << 20);
    if (ram == 512u << 20) {                               // the last doubleword of RAM and one in the second 256 MB
        *(volatile uint64_t *)0x9FFFFFF8UL = 0x0123456789ABCDEFULL;
        *(volatile uint64_t *)0x90000000UL = 0xFEEDFACECAFEF00DULL;
        check("RAM @0x9FFF_FFF8", *(volatile uint64_t *)0x9FFFFFF8UL, 0x0123456789ABCDEFULL);
        check("RAM @0x9000_0000", *(volatile uint64_t *)0x90000000UL, 0xFEEDFACECAFEF00DULL);
        check("RAM @0x8000_0000 intact", *(volatile uint32_t *)0x80000000UL != 0, 1);
    }
    W = R32(DISP + 0x0C); H = R32(DISP + 0x10); STRIDE = R32(DISP + 0x14);
    check("display width", W, 1080);
    check("display height", H, 2340);
    check("display stride", STRIDE, 1080 * 4);
    check("display format 'AR24'", R32(DISP + 0x18), 0x34325241);
    check("display base", R32(DISP + 0x08), FB);
    check("display enabled", R32(DISP + 0x00) & 1, 1);

    // 1. background: vertical gradient, two pixels per 64-bit store
    for (uint32_t y = 0; y < H; y++) {
        uint32_t c = argb(255, 18 + y * 70 / H, 30 + y * 110 / H, 90 + y * 140 / H);
        volatile uint64_t *row = (volatile uint64_t *)(FB + y * STRIDE);
        uint64_t two = (uint64_t)c << 32 | c;
        for (uint32_t x = 0; x < W / 2; x++) row[x] = two;
    }
    // 2. status bar, 32-bit stores
    for (uint32_t y = 0; y < 96; y++) for (uint32_t x = 0; x < W; x++) *px(x, y) = argb(255, 10, 12, 20);
    // 3. accent circle, blended (reads the frame back)
    for (int y = 900; y < 1300; y++) for (int x = 340; x < 740; x++)
        if ((x - 540) * (x - 540) + (y - 1100) * (y - 1100) <= 190 * 190) *px(x, y) = blend(*px(x, y), argb(255, 255, 140, 40), 200);
    // 4. glass panel: rounded rectangle, white at 35%, a brighter 3-pixel rim
    for (int y = 700; y < 1500; y++) for (int x = 90; x < 990; x++) {
        if (!in_rrect(x, y, 90, 700, 990, 1500, 64)) continue;
        int rim = !in_rrect(x, y, 93, 703, 987, 1497, 61);
        *px(x, y) = blend(*px(x, y), 0xFFFFFFFFu, rim ? 150 : 90);
    }
    // 5. a 16x16 marker written byte by byte (B, G, R, A)
    for (uint32_t y = 40; y < 56; y++) for (uint32_t x = 1032; x < 1048; x++) {
        volatile uint8_t *p = (volatile uint8_t *)px(x, y);
        p[0] = 0x30; p[1] = 0xD0; p[2] = 0x40; p[3] = 0xFF;
    }
    // 6. tile built in RAM, copied into the frame by the DMA engine, one row per transfer
    for (int y = 0; y < 128; y++) for (int x = 0; x < 128; x++)
        tile[y * 128 + x] = ((x >> 4) ^ (y >> 4)) & 1 ? argb(255, 240, 240, 250) : argb(255, 2 * x, 60, 2 * y);
    __asm__ volatile("fence" ::: "memory");
    for (int y = 0; y < 128; y++) {
        R32(DMA + 0) = (uint32_t)(uintptr_t)&tile[y * 128];
        R32(DMA + 4) = (uint32_t)(uintptr_t)px(476, 1800 + y);
        R32(DMA + 8) = 128 * 4;
        R32(DMA + 12) = 1;
        while (R32(DMA + 0x10) & 1) ;
    }
    check("DMA tile pixel (0,0)", *px(476, 1800), tile[0]);
    check("DMA tile pixel (127,127)", *px(476 + 127, 1800 + 127), tile[127 * 128 + 127]);
    check("byte-store marker", *px(1040, 48), 0xFF40D030);
    uint64_t t1 = cycles();
    puts_("  frame drawn in "); putd(t1 - t0); puts_(" cycles\n");

    // 7. wait for the next vsync (the frame counter moves once per 16.67 ms at 1 GHz)
    uint32_t f0 = R32(DISP + 0x1C);
    while (R32(DISP + 0x1C) == f0) ;
    uint64_t t2 = cycles();
    puts_("  vsync after "); putd(t2 - t1); puts_(" cycles, frames scanned "); putd(R32(DISP + 0x1C));
    puts_(", underruns "); putd(R32(DISP + 0x2C)); puts_("\n");
    check("display underruns", R32(DISP + 0x2C), 0);
    puts_(fails ? "M4 SELFTEST FAIL\n" : "M4 SELFTEST PASS\n");
    R32(SYS + 4) = fails;
    for (;;) ;
}
