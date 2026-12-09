// disp_test.c — directed test of the display path, quick enough for every build (reads the panel size from the
// display controller, so it runs on the 64x48 test display as well as on the 1080x2340 phone display).
//   1. SYS: RAM size, 16550-style LSR, byte store to the power-off register is ignored
//   2. RAM above 256 MB (512 MB builds)
//   3. display memory: frame A written with 8/4/2/1-byte stores, read back through the cache
//   4. DMA engine copies a line from RAM into display memory
//   5. scan-out: two frames of A (the testbench prints a hash per frame; tools/disp_check.py compares)
//   6. tear-free page flip: frame B is drawn, BASE is written in the middle of a frame; the frame in progress
//      must stay A, the next one must be B
// Exit code = failed checks.
#include <stdint.h>
#define SYS    0x10000000UL
#define DMA    0x10001000UL
#define DISP   0x10004000UL
#define FB     0x40000000UL
#define R32(a) (*(volatile uint32_t *)(a))
#define R8(a)  (*(volatile uint8_t *)(a))

static void putc_(char c) { while (!(R8(SYS + 5) & 0x20)) ; R8(SYS) = c; }
static void puts_(const char *s) { while (*s) putc_(*s++); }
static void putx(uint32_t v) { for (int i = 28; i >= 0; i -= 4) putc_("0123456789abcdef"[(v >> i) & 15]); }
static int fails;
static void check(const char *w, uint32_t got, uint32_t want) {
    if (got != want) { puts_("FAIL "); puts_(w); puts_(" got "); putx(got); puts_(" want "); putx(want); puts_("\n"); fails++; }
}
static uint32_t pa(uint32_t x, uint32_t y) { return 0xFF000000u | ((x * 7 + y * 13) & 255) << 16 | ((x ^ y) & 255) << 8 | ((x * y) & 255); }
static uint32_t pb(uint32_t x, uint32_t y) { return 0x80000000u | ((x + 3 * y) & 255) << 16 | ((200 - x) & 255) << 8 | ((y * 5) & 255); }
static uint32_t line[4096];
static int vbl_bad;
// FRAME moves when the last visible line has been sent, so right after it the display must be in vertical blanking
// with the vblank-pending flag set (cleared here by writing 1)
static void wait_frame(void) {
    uint32_t f = R32(DISP + 0x1C); while (R32(DISP + 0x1C) == f) ;
    uint32_t st = R32(DISP + 0x04);
    vbl_bad += (st & 3) != 3;
    R32(DISP + 0x04) = 2;
    vbl_bad += (R32(DISP + 0x04) & 2) != 0;
}

void trap_handler(void) { puts_("unexpected trap\n"); R32(SYS + 4) = 99; for (;;) ; }

void hart_main(int hart) {
    if (hart) for (;;) ;
    uint32_t W = R32(DISP + 0x0C), H = R32(DISP + 0x10), S = R32(DISP + 0x14), ram = R32(SYS + 0x1C);
    puts_("disp_test: "); putx(W); puts_(" x "); putx(H); puts_("\n");
    check("format", R32(DISP + 0x18), 0x34325241);
    check("stride", S, W * 4);
    check("base", R32(DISP + 0x08), FB);
    check("lsr", R8(SYS + 5), 0x60);
    R8(SYS + 4) = 0x0B;                                   // a 16550 driver writing MCR: must not power off
    R8(SYS + 1) = 0; R8(SYS + 3) = 0x03; R8(SYS + 2) = 0xC7;
    if (ram == 512u << 20) {
        *(volatile uint64_t *)0x9FFFFFF8UL = 0x1122334455667788ULL;
        *(volatile uint32_t *)0x90000004UL = 0xA5A5F00Du;
        check("ram top lo", *(volatile uint32_t *)0x9FFFFFF8UL, 0x55667788);
        check("ram top hi", *(volatile uint32_t *)0x9FFFFFFCUL, 0x11223344);
        check("ram 256M+", *(volatile uint32_t *)0x90000004UL, 0xA5A5F00D);
    }
    // frame A with every store size: rows by (y & 3): 0 = 8-byte, 1 = 4-byte, 2 = 2-byte, 3 = 1-byte
    for (uint32_t y = 0; y < H; y++) {
        uintptr_t r = FB + y * S;
        for (uint32_t x = 0; x < W; x += 2) {
            uint32_t a = pa(x, y), b = pa(x + 1, y);
            switch (y & 3) {
            case 0: *(volatile uint64_t *)(r + 4 * x) = (uint64_t)b << 32 | a; break;
            case 1: *(volatile uint32_t *)(r + 4 * x) = a; *(volatile uint32_t *)(r + 4 * x + 4) = b; break;
            case 2: for (int k = 0; k < 2; k++) { uint32_t v = k ? b : a;
                        *(volatile uint16_t *)(r + 4 * (x + k)) = v; *(volatile uint16_t *)(r + 4 * (x + k) + 2) = v >> 16; } break;
            default: for (int k = 0; k < 8; k++) *(volatile uint8_t *)(r + 4 * x + k) = (k < 4 ? a : b) >> (8 * (k & 3));
            }
        }
    }
    // the last line again through the DMA engine, from RAM
    // first put other values in that line and read them, so the line sits in this core's data cache: the DMA's
    // writes must invalidate it (crossbar snoop), or the readback below sees stale pixels
    uint32_t junk = 0;
    for (uint32_t x = 0; x < W; x++) *(volatile uint32_t *)(FB + (H - 1) * S + 4 * x) = ~pa(x, H - 1);
    for (uint32_t x = 0; x < W; x++) junk += *(volatile uint32_t *)(FB + (H - 1) * S + 4 * x);
    check("cached line", junk != 0, 1);
    for (uint32_t x = 0; x < W; x++) line[x] = pa(x, H - 1);
    __asm__ volatile("fence" ::: "memory");
    R32(DMA + 0) = (uint32_t)(uintptr_t)line; R32(DMA + 4) = FB + (H - 1) * S; R32(DMA + 8) = W * 4; R32(DMA + 12) = 1;
    while (R32(DMA + 0x10) & 1) ;
    uint32_t bad = 0;                                       // read back (through the data cache)
    for (uint32_t y = 0; y < H; y++) for (uint32_t x = 0; x < W; x++)
        bad += *(volatile uint32_t *)(FB + y * S + 4 * x) != pa(x, y);
    check("frame A readback errors", bad, 0);
    puts_("frame A ready\n");
    wait_frame(); wait_frame(); wait_frame();               // at least two complete frames of A
    // frame B in the second buffer, then flip in the middle of a frame
    uintptr_t fb2 = FB + ((H * S + 4095) & ~4095u);
    for (uint32_t y = 0; y < H; y++) for (uint32_t x = 0; x < W; x++) *(volatile uint32_t *)(fb2 + y * S + 4 * x) = pb(x, y);
    __asm__ volatile("fence" ::: "memory");
    while (R32(DISP + 0x20) != H / 2) ;
    R32(DISP + 0x08) = fb2;
    puts_("flip requested\n");
    check("cur_base before frame start", R32(DISP + 0x30), FB);
    wait_frame(); wait_frame(); wait_frame();
    check("cur_base after", R32(DISP + 0x30), fb2);
    check("underruns", R32(DISP + 0x2C), 0);
    check("vblank after frame end", vbl_bad, 0);
    puts_(fails ? "DISP TEST FAIL\n" : "DISP TEST PASS\n");
    R32(SYS + 4) = fails;
    for (;;) ;
}
