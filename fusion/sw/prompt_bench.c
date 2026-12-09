// prompt_bench.c — X1 NPU (generation 3) batch mode and attention, for one Llama-3.1-8B layer
//  1. prompt processing (prefill): B prompt tokens share one weight stream (BATCH register). The weight GEMVs of one
//     layer (q, k, gate, down; v, o, up have the same shapes) at B = 1, 4, 16 (INT8 q) and B = 16 (W4A8, all four).
//  2. attention during decode on the NPU, INT8 KV cache: per KV head (Llama 3.1 8B: 8 per layer, 4 query heads each)
//       scores = K (L x 128) . q          one batch call, B = 4 query heads sharing K
//       p      = softmax(scores)          CPU, integer: p = T[d & 7] >> (d >> 3), d = (max - s) >> 12 (2^(-d/8) x 127)
//       out    = V^T (128 x L) . p        one batch call, B = 4 (V is kept transposed in the cache)
//     final division by sum(p) on the CPU; the softmax of the 4 query heads runs on up to 4 big cores in parallel. Context L = 1024 and 4096. The same head on the CPU alone for comparison
//     (L = 1024, one query head), checked equal to the NPU result.
// Weights, KV cache and q come from +npxfill=<seed>; every call prints PCALL with its parameters and the FNV hash of
// y (all B vectors); ATTNP prints the hash of the p vectors the CPU wrote; tools/prompt_ref.py recomputes all of it.
#include <stdint.h>
#define SYS  0x10000000UL
#define NPX  0x10005000UL
#define NMEM 0x60000000UL
#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define R8(a)  (*(volatile uint8_t *)(uintptr_t)(a))
#define S8(a)  (*(volatile int8_t *)(uintptr_t)(a))

static void putc_(char c) { while (!(R8(SYS + 5) & 0x20)) ; R8(SYS) = c; }
static void puts_(const char *s) { while (*s) putc_(*s++); }
static void putd(uint64_t v) { char b[24]; int n = 0; do b[n++] = '0' + v % 10; while (v /= 10); while (n) putc_(b[--n]); }
static void putx(uint32_t v) { for (int i = 28; i >= 0; i -= 4) putc_("0123456789abcdef"[(v >> i) & 15]); }
static uint64_t cycles(void) { uint64_t c; __asm__ volatile("csrr %0, mcycle" : "=r"(c)); return c; }
static int fails;

#define XA  (NMEM + 0x3C00000)        // x / q vectors (fill data)
#define PA  (NMEM + 0x3D00000)        // softmax output p (written by the CPU)
#define YA  (NMEM + 0x3E00000)        // y: written by the NPU (up to 1 MB)
#define KA  (NMEM + 0x1000000)        // K cache: L rows of 128 INT8
#define VA  (NMEM + 0x2000000)        // V cache, transposed: 128 rows of L INT8

static uint32_t fnv(uint32_t addr, uint32_t words) {
    uint32_t h = 0x811C9DC5u;
    for (uint32_t i = 0; i < words; i++) h = (h ^ R32(addr + 4 * i)) * 0x01000193u;
    return h;
}
static uint32_t call(const char *name, uint32_t w, uint32_t ws, uint32_t x, uint32_t m, uint32_t n, uint32_t fl, uint32_t b) {
    R32(NPX + 0x08) = w; R32(NPX + 0x0C) = ws; R32(NPX + 0x10) = x; R32(NPX + 0x14) = YA; R32(NPX + 0x18) = 0;
    R32(NPX + 0x1C) = m; R32(NPX + 0x20) = n; R32(NPX + 0x24) = fl; R32(NPX + 0x54) = b;
    R32(NPX + 0x00) = 1;
    uint32_t st;
    while ((st = R32(NPX + 0x04)) & 1) ;
    if ((st & 6) != 2) { puts_("  FAIL status "); puts_(name); puts_("\n"); fails++; }
    uint32_t cyc = R32(NPX + 0x28);
    puts_("PCALL name="); puts_(name); puts_(" b="); putd(b);
    puts_(" w="); putx(w); puts_(" ws="); putd(ws); puts_(" x="); putx(x); puts_(" m="); putd(m); puts_(" n="); putd(n);
    puts_(" fl="); putd(fl);
    static const char *k[] = {"cycles", "rd", "wr", "act", "conf", "ref", "mac", "pops", "pbytes"};
    for (int i = 0; i < 9; i++) { puts_(" "); puts_(k[i]); puts_("="); putd(R32(NPX + 0x28 + 4 * i)); }
    puts_(" hash="); putx(fnv(YA, m * b)); puts_("\n");
    R32(NPX + 0x54) = 1;
    return cyc;
}
static void matrix(const char *name, uint32_t m, uint32_t n, int w4, uint32_t b) {
    uint32_t rowb = w4 ? n / 2 : n;
    call(name, NMEM, rowb, XA, m, n, w4 ? (1u << 12) : 0, b);
}

static const uint8_t T8[8] = {127, 116, 107, 98, 90, 82, 76, 69};   // round(127 x 2^(-k/8))
// softmax numerators of query head q (L int32 scores at YA + 4*q*L) into p (INT8 0..127) at PA + q*L: two passes
// over the scores in NPU memory (64-bit loads: NPU memory is not cached by the CPU); returns sum(p)
static uint32_t softmax1(uint32_t L, uint32_t q) {
    volatile uint64_t *s2 = (volatile uint64_t *)(uintptr_t)(YA + 4 * q * L);
    int32_t mx = -0x7FFFFFFF;
    for (uint32_t i = 0; i < L / 2; i++) {
        uint64_t w = s2[i]; int32_t a = (int32_t)w, c = (int32_t)(w >> 32);
        if (a > mx) mx = a;
        if (c > mx) mx = c;
    }
    uint32_t sm = 0;
    for (uint32_t i = 0; i < L; i += 8) {
        uint64_t pk = 0;
        for (uint32_t j = 0; j < 8; j += 2) {
            uint64_t w = s2[(i + j) / 2];
            uint32_t d0 = (uint32_t)(mx - (int32_t)w) >> 12, d1 = (uint32_t)(mx - (int32_t)(w >> 32)) >> 12;
            uint32_t p0 = d0 >= 64 ? 0 : T8[d0 & 7] >> (d0 >> 3), p1 = d1 >= 64 ? 0 : T8[d1 & 7] >> (d1 >> 3);
            pk |= (uint64_t)p0 << (8 * j) | (uint64_t)p1 << (8 * j + 8); sm += p0 + p1;
        }
        *(volatile uint64_t *)(uintptr_t)(PA + q * L + i) = pk;
    }
    return sm;
}
// the 4 query heads of a KV head are spread over the big cores (harts 0..nw-1, at most 4): hart 0 posts the job
static volatile uint32_t job_L, job_gen, job_done[4], job_sum[4];
static uint32_t nw = 1;
static void worker(int h) {
    uint32_t seen = 0;
    for (;;) {
        while (job_gen == seen) ;
        seen = job_gen;
        for (uint32_t q = h; q < 4; q += nw) job_sum[q] = softmax1(job_L, q);
        job_done[h] = seen;
    }
}
static void softmax(uint32_t L, uint32_t *sum) {
    job_L = L;
    uint32_t g = job_gen + 1;
    __asm__ volatile("fence rw, rw" ::: "memory");
    job_gen = g;
    for (uint32_t q = 0; q < 4; q += nw) job_sum[q] = softmax1(L, q);
    job_done[0] = g;
    for (uint32_t h = 1; h < nw; h++) while (job_done[h] != g) ;
    __asm__ volatile("fence rw, rw" ::: "memory");
    for (int q = 0; q < 4; q++) sum[q] = job_sum[q];
}
static int32_t out0[128];
static uint64_t npu_go(uint32_t w, uint32_t ws, uint32_t x, uint32_t m, uint32_t n, uint32_t b) {
    R32(NPX + 0x08) = w; R32(NPX + 0x0C) = ws; R32(NPX + 0x10) = x; R32(NPX + 0x14) = YA; R32(NPX + 0x18) = 0;
    R32(NPX + 0x1C) = m; R32(NPX + 0x20) = n; R32(NPX + 0x24) = 0; R32(NPX + 0x54) = b;
    uint64_t t0 = cycles();
    R32(NPX + 0x00) = 1;
    while (R32(NPX + 0x04) & 1) ;
    return cycles() - t0;
}
static void report(const char *name, uint32_t w, uint32_t ws, uint32_t x, uint32_t m, uint32_t n, uint32_t b) {
    uint32_t st = R32(NPX + 0x04);
    if ((st & 6) != 2) { puts_("  FAIL status "); puts_(name); puts_("\n"); fails++; }
    puts_("PCALL name="); puts_(name); puts_(" b="); putd(b);
    puts_(" w="); putx(w); puts_(" ws="); putd(ws); puts_(" x="); putx(x); puts_(" m="); putd(m); puts_(" n="); putd(n);
    puts_(" fl=0");
    static const char *k[] = {"cycles", "rd", "wr", "act", "conf", "ref", "mac", "pops", "pbytes"};
    for (int i = 0; i < 9; i++) { puts_(" "); puts_(k[i]); puts_("="); putd(R32(NPX + 0x28 + 4 * i)); }
    puts_(" hash="); putx(fnv(YA, m * b)); puts_("\n");
    R32(NPX + 0x54) = 1;
}
static void attention(uint32_t L) {
    uint32_t sum[4];
    char nm[16];
    nm[0] = 'a'; nm[1] = 't'; nm[2] = 't'; nm[3] = '_'; nm[4] = 's'; nm[5] = '_';
    { uint32_t v = L, n = 0; char t[8]; do t[n++] = '0' + v % 10; while (v /= 10); for (uint32_t i = 0; i < n; i++) nm[6 + i] = t[n - 1 - i]; nm[6 + n] = 0; }
    uint64_t ts = npu_go(KA, 128, XA, L, 128, 4);              // scores: 4 query heads against K
    uint64_t t1 = cycles();
    softmax(L, sum);
    uint64_t tm = cycles() - t1;
    uint64_t to = npu_go(VA, L, PA, 128, L, 4);                // out = V^T p
    uint64_t t2 = cycles();
    for (int j = 0; j < 128; j++) out0[j] = ((volatile int32_t *)(uintptr_t)YA)[j] / (int32_t)sum[0];
    uint64_t tdv = cycles() - t2;
    // checks (not timed; the NPU is deterministic): scores, the p the CPU wrote, out, in the order the reference
    // replays them
    npu_go(KA, 128, XA, L, 128, 4); nm[4] = 's'; report(nm, KA, 128, XA, L, 128, 4);
    puts_("ATTNP L="); putd(L); puts_(" heads=4 hash="); putx(fnv(PA, L)); puts_(" sum0="); putd(sum[0]); puts_("\n");
    npu_go(VA, L, PA, 128, L, 4); nm[4] = 'o'; report(nm, VA, L, PA, 128, L, 4);
    puts_("ATTN L="); putd(L); puts_(" kv_head_cyc="); putd(ts + tm + to + tdv); puts_(" scores_npu="); putd(ts);
    puts_(" softmax_cpu="); putd(tm); puts_(" cores="); putd(nw); puts_(" out_npu="); putd(to); puts_(" divide="); putd(tdv);
    puts_("\n");
}
// the same head (query head 0) on the CPU alone, L = 1024, K and V copied into main RAM first (cached, as a CPU-only
// design would keep them), not timed
#define CK 0x80100000UL
#define CV 0x80200000UL
static void attention_cpu(uint32_t L) {
    static int32_t sc[4096];
    static uint8_t p[4096];
    for (uint32_t i = 0; i < L * 128; i += 8) {
        *(volatile uint64_t *)(uintptr_t)(CK + i) = *(volatile uint64_t *)(uintptr_t)(KA + i);
        *(volatile uint64_t *)(uintptr_t)(CV + i) = *(volatile uint64_t *)(uintptr_t)(VA + i);
    }
    uint64_t qv[16];
    for (int j = 0; j < 16; j++) qv[j] = *(volatile uint64_t *)(uintptr_t)(XA + 8 * j);
    uint64_t t0 = cycles();
    int32_t mx = -0x7FFFFFFF;
    for (uint32_t i = 0; i < L; i++) {
        int32_t a = 0;
        const uint64_t *kr = (const uint64_t *)(uintptr_t)(CK + i * 128);
        for (uint32_t j = 0; j < 16; j++) {
            uint64_t kw = kr[j], qw = qv[j];
            for (int e = 0; e < 8; e++) a += (int8_t)(kw >> (8 * e)) * (int8_t)(qw >> (8 * e));
        }
        sc[i] = a; if (a > mx) mx = a;
    }
    uint32_t sm = 0;
    for (uint32_t i = 0; i < L; i++) { uint32_t d = (uint32_t)(mx - sc[i]) >> 12; p[i] = d >= 64 ? 0 : T8[d & 7] >> (d >> 3); sm += p[i]; }
    int ok = 1;
    int32_t o[128];
    for (uint32_t j = 0; j < 128; j++) {
        int32_t a = 0;
        const uint64_t *vr = (const uint64_t *)(uintptr_t)(CV + j * L);
        for (uint32_t i = 0; i < L / 8; i++) {
            uint64_t vw = vr[i];
            for (int e = 0; e < 8; e++) a += (int8_t)(vw >> (8 * e)) * (int32_t)p[8 * i + e];
        }
        o[j] = a / (int32_t)sm;
    }
    uint64_t t = cycles() - t0;
    for (uint32_t j = 0; j < 128; j++) if (o[j] != out0[j]) ok = 0;
    puts_("ATTNCPU L="); putd(L); puts_(" heads=1 cyc="); putd(t); puts_(" matches_npu="); putd(ok); puts_("\n");
    if (!ok) fails++;
}

// NPU memory self-refresh: after SR_IDLE idle clocks the channels self-refresh; the next call waits tXSR (300)
#define PMU 0x10007000UL
static void sr_test(void) {
    R32(NPX + 0x58) = 2000;
    uint32_t c0 = R32(NPX + 0x5C), x0 = R32(NPX + 0x60);
    uint64_t g = cycles(); while (cycles() - g < 6000) ;
    uint32_t psr = R32(PMU + 0xB8), pmw = R32(PMU + 0xB4);
    uint64_t c_sr = npu_go(NMEM, 256, XA, 64, 256, 1); uint32_t n_sr = R32(NPX + 0x28);
    npu_go(NMEM, 256, XA, 64, 256, 1); uint32_t n_aw = R32(NPX + 0x28);
    puts_("SRTEST sr_cycles="); putd(R32(NPX + 0x5C) - c0); puts_(" exits="); putd(R32(NPX + 0x60) - x0);
    puts_(" cyc_sr="); putd(n_sr); puts_(" cyc_awake="); putd(n_aw); puts_(" pmu_sr="); putd(psr); puts_(" pmu_npu_mw="); putd(pmw);
    puts_(" cpu_wait="); putd(c_sr); puts_("\n");
}
// NPU DVFS domain: the PMU holds the control value (FORCE) with policy 1 (NPU slowed first): NPU level 7 = 0.3 of
// the clock, CPU untouched
static uint32_t lvl_wait(uint32_t f) {
    R32(PMU + 0xC0) = f;
    uint64_t g = cycles(); while (((R32(PMU + 0x54) >> 8) & 15) != (f & 15) && cycles() - g < 100000) ;
    return R32(PMU + 0x54);
}
static void dvfs_test(void) {
    R32(PMU + 0x98) = 1;
    uint32_t l7 = lvl_wait(0x87);
    npu_go(NMEM, 4096, XA, 512, 4096, 1); uint32_t c7 = R32(NPX + 0x28);
    uint32_t l0 = lvl_wait(0x80);
    npu_go(NMEM, 4096, XA, 512, 4096, 1); uint32_t c0 = R32(NPX + 0x28);
    R32(PMU + 0xC0) = 0; R32(PMU + 0x98) = 0;
    puts_("NPUDVFS cyc_full="); putd(c0); puts_(" cyc_l7="); putd(c7); puts_(" lvl_l7="); putd(l7); puts_(" lvl_full="); putd(l0); puts_("\n");
}

void trap_handler(void) { puts_("unexpected trap\n"); R32(SYS + 4) = 99; for (;;) ; }

void hart_main(int hart) {
    uint32_t nh = R32(SYS + 8);
    nw = nh < 4 ? nh : 4;                                       // big cores: harts 0..3 on the X1
    if (hart) { if ((uint32_t)hart < nw) worker(hart); for (;;) __asm__ volatile("wfi"); }
    uint32_t cfg2 = R32(NPX + 0x50);
    puts_("\nprompt_bench: NPX gen="); putd((cfg2 >> 8) & 255); puts_(" channels="); putd(cfg2 & 255);
    puts_(" batch="); putd((cfg2 >> 17) & 1); puts_("\n");
    if (!((cfg2 >> 17) & 1)) { puts_("no batch mode\n"); R32(SYS + 4) = 1; for (;;) ; }
#ifdef ATTN_ONLY                    // the whole X1 chip: softmax on the 4 Prime cores
    attention(1024);
    attention(4096);
    puts_(fails ? "PROMPT BENCH FAIL\n" : "PROMPT BENCH PASS\n");
    R32(SYS + 4) = fails;
    for (;;) ;
#endif
#ifdef QUICK
    matrix("s_i8_b1", 256, 512, 0, 1);
    matrix("s_i8_b4", 256, 512, 0, 4);
    matrix("s_i8_b16", 64, 256, 0, 16);
    matrix("s_w4_b3", 128, 1024, 1, 3);
    attention(256);
    attention_cpu(256);
    sr_test();
    if (R32(PMU + 0x78)) dvfs_test();
    puts_(fails ? "PROMPT BENCH FAIL\n" : "PROMPT BENCH PASS\n");
    R32(SYS + 4) = fails;
    for (;;) ;
#endif
    // 1. prefill
    matrix("q_i8_b1", 4096, 4096, 0, 1);
    matrix("q_i8_b4", 4096, 4096, 0, 4);
    matrix("q_i8_b16", 4096, 4096, 0, 16);
    matrix("q_w4_b16", 4096, 4096, 1, 16);
    matrix("k_w4_b16", 1024, 4096, 1, 16);
    matrix("gate_w4_b16", 14336, 4096, 1, 16);
    matrix("down_w4_b16", 4096, 14336, 1, 16);
    // 2. attention
    attention(1024);
    attention_cpu(1024);
    attention(4096);
    sr_test();
    if (R32(PMU + 0x78)) dvfs_test();
    puts_(fails ? "PROMPT BENCH FAIL\n" : "PROMPT BENCH PASS\n");
    R32(SYS + 4) = fails;
    for (;;) ;
}
