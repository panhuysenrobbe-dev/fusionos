// ============================================================================
//  vecbench.c — scalar vs vector (RVV subset) kernels on a Fusion big core
//  Each kernel runs as plain scalar C (compiled with -fno-tree-vectorize, so no
//  vector instructions) and as a hand-written vector loop; the results must match.
//  Prints: VB kernel=<name> scalar=<clocks> vector=<clocks> ok=<1|0>
// ============================================================================
#include <stdint.h>
typedef uint8_t u8; typedef uint32_t u32; typedef int32_t s32; typedef uint64_t u64;
#define REG32(a)   (*(volatile u32 *)(a))
#define SYS_PUTC   REG32(0x10000000)
#define SYS_POWER  REG32(0x10000004)
static inline u64 cyc(void) { u64 v; __asm__ volatile("csrr %0, mcycle" : "=r"(v)); return v; }
static void putc_(char c) { SYS_PUTC = (u32)c; }
static void puts_(const char *s) { while (*s) putc_(*s++); }
static void putu(u64 v) { char b[21]; int i = 0; do { b[i++] = '0' + v % 10; v /= 10; } while (v); while (i) putc_(b[--i]); }
void *memset(void *d, int c, unsigned long n) { char *p = d; while (n--) *p++ = (char)c; return d; }
void __attribute__((interrupt("machine"), aligned(4))) trap_handler(void) { puts_("TRAP\n"); SYS_POWER = 99; for (;;) ; }

static u64 seed = 0x9E3779B97F4A7C15ull;
static u32 rnd(void) { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; return (u32)(seed >> 17); }

#define NB 8192
#define NI 2048
#define NM 32
static u8  src[NB] __attribute__((aligned(64))), dst1[NB] __attribute__((aligned(64))), dst2[NB] __attribute__((aligned(64)));
static s32 a[NI] __attribute__((aligned(64))), b[NI] __attribute__((aligned(64))), c1[NI], c2[NI];
static s32 A[NM][NM], B[NM][NM], C1[NM][NM], C2[NM][NM];
static u64 tot_s, tot_v; static int all_ok = 1;

static void report(const char *n, u64 s, u64 v, int ok) {
    puts_("VB kernel="); puts_(n); puts_(" scalar="); putu(s); puts_(" vector="); putu(v); puts_(" ok="); putu(ok); putc_('\n');
    tot_s += s; tot_v += v; all_ok &= ok;
}
static int same(const void *x, const void *y, unsigned long n) {
    const u8 *p = x, *q = y; for (unsigned long i = 0; i < n; i++) if (p[i] != q[i]) return 0; return 1;
}

// ---------------- scalar kernels
static void __attribute__((noinline)) s_copy(u64 *d, const u64 *s, int n) { for (int i = 0; i < n; i++) d[i] = s[i]; }
static void __attribute__((noinline)) s_add(s32 *c, const s32 *x, const s32 *y, int n) { for (int i = 0; i < n; i++) c[i] = x[i] + y[i]; }
static s32  __attribute__((noinline)) s_dot(const s32 *x, const s32 *y, int n) { s32 s = 0; for (int i = 0; i < n; i++) s += x[i] * y[i]; return s; }
static void __attribute__((noinline)) s_thr(u8 *d, const u8 *s, int n) { for (int i = 0; i < n; i++) d[i] = s[i] > 128 ? 255 : 0; }
static void __attribute__((noinline)) s_mm(void) {
    for (int i = 0; i < NM; i++) for (int j = 0; j < NM; j++) { s32 s = 0; for (int k = 0; k < NM; k++) s += A[i][k] * B[k][j]; C1[i][j] = s; }
}

// ---------------- vector kernels (strip-mined with vsetvli)
static void __attribute__((noinline)) v_copy(u8 *d, const u8 *s, long n) {
    __asm__ volatile(
        "1: vsetvli t0, %2, e8, m8, ta, ma\n"
        "   vle8.v v8, (%1)\n"
        "   vse8.v v8, (%0)\n"
        "   add %0, %0, t0\n   add %1, %1, t0\n   sub %2, %2, t0\n"
        "   bnez %2, 1b\n" : "+r"(d), "+r"(s), "+r"(n) : : "t0", "v8", "v9", "v10", "v11", "v12", "v13", "v14", "v15", "memory");
}
static void __attribute__((noinline)) v_add(s32 *c, const s32 *x, const s32 *y, long n) {
    __asm__ volatile(
        "1: vsetvli t0, %3, e32, m8, ta, ma\n"
        "   vle32.v v8, (%1)\n   vle32.v v16, (%2)\n   vadd.vv v8, v8, v16\n   vse32.v v8, (%0)\n"
        "   slli t1, t0, 2\n   add %0, %0, t1\n   add %1, %1, t1\n   add %2, %2, t1\n   sub %3, %3, t0\n"
        "   bnez %3, 1b\n" : "+r"(c), "+r"(x), "+r"(y), "+r"(n) : : "t0", "t1", "v8", "v9", "v10", "v11", "v12", "v13", "v14", "v15",
        "v16", "v17", "v18", "v19", "v20", "v21", "v22", "v23", "memory");
}
static s32 __attribute__((noinline)) v_dot(const s32 *x, const s32 *y, long n) {
    s32 r;
    __asm__ volatile(
        "   vsetvli t0, zero, e32, m4, ta, ma\n   vmv.v.i v24, 0\n"            // 32 partial sums
        "1: vsetvli t0, %3, e32, m4, tu, ma\n"
        "   vle32.v v8, (%1)\n   vle32.v v16, (%2)\n   vmacc.vv v24, v8, v16\n"
        "   slli t1, t0, 2\n   add %1, %1, t1\n   add %2, %2, t1\n   sub %3, %3, t0\n"
        "   bnez %3, 1b\n"
        "   vsetvli t0, zero, e32, m4, ta, ma\n   vmv.v.i v28, 0\n   vredsum.vs v28, v24, v28\n   vmv.x.s %0, v28\n"
        : "=r"(r), "+r"(x), "+r"(y), "+r"(n) : : "t0", "t1", "v8", "v9", "v10", "v11", "v16", "v17", "v18", "v19",
        "v24", "v25", "v26", "v27", "v28", "v29", "v30", "v31", "memory");
    return r;
}
static void __attribute__((noinline)) v_thr(u8 *d, const u8 *s, long n) {
    __asm__ volatile(
        "1: vsetvli t0, %2, e8, m8, ta, ma\n"
        "   vle8.v v8, (%1)\n   vmsgtu.vx v0, v8, %3\n   vmv.v.i v16, 0\n   vmerge.vim v16, v16, -1, v0\n   vse8.v v16, (%0)\n"
        "   add %0, %0, t0\n   add %1, %1, t0\n   sub %2, %2, t0\n"
        "   bnez %2, 1b\n" : "+r"(d), "+r"(s), "+r"(n) : "r"(128L) : "t0", "v0", "v8", "v9", "v10", "v11", "v12", "v13", "v14", "v15",
        "v16", "v17", "v18", "v19", "v20", "v21", "v22", "v23", "memory");
}
static void __attribute__((noinline)) v_mm(void) {
    // C[i][:] = sum_k A[i][k] * B[k][:]; a row of 32 int32 is one e32/m4 register group
    for (int i = 0; i < NM; i++) {
        const s32 *ar = A[i];
        __asm__ volatile(
            "   li t0, 32\n   vsetvli t0, t0, e32, m4, ta, ma\n   vmv.v.i v24, 0\n"
            "   mv t2, %1\n   li t3, 32\n"
            "1: lw t4, 0(%0)\n   vle32.v v8, (t2)\n   vmacc.vx v24, t4, v8\n"
            "   addi %0, %0, 4\n   addi t2, t2, 128\n   addi t3, t3, -1\n   bnez t3, 1b\n"
            "   vse32.v v24, (%2)\n"
            : "+r"(ar) : "r"(&B[0][0]), "r"(&C2[i][0]) : "t0", "t2", "t3", "t4", "v8", "v9", "v10", "v11", "v24", "v25", "v26", "v27", "memory");
    }
}

void hart_main(long hart) {
    if (hart) for (;;) __asm__ volatile("wfi");
    __asm__ volatile("li t0, 0x200\n csrs mstatus, t0" ::: "t0");      // mstatus.VS = Initial
    for (int i = 0; i < NB; i++) src[i] = (u8)rnd();
    for (int i = 0; i < NI; i++) { a[i] = (s32)rnd() >> 8; b[i] = (s32)rnd() >> 8; }
    for (int i = 0; i < NM; i++) for (int j = 0; j < NM; j++) { A[i][j] = (s32)(rnd() % 2001) - 1000; B[i][j] = (s32)(rnd() % 2001) - 1000; }
    u64 t0, t1, t2; s32 r1, r2;

    t0 = cyc(); s_copy((u64 *)dst1, (const u64 *)src, NB / 8); t1 = cyc(); v_copy(dst2, src, NB); t2 = cyc();
    report("memcpy_8KB", t1 - t0, t2 - t1, same(dst1, src, NB) && same(dst2, src, NB));
    t0 = cyc(); s_add(c1, a, b, NI); t1 = cyc(); v_add(c2, a, b, NI); t2 = cyc();
    report("add_int32_2048", t1 - t0, t2 - t1, same(c1, c2, sizeof c1));
    t0 = cyc(); r1 = s_dot(a, b, NI); t1 = cyc(); r2 = v_dot(a, b, NI); t2 = cyc();
    report("dot_int32_2048", t1 - t0, t2 - t1, r1 == r2);
    t0 = cyc(); s_thr(dst1, src, NB); t1 = cyc(); v_thr(dst2, src, NB); t2 = cyc();
    report("threshold_u8_8KB", t1 - t0, t2 - t1, same(dst1, dst2, NB));
    t0 = cyc(); s_mm(); t1 = cyc(); v_mm(); t2 = cyc();
    report("matmul_int32_32", t1 - t0, t2 - t1, same(C1, C2, sizeof C1));
    puts_("VB total scalar="); putu(tot_s); puts_(" vector="); putu(tot_v); puts_(" ok="); putu(all_ok); putc_('\n');
    SYS_POWER = all_ok ? 0 : 1;
    for (;;) ;
}
