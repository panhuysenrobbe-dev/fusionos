// ============================================================================
//  soc_test.c — full-chip system test for Fusion F1 (runs on all 6 harts)
//  Every test prints [PASS] or [FAIL]; hart 0 prints the summary and powers off
//  with exit code = number of failures. METRIC lines feed the dashboard.
// ============================================================================
#include <stdint.h>
typedef uint32_t u32; typedef int32_t s32; typedef uint16_t u16; typedef uint8_t u8;
typedef int8_t s8; typedef uint64_t u64;

#define REG32(a)   (*(volatile u32 *)(a))
#define SYS_PUTC   REG32(0x10000000)
#define SYS_POWER  REG32(0x10000004)
#define SYS_NHARTS REG32(0x10000008)
#define SYS_NX     REG32(0x1000000C)
#define SYS_NP     REG32(0x10000018)
#define SYS_CONFL  REG32(0x10000014)
#define CLINT_MSIP(h)   REG32(0x02000000 + 4 * (h))
#define CLINT_CMPLO(h)  REG32(0x02004000 + 8 * (h))
#define CLINT_CMPHI(h)  REG32(0x02004004 + 8 * (h))
#define CLINT_TIMELO    REG32(0x0200BFF8)
#define DMA ((volatile u32 *)0x10001000)
#define NPU ((volatile u32 *)0x10002000)
#define GPU ((volatile u32 *)0x10003000)
#define NPU_A ((volatile u32 *)0x11000000)
#define NPU_B ((volatile u32 *)0x11001000)
#define NPU_C ((volatile s32 *)0x11002000)
#define VRAM  ((volatile u32 *)0x12000000)
#ifndef FB_W
#define FB_W 160
#define FB_H 120
#endif

#define csrr(csr) ({ u32 __v; __asm__ volatile("csrr %0, " #csr : "=r"(__v)); __v; })
#define csrs(csr, v) __asm__ volatile("csrs " #csr ", %0" :: "r"(v))
#define csrc(csr, v) __asm__ volatile("csrc " #csr ", %0" :: "r"(v))

void *memset(void *d, int c, unsigned n) { u8 *p = d; while (n--) *p++ = (u8)c; return d; }
void *memcpy(void *d, const void *s, unsigned n) { u8 *p = d; const u8 *q = s; while (n--) *p++ = *q++; return d; }

static int NH;                                   // number of harts (from SYS)

// ------------------------------------------------------------- locks
static volatile int print_lock;                  // amoswap-based lock
static void plock(void)   { while (__atomic_exchange_n(&print_lock, 1, __ATOMIC_ACQUIRE)) ; }
static void punlock(void) { __atomic_store_n(&print_lock, 0, __ATOMIC_RELEASE); }

static void lrsc_lock(volatile int *l) {          // LR/SC-based lock
    int t, one = 1;
    __asm__ volatile("1: lr.w %0, (%1)\n\tbnez %0, 1b\n\tsc.w %0, %2, (%1)\n\tbnez %0, 1b"
                     : "=&r"(t) : "r"(l), "r"(one) : "memory");
}
static void lrsc_unlock(volatile int *l) { __atomic_store_n(l, 0, __ATOMIC_RELEASE); }

static volatile int bar_cnt, bar_sense;
static void barrier(void) {
    int s = bar_sense;
    if (__atomic_fetch_add(&bar_cnt, 1, __ATOMIC_ACQ_REL) == NH - 1) {
        bar_cnt = 0;
        __atomic_store_n(&bar_sense, !s, __ATOMIC_RELEASE);
    } else while (__atomic_load_n(&bar_sense, __ATOMIC_ACQUIRE) == s)
        for (volatile int i = 0; i < 16; i++) ;            // back off: don't flood the bank
}

// ------------------------------------------------------------- printing
static void putc_(char c) { SYS_PUTC = (u32)c; }
static void puts_(const char *s) { while (*s) putc_(*s++); }
static void putu(u32 v) { char b[11]; int i = 0; do { b[i++] = '0' + v % 10; v /= 10; } while (v); while (i) putc_(b[--i]); }
static void puts_dec(s32 v) { if (v < 0) { putc_('-'); v = -v; } putu((u32)v); }

static volatile int n_pass, n_fail;
static void report(const char *name, int ok) {
    __atomic_fetch_add(ok ? &n_pass : &n_fail, 1, __ATOMIC_RELAXED);
    plock();
    puts_(ok ? "[PASS] " : "[FAIL] "); puts_(name); putc_('\n');
    punlock();
}
static void report_h(const char *name, int hart, int ok) {
    __atomic_fetch_add(ok ? &n_pass : &n_fail, 1, __ATOMIC_RELAXED);
    plock();
    puts_(ok ? "[PASS] " : "[FAIL] "); puts_(name); puts_(" (hart "); putu(hart);
    puts_(hart < (int)SYS_NX ? ", Super core)\n" : hart < (int)(SYS_NX + SYS_NP) ? ", Performance core)\n" : ", Efficiency core)\n");
    punlock();
}
static void metric(const char *name, u32 v) {
    plock(); puts_("METRIC "); puts_(name); putc_(' '); putu(v); putc_('\n'); punlock();
}

// ------------------------------------------------------------- traps
static volatile int ipi_cnt[16], tmr_cnt[16], ecall_cnt, ill_cnt;
static volatile u32 last_cause;
void __attribute__((interrupt("machine"), aligned(4))) trap_handler(void) {
    unsigned long cause; u32 h = csrr(mhartid);          // mcause is XLEN wide: interrupt flag is the top bit
    __asm__ volatile("csrr %0, mcause" : "=r"(cause));
    if ((long)cause < 0) {
        if ((cause & 0xff) == 3) { CLINT_MSIP(h) = 0; ipi_cnt[h]++; }
        if ((cause & 0xff) == 7) { CLINT_CMPHI(h) = 0xffffffffu; tmr_cnt[h]++; }
    } else {
        last_cause = (u32)cause;
        if (cause == 11) ecall_cnt++;
        if (cause == 2) ill_cnt++;
        u32 epc = csrr(mepc);
        __asm__ volatile("csrw mepc, %0" :: "r"(epc + 4));
    }
}

// ============================================================ tests
static volatile s32 VA = -7, VB = 3, VMIN = (s32)0x80000000, VNEG1 = -1, VZERO = 0;
static volatile u32 VBIG = 0xF0000000u;
static int selftest(void) {
    int bad = 0;
#define CK(x, y) do { if ((u32)(x) != (u32)(y)) bad++; } while (0)
    CK(VA + VB, -4); CK(VA - VB, -10); CK((u32)VB << 30, 0xC0000000u); CK(VBIG >> 4, 0x0F000000u);
    CK((s32)VBIG >> 4, 0xFF000000u); CK(VA < VB, 1); CK((u32)VA < (u32)VB, 0);
    CK(VA * VB, -21); CK(((int64_t)VMIN * VMIN) >> 32, 0x40000000u);
    CK(((u64)VBIG * VBIG) >> 32, 0xE1000000u); CK(((int64_t)VA * (u64)VBIG) >> 32, 0xFFFFFFF9u);
    CK(VA / VB, -2); CK(VA % VB, -1); CK(VBIG / (u32)VB, 0x50000000u);
    CK(VA / VZERO, -1); CK(VA % VZERO, -7); CK(VMIN / VNEG1, 0x80000000u); CK(VMIN % VNEG1, 0);
    volatile int x = 5;
    CK(__atomic_fetch_add(&x, 3, __ATOMIC_SEQ_CST), 5); CK(x, 8);
    CK(__atomic_exchange_n(&x, 42, __ATOMIC_SEQ_CST), 8); CK(x, 42);
    CK(__atomic_fetch_or(&x, 0x100, __ATOMIC_SEQ_CST), 42); CK(x, 0x12A);
    CK(__atomic_fetch_and(&x, 0xF0, __ATOMIC_SEQ_CST), 0x12A); CK(x, 0x20);
    int exp = 0x20;
    CK(__atomic_compare_exchange_n(&x, &exp, 7, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST), 1); CK(x, 7);
#undef CK
    return bad == 0;
}


#if defined(__riscv_flen)
// ---------------------------------------------------------------- floating point (F + D)
static inline u64 dbits(double x) { u64 v; __builtin_memcpy(&v, &x, 8); return v; }
static inline u32 fbits(float x)  { u32 v; __builtin_memcpy(&v, &x, 4); return v; }
static inline u32 frflags(void)   { u32 v; __asm__ volatile("frflags %0" : "=r"(v)); return v; }
static inline void fsflags0(void) { __asm__ volatile("fsflags x0"); }
static volatile double VD1 = 1.0, VD3 = 3.0, VD2 = 2.0, VD0 = 0.0, VD01 = 0.1, VD10 = 10.0, VDM25 = -2.5;
static volatile float  VF1 = 1.0f, VF3 = 3.0f;
static volatile long   VL = -1234567890123L;
// each flag check is one asm block, so the compiler cannot move the FP op across the flag read/clear
#define FP_OP_FLAGS(insn, r, x, y, fl) \
    __asm__ volatile("fsflags x0\n\t" insn " %0, %2, %3\n\tfrflags %1" : "=&f"(r), "=&r"(fl) : "f"(x), "f"(y))
static u32 fp_selftest(void) {           // returns a bitmask of failed checks (0 = all pass)
    u32 bad = 0; double r, s; float f; long l; u32 fl;
    FP_OP_FLAGS("fdiv.d", r, VD1, VD3, fl);
    if (!(dbits(r) == 0x3FD5555555555555ull && fl == 0x01)) bad |= 1;     // 1/3, inexact
    __asm__ volatile("fsqrt.d %0, %1" : "=f"(s) : "f"(VD2));
    if (dbits(s) != 0x3FF6A09E667F3BCDull) bad |= 2;                       // sqrt(2)
    double m1 = -VD1;
    __asm__ volatile("fmadd.d %0, %1, %2, %3" : "=f"(r) : "f"(VD01), "f"(VD10), "f"(m1));
    if (dbits(r) != 0x3C90000000000000ull) bad |= 4;                       // fused: 0.1*10-1 = 2^-54 exactly
    f = VF1 / VF3; if (fbits(f) != 0x3EAAAAABu) bad |= 8;                  // single precision
    l = (long)VDM25; if (l != -2) bad |= 16;                               // fcvt.l.d rtz
    r = (double)VL; if ((long)r != VL) bad |= 32;                          // exact int <-> double
    FP_OP_FLAGS("fdiv.d", r, VD1, VD0, fl);
    if (!(dbits(r) == 0x7FF0000000000000ull && fl == 0x08)) bad |= 64;    // 1/0 = +inf, DZ
    FP_OP_FLAGS("fdiv.d", r, VD0, VD0, fl);
    if (!(dbits(r) == 0x7FF8000000000000ull && fl == 0x10)) bad |= 128;   // 0/0 = canonical NaN, NV
    return bad;
}
static volatile u32 fp_bad[16];
// midpoint-rule integral of 4/(1+x^2) on [0,1] = pi, split into fixed chunks so the result is bit-exact
#define PI_N 4096
#define PI_CH 64
static double pi_part[PI_N / PI_CH];
static double pi_chunk(int c) {
    double acc = 0.0, hstep = 1.0 / PI_N;
    for (int i = c * PI_CH; i < (c + 1) * PI_CH; i++) { double x = (i + 0.5) * hstep; acc += 4.0 / (1.0 + x * x); }
    return acc * hstep;
}
#endif
static int misaligned_test(void) {
    static u8 buf[16] __attribute__((aligned(4)));
    for (int i = 0; i < 16; i++) buf[i] = (u8)(i + 1);
    volatile u32 *w = (volatile u32 *)(buf + 3);          // crosses a word boundary
    volatile u16 *hw = (volatile u16 *)(buf + 7);
    int ok = (*w == 0x07060504u) && (*hw == 0x0908);
    *w = 0xAABBCCDDu;
    ok = ok && buf[3] == 0xDD && buf[4] == 0xCC && buf[5] == 0xBB && buf[6] == 0xAA && buf[7] == 8;
    *hw = 0x1234;
    ok = ok && buf[7] == 0x34 && buf[8] == 0x12;
    return ok;
}

// ---------------------------------------------------- shared test data
static volatile int amo_counter, plain_counter, lrsc_lk;
static u32 sum_data[6000];
static volatile u32 sum_total;
static volatile u32 dbg_t1, dbg_t6;

static s8  mat_a[64 * 64] __attribute__((aligned(4)));
static s8  mat_b[64 * 64] __attribute__((aligned(4)));
static s32 mat_ref[64 * 64];
static volatile int npu_errors;

static u16 fb_ref[FB_W * FB_H];
static volatile int gpu_errors;

static u32 dma_src[2048], dma_dst[2048];

static u32 rng = 0x1234567u;
static u32 rand_(void) { rng = rng * 1664525u + 1013904223u; return rng; }

// ------------------------------------------------- NPU helpers
static void npu_ref_rows(int M, int N, int K, int shift, int relu, int r0, int r1) {
    for (int i = r0; i < r1; i++)
        for (int j = 0; j < N; j++) {
            s32 acc = 0;
            for (int k = 0; k < K; k++) acc += mat_a[i * K + k] * mat_b[k * N + j];
            acc >>= shift;
            if (relu && acc < 0) acc = 0;
            mat_ref[i * N + j] = acc;
        }
}
static void npu_load(int M, int N, int K, int use_dma) {
    u32 la = (u32)(M * K + 3) / 4, lb = (u32)(K * N + 3) / 4;
    if (use_dma) {
        DMA[0] = (u32)mat_a; DMA[1] = 0x11000000u; DMA[2] = la * 4; DMA[3] = 1; while (DMA[4] & 1) ;
        DMA[0] = (u32)mat_b; DMA[1] = 0x11001000u; DMA[2] = lb * 4; DMA[3] = 1; while (DMA[4] & 1) ;
    } else {
        const u32 *pa = (const u32 *)mat_a, *pb = (const u32 *)mat_b;
        for (u32 i = 0; i < la; i++) NPU_A[i] = pa[i];
        for (u32 i = 0; i < lb; i++) NPU_B[i] = pb[i];
    }
}
static void npu_run(int M, int N, int K, int shift, int relu) {
    NPU[2] = M; NPU[3] = N; NPU[4] = K; NPU[5] = relu; NPU[6] = shift; NPU[0] = 1;
    while (NPU[1] & 1) ;
}
static void npu_check_rows(int M, int N, int r0, int r1) {
    int e = 0;
    for (int i = r0; i < r1; i++) for (int j = 0; j < N; j++) if (NPU_C[i * N + j] != mat_ref[i * N + j]) e++;
    __atomic_fetch_add(&npu_errors, e, __ATOMIC_RELAXED);
}

// ------------------------------------------------- GPU reference renderer
static u16 rgb565(u32 c) { return (u16)(((c >> 8) & 0xF800) | ((c >> 5) & 0x07E0) | ((c >> 3) & 0x1F)); }
static s32 mn(s32 a, s32 b) { return a < b ? a : b; }
static s32 mx(s32 a, s32 b) { return a > b ? a : b; }
typedef struct { int cmd; s32 x0, y0, x1, y1, x2, y2; u32 c0, c1, c2; } gcmd_t;

static u32 shade(u32 w0, u32 w1, u32 w2, u32 a, u32 b, u32 c, u32 inv) {
    u32 s = w0 * a + w1 * b + w2 * c;
    u64 p = ((u64)s * inv) >> 24;
    return p > 255 ? 255 : (u32)p;
}
static void sw_draw(const gcmd_t *g, int ylo, int yhi) {
    if (g->cmd == 1) {
        u16 p = rgb565(g->c0);
        for (int y = ylo; y < yhi; y++) for (int x = 0; x < FB_W; x++) fb_ref[y * FB_W + x] = p;
    } else if (g->cmd == 2) {
        s32 x0 = mx(g->x0, 0), x1 = mn(g->x1 - 1, FB_W - 1), y0 = mx(g->y0, 0), y1 = mn(g->y1 - 1, FB_H - 1);
        u16 p = rgb565(g->c0);
        for (s32 y = mx(y0, ylo); y <= mn(y1, yhi - 1); y++) for (s32 x = x0; x <= x1; x++) fb_ref[y * FB_W + x] = p;
    } else {
        s32 ax = g->x0, ay = g->y0, bx = g->x1, by = g->y1, cx = g->x2, cy = g->y2;
        u32 ca = g->c0, cb = g->c1, cc = g->c2;
        s32 area = (bx - ax) * (cy - ay) - (by - ay) * (cx - ax);
        s32 minx = mx(mn(mn(ax, bx), cx), 0), maxx = mn(mx(mx(ax, bx), cx), FB_W - 1);
        s32 miny = mx(mn(mn(ay, by), cy), 0), maxy = mn(mx(mx(ay, by), cy), FB_H - 1);
        if (area == 0 || minx > maxx || miny > maxy) return;
        if (area < 0) { s32 t = bx; bx = cx; cx = t; t = by; by = cy; cy = t; u32 tc = cb; cb = cc; cc = tc; area = -area; }
        u32 inv = (1u << 24) / (u32)area;
        for (s32 py = mx(miny, ylo); py <= mn(maxy, yhi - 1); py++)
            for (s32 px = minx; px <= maxx; px++) {
                s32 w0 = (cx - bx) * (py - by) - (cy - by) * (px - bx);
                s32 w1 = (ax - cx) * (py - cy) - (ay - cy) * (px - cx);
                s32 w2 = (bx - ax) * (py - ay) - (by - ay) * (px - ax);
                if ((w0 | w1 | w2) < 0) continue;
                u32 r = shade(w0, w1, w2, ca >> 16 & 255, cb >> 16 & 255, cc >> 16 & 255, inv);
                u32 gg = shade(w0, w1, w2, ca >> 8 & 255, cb >> 8 & 255, cc >> 8 & 255, inv);
                u32 b = shade(w0, w1, w2, ca & 255, cb & 255, cc & 255, inv);
                fb_ref[py * FB_W + px] = rgb565(r << 16 | gg << 8 | b);
            }
    }
}
static void gpu_issue(const gcmd_t *g) {
    GPU[2] = g->c0; GPU[3] = g->c1; GPU[4] = g->c2;
    GPU[5] = g->x0; GPU[6] = g->y0; GPU[7] = g->x1; GPU[8] = g->y1; GPU[9] = g->x2; GPU[10] = g->y2;
    GPU[0] = g->cmd;
    while (GPU[1] & 1) ;
}
// The scene: background gradient, a hexagon of shaded triangles, a status bar.
#define CX 80
#define CY 62
static const gcmd_t scene[] = {
    {1, 0, 0, 0, 0, 0, 0, 0x0B0F1A, 0, 0},
    {3, 0, 0, 159, 0, 0, 119, 0x101830, 0x1A1040, 0x060810},
    {3, 159, 0, 159, 119, 0, 119, 0x1A1040, 0x200A30, 0x060810},
    {3, CX, CY, CX + 40, CY, CX + 20, CY - 35, 0xFFFFFF, 0xFF3B30, 0xFF9500},
    {3, CX, CY, CX + 20, CY - 35, CX - 20, CY - 35, 0xFFFFFF, 0xFF9500, 0xFFCC00},
    {3, CX, CY, CX - 20, CY - 35, CX - 40, CY, 0xFFFFFF, 0xFFCC00, 0x34C759},
    {3, CX, CY, CX - 40, CY, CX - 20, CY + 35, 0xFFFFFF, 0x34C759, 0x00C7BE},
    {3, CX, CY, CX - 20, CY + 35, CX + 20, CY + 35, 0xFFFFFF, 0x00C7BE, 0x007AFF},
    {3, CX, CY, CX + 20, CY + 35, CX + 40, CY, 0xFFFFFF, 0x007AFF, 0xAF52DE},
    {3, CX + 40, CY, CX + 20, CY - 35, CX + 60, CY - 30, 0xAF52DE, 0xFF3B30, 0x1A1040},
    {3, -30, 130, 40, 90, 10, 140, 0x34C759, 0x007AFF, 0xFF3B30},
    {2, 0, 0, 160, 7, 0, 0, 0x1C1C1E, 0, 0},
    {2, 4, 2, 30, 5, 0, 0, 0x34C759, 0, 0},
    {2, 128, 2, 156, 5, 0, 0, 0xFF9500, 0, 0},
    {3, 300, 300, 310, 300, 305, 310, 0xFFFFFF, 0xFFFFFF, 0xFFFFFF},   // fully off-screen
    {3, 10, 10, 20, 20, 30, 30, 0xFFFFFF, 0xFFFFFF, 0xFFFFFF},         // degenerate
};
#define NSCENE (int)(sizeof(scene) / sizeof(scene[0]))

// ------------------------------------------------- benchmark (P vs E)
static u32 bench_out[16], bench_cyc[16], bench_ins[16], bench_br[16], bench_miss[16], bench_dual[16];
static u32 bench(void) {
    u32 arr[96], seed = 99, crc = 0xFFFFFFFFu;
    for (int i = 0; i < 96; i++) { seed = seed * 1103515245u + 12345u; arr[i] = seed >> 8; }
    for (int i = 1; i < 96; i++) { u32 v = arr[i]; int j = i - 1; while (j >= 0 && arr[j] > v) { arr[j + 1] = arr[j]; j--; } arr[j + 1] = v; }
    for (int i = 0; i < 96; i++) { crc ^= arr[i]; for (int b = 0; b < 8; b++) crc = (crc >> 1) ^ (0xEDB88320u & -(crc & 1)); }
    s32 m[6][6], r[6][6];
    for (int i = 0; i < 6; i++) for (int j = 0; j < 6; j++) m[i][j] = (s32)(arr[i * 6 + j] & 255) - 128;
    for (int i = 0; i < 6; i++) for (int j = 0; j < 6; j++) { s32 a = 0; for (int k = 0; k < 6; k++) a += m[i][k] * m[k][j]; r[i][j] = a; }
    for (int i = 0; i < 6; i++) for (int j = 0; j < 6; j++) crc += (u32)r[i][j] / 7u;
    return crc;
}

// ------------------------------------------------- branch-predictor workload
static volatile u32 bp_sink;
static u32 bp_br[16], bp_miss[16], bp8_br[16], bp8_miss[16];
static void bp_work(int h) {
    u32 b0 = csrr(0xB03), m0 = csrr(0xB04), acc = 0;
    for (u32 i = 0; i < 1500; i++) {                      // patterns within a 10-branch history
        if (i & 1) acc += i; else acc ^= i;                  // alternating
        if ((i & 3) == 1) acc += 3;                          // period 4
        bp_sink = acc;
    }
    bp_br[h] = csrr(0xB03) - b0; bp_miss[h] = csrr(0xB04) - m0;
    b0 = csrr(0xB03); m0 = csrr(0xB04);
    for (u32 i = 0; i < 1500; i++) {                      // period 8 needs ~32 branches of history
        if (i & 1) acc += i; else acc ^= i;
        if ((i & 3) == 1) acc += 3;
        if ((i & 7) == 6) acc ^= 5;
        bp_sink = acc;
    }
    bp8_br[h] = csrr(0xB03) - b0; bp8_miss[h] = csrr(0xB04) - m0;
}

// ============================================================ main
static void rows_for(int h, int total, int *r0, int *r1) {
    int per = (total + NH - 1) / NH;
    *r0 = h * per; if (*r0 > total) *r0 = total;
    *r1 = *r0 + per; if (*r1 > total) *r1 = total;
}

void hart_main(int h) {
    NH = (int)SYS_NHARTS;
#if defined(__riscv_flen)
    #define ISA_NAME "RV64IMAFDC"
#elif __riscv_xlen == 64
    #define ISA_NAME "RV64IMAC"
#else
    #define ISA_NAME "RV32IMAC"
#endif
    if (h == 0) { puts_("\n=== Fusion SoC system test (" ISA_NAME "): "); putu(NH); puts_(" harts ===\n"); }
    barrier();

    // 1. per-core ISA self-test (RV32IMA)
    report_h("ISA self-test RV32IMA", h, selftest());
    barrier();
#if defined(__riscv_flen)
    // 1b. floating point on every core: bit-exact IEEE results + flags, then a parallel FP job
    fp_bad[h] = fp_selftest();
    report_h("FP self-test F+D (IEEE bit-exact, flags)", h, fp_bad[h] == 0);
    barrier();
    if (h == 0) { u32 any = 0; for (int t = 0; t < NH; t++) any |= fp_bad[t]; if (any) metric("fp_selftest_failmask", any); }
    {
        u32 c0 = csrr(mcycle);
        int r0, r1; rows_for(h, PI_N / PI_CH, &r0, &r1);
        for (int c = r0; c < r1; c++) pi_part[c] = pi_chunk(c);
        barrier();
        if (h == 0) {
            u32 cp = csrr(mcycle) - c0;
            double par = 0.0; for (int c = 0; c < PI_N / PI_CH; c++) par += pi_part[c];
            u32 c1 = csrr(mcycle);
            double ser = 0.0; for (int c = 0; c < PI_N / PI_CH; c++) ser += pi_chunk(c);
            u32 cs = csrr(mcycle) - c1;
            double err = ser - 3.14159265358979323846; if (err < 0) err = -err;
            report("FP parallel pi integral == serial (bit-exact), |err| < 1e-7", dbits(par) == dbits(ser) && err < 1e-7);
            metric("fp_pi_cycles_1hart", cs); metric("fp_pi_cycles_allharts", cp);
        }
        barrier();
    }
#endif

    // 2. atomics: every hart does 500 amoadd
    for (int i = 0; i < 500; i++) __atomic_fetch_add(&amo_counter, 1, __ATOMIC_RELAXED);
    barrier();
    if (h == 0) report("AMOADD from all harts (count exact)", amo_counter == 500 * NH);

    // 3. LR/SC mutual exclusion on a plain counter
    for (int i = 0; i < 100; i++) { lrsc_lock(&lrsc_lk); plain_counter = plain_counter + 1; lrsc_unlock(&lrsc_lk); }
    barrier();
    if (h == 0) report("LR/SC spinlock mutual exclusion", plain_counter == 100 * NH);

    // 4. misaligned access in hardware
    if (h == 0) report("Misaligned load/store (hardware split)", misaligned_test());

    // 5. traps: ecall + illegal instruction
    if (h == 0) {
        __asm__ volatile("ecall");
        __asm__ volatile(".word 0x00000000");
        report("Exceptions: ecall + illegal instruction", ecall_cnt == 1 && ill_cnt == 1 && last_cause == 2);
    }
    barrier();

    // 6. inter-processor interrupts (CLINT msip)
    csrs(mie, 1u << 3); csrs(mstatus, 1u << 3);
    barrier();
    if (h == 0) for (int t = 1; t < NH; t++) CLINT_MSIP(t) = 1;
    if (h != 0) while (ipi_cnt[h] == 0) ;
    barrier();
    if (h == 0) { int ok = 1; for (int t = 1; t < NH; t++) ok &= ipi_cnt[t] == 1; report("Inter-processor interrupts", ok); }

    // 7. timer interrupts, one per hart at a different time
    u32 now = CLINT_TIMELO;
    CLINT_CMPLO(h) = now + 300 + 150 * h; CLINT_CMPHI(h) = 0;
    csrs(mie, 1u << 7);
    while (tmr_cnt[h] == 0) ;
    csrc(mie, 1u << 7);
    barrier();
    if (h == 0) { int ok = 1; for (int t = 0; t < NH; t++) ok &= tmr_cnt[t] == 1; report("Timer interrupts (all harts)", ok); }
    csrc(mstatus, 1u << 3);

    // 8. parallel speed-up: sum 6000 numbers on 1 hart vs all harts
    if (h == 0) { for (int i = 0; i < 6000; i++) sum_data[i] = rand_() >> 12; }
    barrier();
    u32 single = 0;
    if (h == 0) { u32 t0 = csrr(mcycle); for (int i = 0; i < 6000; i++) single += sum_data[i]; dbg_t1 = csrr(mcycle) - t0; }
    barrier();
    u32 t0 = csrr(mcycle);
    { int r0, r1; rows_for(h, 6000, &r0, &r1); u32 part = 0; for (int i = r0; i < r1; i++) part += sum_data[i];
      __atomic_fetch_add(&sum_total, part, __ATOMIC_RELAXED); }
    barrier();
    if (h == 0) {
        dbg_t6 = csrr(mcycle) - t0;
        report("Parallel sum across all harts == single-hart sum", sum_total == single);
        metric("sum_cycles_1hart", dbg_t1); metric("sum_cycles_allharts", dbg_t6);
    }

    // 9. DMA copy RAM -> RAM (8 KB) while other harts keep computing
    if (h == 0) {
        for (int i = 0; i < 2048; i++) { dma_src[i] = rand_(); dma_dst[i] = 0; }
        DMA[0] = (u32)dma_src; DMA[1] = (u32)dma_dst; DMA[2] = 8192; DMA[3] = 1;
        while (DMA[4] & 1) ;
        int ok = 1; for (int i = 0; i < 2048; i++) ok &= dma_dst[i] == dma_src[i];
        report("DMA 8 KB copy RAM->RAM", ok);
        metric("dma_8kb_cycles", DMA[6]);
    } else { volatile u32 x = 0; for (int i = 0; i < 300; i++) x += i; }
    barrier();

    // 10. NPU: several shapes, reference computed in parallel by all harts
    static const int shapes[4][5] = { {8, 8, 8, 0, 0}, {13, 7, 29, 0, 0}, {32, 32, 32, 2, 1}, {64, 64, 64, 4, 1} };
    for (int s = 0; s < 4; s++) {
        int M = shapes[s][0], N = shapes[s][1], K = shapes[s][2], sh = shapes[s][3], relu = shapes[s][4];
        if (h == 0) {
            for (int i = 0; i < M * K; i++) mat_a[i] = (s8)(rand_() >> 24);
            for (int i = 0; i < K * N; i++) mat_b[i] = (s8)(rand_() >> 24);
            npu_errors = 0;
            npu_load(M, N, K, s >= 2);
            npu_run(M, N, K, sh, relu);
        }
        barrier();
        int r0, r1; rows_for(h, M, &r0, &r1);
        npu_ref_rows(M, N, K, sh, relu, r0, r1);
        npu_check_rows(M, N, r0, r1);
        barrier();
        if (h == 0) {
            static char nm[] = "NPU int8 matmul MxNxK = __x__x__";
            int p = 24;
            nm[p] = '0' + M / 10; nm[p+1] = '0' + M % 10; nm[p+3] = '0' + N / 10; nm[p+4] = '0' + N % 10;
            nm[p+6] = '0' + K / 10; nm[p+7] = '0' + K % 10;
            report(nm, npu_errors == 0);
            if (s == 2) metric("npu_32x32x32_cycles", NPU[7]);
            if (s == 3) { metric("npu_64x64x64_cycles", NPU[7]); metric("npu_64x64x64_macs", NPU[8]); }
        }
        barrier();
    }
    // CPU baseline for the same 32x32x32 job on one P-core
    if (h == 0) {
        for (int i = 0; i < 32 * 32; i++) { mat_a[i] = (s8)(rand_() >> 24); mat_b[i] = (s8)(rand_() >> 24); }
        u32 c0 = csrr(mcycle); npu_ref_rows(32, 32, 32, 0, 0, 0, 32); metric("cpu_32x32x32_cycles", csrr(mcycle) - c0);
    }
    barrier();

    // 11. GPU: draw the scene, verify every pixel against a software renderer
    if (h == 0) {
        for (int i = 0; i < NSCENE; i++) gpu_issue(&scene[i]);
        metric("gpu_pixels", GPU[11]); metric("gpu_cycles", GPU[12]);
    }
    {
        int r0, r1; rows_for(h, FB_H, &r0, &r1);
        for (int i = 0; i < NSCENE; i++) sw_draw(&scene[i], r0, r1);
        barrier();
        int e = 0;
        for (int y = r0; y < r1; y++) for (int x = 0; x < FB_W; x += 2) {
            u32 wv = VRAM[(y * FB_W + x) >> 1];
            if ((u16)wv != fb_ref[y * FB_W + x] || (u16)(wv >> 16) != fb_ref[y * FB_W + x + 1]) e++;
        }
        __atomic_fetch_add(&gpu_errors, e, __ATOMIC_RELAXED);
    }
    barrier();
    if (h == 0) report("GPU frame bit-exact vs software rasterizer (19200 px)", gpu_errors == 0);

    // 12. branch prediction on patterned branches, all cores at once
    bp_work(h);
    barrier();
    if (h == 0) {
        int hp = (int)SYS_NX, he = (int)(SYS_NX + SYS_NP);
        report("Super-core predictor learns patterned branches (<2% miss)", bp_miss[0] * 50 < bp_br[0]);
        metric("bp_x_branches", bp_br[0]);  metric("bp_x_mispredicts", bp_miss[0]);
        metric("bp_p_branches", bp_br[hp]); metric("bp_p_mispredicts", bp_miss[hp]);
        metric("bp_e_branches", bp_br[he]); metric("bp_e_mispredicts", bp_miss[he]);
        metric("bp8_x_branches", bp8_br[0]);  metric("bp8_x_mispredicts", bp8_miss[0]);
        metric("bp8_p_branches", bp8_br[hp]); metric("bp8_p_mispredicts", bp8_miss[hp]);
        metric("bp8_e_branches", bp8_br[he]); metric("bp8_e_mispredicts", bp8_miss[he]);
    }
    barrier();

    // 13. benchmark on every core at once: P-cores vs E-cores
    {
        bench();                                            // warm-up run
        u32 c0 = csrr(mcycle), i0 = csrr(minstret), b0 = csrr(0xB03), m0 = csrr(0xB04), d0 = csrr(0xB09);
        bench_out[h] = bench();
        bench_dual[h] = csrr(0xB09) - d0;
        bench_cyc[h] = csrr(mcycle) - c0; bench_ins[h] = csrr(minstret) - i0;
        bench_br[h] = csrr(0xB03) - b0; bench_miss[h] = csrr(0xB04) - m0;
    }
    barrier();
    if (h == 0) {
        int ok = 1; for (int t = 1; t < NH; t++) ok &= bench_out[t] == bench_out[0];
        report("Benchmark result identical on all cores", ok);
        int hp = (int)SYS_NX, he = (int)(SYS_NX + SYS_NP);
        metric("bench_x_cycles", bench_cyc[0]);  metric("bench_x_instret", bench_ins[0]);
        metric("bench_x_branches", bench_br[0]); metric("bench_x_mispredicts", bench_miss[0]);
        metric("bench_x_dual_cycles", bench_dual[0]);
        metric("bench_p_cycles", bench_cyc[hp]);  metric("bench_p_instret", bench_ins[hp]);
        metric("bench_p_branches", bench_br[hp]); metric("bench_p_mispredicts", bench_miss[hp]);
        metric("bench_e_cycles", bench_cyc[he]);  metric("bench_e_instret", bench_ins[he]);
        metric("bench_e_branches", bench_br[he]); metric("bench_e_mispredicts", bench_miss[he]);
        metric("fabric_conflict_cycles", SYS_CONFL);
        puts_("\nSOC TESTS: PASS "); putu(n_pass); puts_(" FAIL "); putu(n_fail); putc_('\n');
        SYS_POWER = n_fail;
    }
    while (1) __asm__ volatile("wfi");
}
