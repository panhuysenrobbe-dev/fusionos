// llm_bench.c — token generation (decode) on the X1 NPU: the weight GEMVs of one Llama-3.1-8B transformer layer
//   Llama 3.1 8B: hidden 4096, 32 query heads / 8 KV heads of 128 -> K and V are 1024 x 4096, FFN 14336, 32 layers,
//   vocabulary 128256. One decode step = per layer q (4096x4096), k, v (1024x4096), o (4096x4096),
//   gate, up (14336x4096), down (4096x14336), then the LM head (128256x4096).
//   Shapes with the same size take the same time, so v, o and up are not run again (tools/llm_report.py adds them).
// Weights and x come from +npxfill=<seed> (deterministic splitmix64 data); every call prints its parameters and the
// FNV hash of y, and tools/llm_ref.py recomputes every hash in Python from the same fill.
// Generation 1 (DX-M1 style, N and M <= 4096) runs the big matrices as tiles; generation 2 runs them in one call.
#include <stdint.h>
#define SYS  0x10000000UL
#define NPX  0x10005000UL
#define NMEM 0x60000000UL
#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define R8(a)  (*(volatile uint8_t *)(uintptr_t)(a))

static void putc_(char c) { while (!(R8(SYS + 5) & 0x20)) ; R8(SYS) = c; }
static void puts_(const char *s) { while (*s) putc_(*s++); }
static void putd(uint64_t v) { char b[24]; int n = 0; do b[n++] = '0' + v % 10; while (v /= 10); while (n) putc_(b[--n]); }
static void putx(uint32_t v) { for (int i = 28; i >= 0; i -= 4) putc_("0123456789abcdef"[(v >> i) & 15]); }
static int fails;

#define XA  (NMEM + 0x3C00000)        // x: 16 KB of fill data
#define YA  (NMEM + 0x3E00000)        // y: written by the NPU

static uint32_t fnv(uint32_t addr, uint32_t words) {
    uint32_t h = 0x811C9DC5u;
    for (uint32_t i = 0; i < words; i++) h = (h ^ R32(addr + 4 * i)) * 0x01000193u;
    return h;
}
static void call(const char *name, int part, uint32_t w, uint32_t ws, uint32_t x, uint32_t m, uint32_t n, uint32_t fl, int pim) {
    R32(NPX + 0x08) = w; R32(NPX + 0x0C) = ws; R32(NPX + 0x10) = x; R32(NPX + 0x14) = YA; R32(NPX + 0x18) = 0;
    R32(NPX + 0x1C) = m; R32(NPX + 0x20) = n; R32(NPX + 0x24) = fl;
    R32(NPX + 0x00) = 1 | (pim ? 2 : 0);
    uint32_t st;
    while ((st = R32(NPX + 0x04)) & 1) ;
    if ((st & 6) != 2) { puts_("  FAIL status "); puts_(name); puts_("\n"); fails++; }
    puts_("LLMCALL name="); puts_(name); puts_(" part="); putd(part); puts_(" pim="); putd(pim);
    puts_(" w="); putx(w); puts_(" ws="); putd(ws); puts_(" x="); putx(x); puts_(" m="); putd(m); puts_(" n="); putd(n);
    puts_(" fl="); putd(fl);
    static const char *k[] = {"cycles", "rd", "wr", "act", "conf", "ref", "mac", "pops", "pbytes"};
    for (int i = 0; i < 9; i++) { puts_(" "); puts_(k[i]); puts_("="); putd(R32(NPX + 0x28 + 4 * i)); }
    puts_(" hash="); putx(fnv(YA, m)); puts_("\n");
}
// one matrix (M x N, row stride = row bytes). Generation 1 (M, N <= 4096) runs it as tiles: row tiles that divide M,
// column tiles of a multiple of 2 KB (its PIM layout rule: every tile row starts on a 2 KB page)
// w4: 0 INT8, 1 INT4, 2 2:4 sparse INT4 (generation 3: 80 weights per 32-byte burst)
static void matrix(const char *name, uint32_t m, uint32_t n, int w4, int pim, uint32_t T) {
    uint32_t rowb = w4 == 2 ? (n + 79) / 80 * 32 : w4 ? n / 2 : n, fl = w4 == 2 ? (3u << 12) : w4 ? (1u << 12) : 0, mt = m, nt = n;
    if (m > T) { uint32_t d = 2; while (m % d || m / d > T || (m / d) % 8) d++; mt = m / d; }
    if (n > T) { nt = 2048; for (uint32_t c = 2048; c <= T; c += 2048) if (n % c == 0) nt = c; }
    int part = 0;
    for (uint32_t r = 0; r < m; r += mt)
        for (uint32_t cpos = 0; cpos < n; cpos += nt)
            call(name, part++, NMEM + r * rowb + (w4 ? cpos / 2 : cpos), rowb, XA + cpos, mt, nt, fl, pim);
}

void trap_handler(void) { puts_("unexpected trap\n"); R32(SYS + 4) = 99; for (;;) ; }

void hart_main(int hart) {
    if (hart) for (;;) ;
    uint32_t cfg2 = R32(NPX + 0x50), gen = (cfg2 >> 8) & 255, pimok = (R32(NPX + 0x04) >> 3) & 1;
    if (gen < 2) gen = 1;
    uint32_t T = gen >= 2 ? 16384 : 4096;
    puts_("\nllm_bench: NPX gen="); putd(gen); puts_(" channels="); putd(gen >= 2 ? (cfg2 & 255) : 1);
    puts_(" zhbm="); putd((cfg2 >> 16) & 1); puts_(" pim="); putd(pimok); puts_("\n");
    static const char *SN[3][2] = {{"i8", "i8_pim"}, {"w4", "w4_pim"}, {"w4s", "w4s_pim"}};
    static const char *MN[3][4] = {{"q_i8", "k_i8", "gate_i8", "down_i8"}, {"q_w4", "k_w4", "gate_w4", "down_w4"}, {"q_w4s", "k_w4s", "gate_w4s", "down_w4s"}};
    int maxw = gen >= 3 ? 2 : gen >= 2 ? 1 : 0;
#ifdef SPARSE_ONLY
    for (int w4 = 2; w4 <= maxw; w4++)
#else
    for (int w4 = 0; w4 <= maxw; w4++)
#endif
        for (uint32_t pim = 0; pim <= pimok; pim++) {
            puts_("LLMSET "); puts_(SN[w4][pim]); puts_("\n");
            matrix(MN[w4][0], 4096, 4096, w4, pim, T);
            matrix(MN[w4][1], 1024, 4096, w4, pim, T);
            matrix(MN[w4][2], 14336, 4096, w4, pim, T);
            matrix(MN[w4][3], 4096, 14336, w4, pim, T);
        }
    puts_(fails ? "LLM BENCH FAIL\n" : "LLM BENCH PASS\n");
    R32(SYS + 4) = fails;
    for (;;) ;
}
