// ============================================================================
//  fpbench.c — floating-point kernels for Fusion (hart 0 runs, others sleep)
//  Built twice: soft-float (rv64imac, libgcc) and hard-float (rv64imafdc).
//  Both builds must print the SAME checksum: libgcc's soft-float is an
//  independent IEEE-754 implementation, so this cross-checks the FPU on real code.
//  Compiled with -ffp-contract=off so neither build fuses a*b+c.
// ============================================================================
#include <stdint.h>
typedef uint32_t u32; typedef uint64_t u64; typedef int64_t s64;
#define REG32(a)   (*(volatile u32 *)(a))
#define SYS_PUTC   REG32(0x10000000)
#define SYS_POWER  REG32(0x10000004)
static inline u64 cyc(void) { u64 v; __asm__ volatile("csrr %0, mcycle" : "=r"(v)); return v; }
static void putc_(char c) { SYS_PUTC = (u32)c; }
static void puts_(const char *s) { while (*s) putc_(*s++); }
static void putu(u64 v) { char b[21]; int i = 0; do { b[i++] = '0' + v % 10; v /= 10; } while (v); while (i) putc_(b[--i]); }
static void puthex(u64 v) { for (int i = 60; i >= 0; i -= 4) putc_("0123456789abcdef"[(v >> i) & 15]); }
static u64 bits(double x) { u64 v; __builtin_memcpy(&v, &x, 8); return v; }
void *memset(void *d, int c, unsigned long n) { char *p = d; while (n--) *p++ = (char)c; return d; }
void *memcpy(void *d, const void *s, unsigned long n) { char *p = d; const char *q = s; while (n--) *p++ = *q++; return d; }
void __attribute__((interrupt("machine"), aligned(4))) trap_handler(void) { puts_("TRAP\n"); SYS_POWER = 99; for (;;) ; }

static u64 seed = 88172645463325252ull;
static double rnd(void) { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; return (double)(s64)(seed >> 11) / 9007199254740992.0 - 0.5; }

#define N1 1024
#define NM 24
static double X[N1], Y[N1], A[NM][NM], B[NM][NM], C[NM][NM], L[NM][NM + 1], xs[NM];
static u64 sum_cycles, sum_flops, check;

static void report(const char *name, u64 c, u64 flops, double result) {
    puts_("FPB kernel="); puts_(name); puts_(" cycles="); putu(c); puts_(" flops="); putu(flops);
    puts_(" result="); puthex(bits(result)); putc_('\n');
    sum_cycles += c; sum_flops += flops; check = (check * 31) ^ bits(result);
}

static double k_daxpy(void) {                         // y = a*x + y, 4 passes
    double a = 1.0000001;
    for (int r = 0; r < 4; r++) for (int i = 0; i < N1; i++) Y[i] = a * X[i] + Y[i];
    return Y[7] + Y[N1 - 3];
}
static double k_dot(void) { double s = 0; for (int i = 0; i < N1; i++) s += X[i] * Y[i]; return s; }
static double k_gemm(void) {
    for (int i = 0; i < NM; i++) for (int j = 0; j < NM; j++) {
        double s = 0; for (int k = 0; k < NM; k++) s += A[i][k] * B[k][j]; C[i][j] = s; }
    return C[3][5] + C[NM - 1][NM - 2];
}
static double k_lu(void) {                            // Gaussian elimination, partial pivoting; returns residual
    for (int i = 0; i < NM; i++) { double s = 0; for (int j = 0; j < NM; j++) { L[i][j] = A[i][j] + (i == j ? 4.0 : 0.0); s += L[i][j]; } L[i][NM] = s; }
    for (int k = 0; k < NM; k++) {
        int p = k; double mx = L[k][k] < 0 ? -L[k][k] : L[k][k];
        for (int i = k + 1; i < NM; i++) { double v = L[i][k] < 0 ? -L[i][k] : L[i][k]; if (v > mx) { mx = v; p = i; } }
        if (p != k) for (int j = k; j <= NM; j++) { double t = L[k][j]; L[k][j] = L[p][j]; L[p][j] = t; }
        for (int i = k + 1; i < NM; i++) { double f = L[i][k] / L[k][k]; for (int j = k; j <= NM; j++) L[i][j] -= f * L[k][j]; }
    }
    for (int i = NM - 1; i >= 0; i--) { double s = L[i][NM]; for (int j = i + 1; j < NM; j++) s -= L[i][j] * xs[j]; xs[i] = s / L[i][i]; }
    double r = 0; for (int i = 0; i < NM; i++) { double e = xs[i] - 1.0; r += e < 0 ? -e : e; }   // exact solution = all ones
    return r;
}
static double nsqrt(double v) { double x = v > 1 ? v : 1; for (int i = 0; i < 6; i++) x = 0.5 * (x + v / x); return x; }
static double k_sqrt(void) { double s = 0; for (int i = 0; i < 128; i++) s += nsqrt(1.0 + i * 0.75); return s; }
static double k_pi(void) {
    double acc = 0.0, h = 1.0 / 1024;
    for (int i = 0; i < 1024; i++) { double x = (i + 0.5) * h; acc += 4.0 / (1.0 + x * x); }
    return acc * h;
}

void hart_main(int h) {
    if (h != 0) return;
    for (int i = 0; i < N1; i++) { X[i] = rnd(); Y[i] = rnd(); }
    for (int i = 0; i < NM; i++) for (int j = 0; j < NM; j++) { A[i][j] = rnd(); B[i][j] = rnd(); }
#ifdef __riscv_flen
    puts_("FPB build=hard-float\n");
#else
    puts_("FPB build=soft-float\n");
#endif
    u64 t; double r;
    t = cyc(); r = k_daxpy(); report("daxpy", cyc() - t, 2ull * 4 * N1, r);
    t = cyc(); r = k_dot();   report("dot",   cyc() - t, 2ull * N1, r);
    t = cyc(); r = k_gemm();  report("dgemm24", cyc() - t, 2ull * NM * NM * NM, r);
    t = cyc(); r = k_lu();    report("lu24_solve", cyc() - t, 2ull * NM * NM * NM / 3 + 2ull * NM * NM, r);
    t = cyc(); r = k_sqrt();  report("newton_sqrt", cyc() - t, 128ull * (6 * 3 + 3), r);
    t = cyc(); r = k_pi();    report("pi_integral", cyc() - t, 1024ull * 6, r);
    puts_("FPB total cycles="); putu(sum_cycles); puts_(" flops="); putu(sum_flops);
    puts_(" checksum="); puthex(check); putc_('\n');
    SYS_POWER = 0;
}
