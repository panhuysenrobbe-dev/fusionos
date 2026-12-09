// gemv_test.c — INT8 GEMV on the DEEPX-style NPU subsystem (dedicated LPDDR5X channel + hardwired GEMV + PIM)
//   small cases: CPU writes W, x, bias into NPU memory, the NPU computes, the CPU checks against its own software
//   GEMV (normal mode and, when built with PIM_SIM, PIM mode)
//   big case (4096 x 4096, 16 MB of weights): preloaded with +npxhex= (tools/gemv_gen.py); normal and PIM results
//   must be identical; hashes are checked against Python by tools/gemv_report.py
//   CPU baseline: the same GEMV in software on this core, from RAM (512 MB builds)
// Exit code = number of failed checks.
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
static uint64_t cycles(void) { uint64_t c; __asm__ volatile("csrr %0, mcycle" : "=r"(c)); return c; }
static int fails;
static void check(const char *w, uint32_t got, uint32_t want) {
    if (got != want) { puts_("  FAIL "); puts_(w); puts_(": got "); putx(got); puts_(" want "); putx(want); puts_("\n"); fails++; }
}

// deterministic test data, recomputed instead of stored
static int8_t  wv(uint32_t s, uint32_t i, uint32_t j) { uint32_t h = (i * 2654435761u) ^ (j * 40503u) ^ s; h ^= h >> 13; h *= 0x5bd1e995u; h ^= h >> 15; return (int8_t)h; }
static int8_t  xv(uint32_t s, uint32_t j) { return wv(s ^ 0x9e37u, 7777, j); }
static int32_t bv(uint32_t s, uint32_t i) { return (int32_t)(wv(s ^ 0x51u, i, 3)) * 37 - 900; }

static int32_t post(int64_t a, uint32_t fl) {
    int32_t x = (int32_t)a;
    uint32_t sh = fl & 31;
    if (sh) x = (x + (1 << (sh - 1))) >> sh;
    if ((fl & (1 << 9)) && x < 0) x = 0;
    return x;
}
static uint32_t npx_run(uint32_t w, uint32_t ws, uint32_t x, uint32_t y, uint32_t b, uint32_t m, uint32_t n, uint32_t fl, int pim) {
    R32(NPX + 0x08) = w; R32(NPX + 0x0C) = ws; R32(NPX + 0x10) = x; R32(NPX + 0x14) = y; R32(NPX + 0x18) = b;
    R32(NPX + 0x1C) = m; R32(NPX + 0x20) = n; R32(NPX + 0x24) = fl;
    R32(NPX + 0x00) = 1 | (pim ? 2 : 0);
    uint32_t st;
    while ((st = R32(NPX + 0x04)) & 1) ;
    return st;
}
static void report(const char *name, uint32_t hash) {
    puts_("GEMV name="); puts_(name);
    static const char *k[] = {"cycles", "rd", "wr", "act", "conf", "ref", "mac", "pops", "pbytes"};
    for (int i = 0; i < 9; i++) { puts_(" "); puts_(k[i]); puts_("="); putd(R32(NPX + 0x28 + 4 * i)); }
    puts_(" hash="); putx(hash); puts_("\n");
}
static uint32_t fnv(uint32_t addr, uint32_t words) {
    uint32_t h = 0x811C9DC5u;
    for (uint32_t i = 0; i < words; i++) h = (h ^ R32(addr + 4 * i)) * 0x01000193u;
    return h;
}

// ---- FP8 E4M3 reference (same definition as the engine and tools/fp8ref.py): exact sum in 2^-18 units, one rounding
static int32_t dec8(uint8_t v) {
    uint32_t e = (v >> 3) & 15, m = v & 7;
    int32_t mag = e ? (int32_t)((8 + m) << (e - 1)) : (int32_t)m;
    return (v & 0x80) ? -mag : mag;
}
static int isnan8(uint8_t v) { return (v & 0x7F) == 0x7F; }
static uint64_t rne(uint64_t a, int r) {
    if (r <= 0) return a << -r;
    uint64_t q = a >> r, rem = a & ((1ull << r) - 1), half = 1ull << (r - 1);
    return (rem > half || (rem == half && (q & 1))) ? q + 1 : q;
}
static int msb(uint64_t a) { int p = -1; while (a) { a >>= 1; p++; } return p; }
static uint32_t to_f32(int64_t S, int sh) {
    if (!S) return 0;
    uint32_t sg = S < 0; uint64_t a = S < 0 ? -S : S; int p = msb(a), e = p - 18 - sh + 127;
    uint64_t m = rne(a, p - 23);
    if (m == (1ull << 24)) { m >>= 1; e++; }
    return sg << 31 | (uint32_t)e << 23 | (uint32_t)(m & 0x7FFFFF);
}
static uint8_t to_f8(int64_t S, int sh) {
    if (!S) return 0;
    uint32_t sg = S < 0; uint64_t a = S < 0 ? -S : S; int p = msb(a), eu = p - 18 - sh; uint32_t mag;
    if (eu >= -6) {
        uint64_t m = rne(a, p - 3);
        if (m == 16) { m = 8; eu++; }
        int E = eu + 7;
        mag = (E > 15 || (E == 15 && (m & 7) == 7)) ? 0x7E : (uint32_t)(E << 3 | (m & 7));
    } else mag = (uint32_t)rne(a, 9 + sh);
    return mag ? (uint8_t)(sg << 7 | mag) : 0;
}
// rmode 0: any non-NaN E4M3 byte; rmode 1 ("range"): row i has exponent field i % 15 and x has 5..8, so one case covers
// subnormal, normal and saturated (448) FP8 outputs
static int rmode;
static uint8_t w8v(uint32_t s, uint32_t i, uint32_t j) {
    uint8_t b = (uint8_t)wv(s, i, j);
    if (rmode) return (b & 0x87) | ((i % 15) << 3);
    return isnan8(b) ? b ^ 1 : b;
}
static uint8_t x8v(uint32_t s, uint32_t j) {
    uint8_t b = (uint8_t)xv(s, j);
    if (rmode) return (b & 0x87) | ((((b >> 3) & 3) + 5) << 3);
    return isnan8(b) ? b ^ 1 : b;
}
static uint32_t wantf[64];
// FP8 case: CPU writes E4M3 data (optionally one NaN), runs normal (and PIM), checks bit-exact against its own reference
static void small8(const char *name, uint32_t seed, uint32_t m, uint32_t n, uint32_t ws, uint32_t fl, int pimok, int nanrow) {
    uint32_t W = NMEM, X = NMEM + 0x100000, Y = NMEM + 0x110000;
    fl |= 1 << 11;
    for (uint32_t i = 0; i < m; i++)
        for (uint32_t j = 0; j < n; j += 8) {
            uint64_t d = 0;
            for (int k = 0; k < 8; k++) d |= (uint64_t)((nanrow == (int)i && j + k == 5) ? 0x7F : w8v(seed, i, j + k)) << (8 * k);
            *(volatile uint64_t *)(uintptr_t)(W + i * ws + j) = d;
        }
    for (uint32_t j = 0; j < n; j++) R8(X + j) = x8v(seed, j);
    for (uint32_t i = 0; i < m; i++) {
        int64_t S = 0;
        for (uint32_t j = 0; j < n; j++) S += (int64_t)dec8(w8v(seed, i, j)) * dec8(x8v(seed, j));
        if ((fl & (1 << 9)) && S < 0) S = 0;
        int nan = nanrow == (int)i;
        wantf[i] = (fl & (1 << 8)) ? (nan ? 0x7F : to_f8(S, fl & 31)) : (nan ? 0x7FC00000u : to_f32(S, fl & 31));
    }
    for (int pim = 0; pim <= pimok; pim++) {
        for (uint32_t i = 0; i < m; i++) R32(Y + 4 * i) = 0xDEADBEEF;
        check(pim ? "FP8 PIM status" : "FP8 status", npx_run(W, ws, X, Y, 0, m, n, fl, pim) & 6, 2);
        uint32_t bad = 0, h = 0x811C9DC5u;
        for (uint32_t i = 0; i < m; i++) {
            uint32_t got = (fl & (1 << 8)) ? R8(Y + i) : R32(Y + 4 * i);
            bad += got != wantf[i];
            h = (h ^ got) * 0x01000193u;
        }
        check(name, bad, 0);
        char nm[40]; int p = 0; for (const char *c = name; *c; c++) nm[p++] = *c;
        if (pim) { nm[p++] = '_'; nm[p++] = 'p'; nm[p++] = 'i'; nm[p++] = 'm'; } nm[p] = 0;
        report(nm, h);
    }
}

// one small case: the CPU writes the data, runs normal (and PIM), compares with its own GEMV
static int32_t want[64];
static void small(const char *name, uint32_t seed, uint32_t m, uint32_t n, uint32_t ws, uint32_t fl, int pimok) {
    // low addresses (after the big case has run), so a 2 MB NPU memory (Icarus builds) is enough
    uint32_t W = NMEM, X = NMEM + 0x100000, B = NMEM + 0x101000, Y = NMEM + 0x110000;
    for (uint32_t i = 0; i < m; i++)
        for (uint32_t j = 0; j < n; j += 8) {
            uint64_t d = 0;
            for (int k = 0; k < 8; k++) d |= (uint64_t)(uint8_t)wv(seed, i, j + k) << (8 * k);
            *(volatile uint64_t *)(uintptr_t)(W + i * ws + j) = d;
        }
    for (uint32_t j = 0; j < n; j++) R8(X + j) = (uint8_t)xv(seed, j);
    for (uint32_t i = 0; i < m; i++) R32(B + 4 * i) = (uint32_t)bv(seed, i);
    for (uint32_t i = 0; i < m; i++) {                                 // reference, once for both modes
        int64_t a = (fl & (1 << 10)) ? bv(seed, i) : 0;
        for (uint32_t j = 0; j < n; j++) a += (int32_t)wv(seed, i, j) * xv(seed, j);
        int32_t w = post(a, fl);
        if (fl & (1 << 8)) w = w > 127 ? 127 : w < -128 ? -128 : w;
        want[i] = w;
    }
    for (int pim = 0; pim <= pimok; pim++) {
        for (uint32_t i = 0; i < m; i++) R32(Y + 4 * i) = 0xDEADBEEF;
        uint32_t st = npx_run(W, ws, X, Y, B, m, n, fl, pim);
        check(pim ? "PIM status" : "status", st & 6, 2);
        uint32_t bad = 0, h = 0x811C9DC5u;
        for (uint32_t i = 0; i < m; i++) {
            int32_t got = (fl & (1 << 8)) ? (int8_t)R8(Y + i) : (int32_t)R32(Y + 4 * i);
            bad += got != want[i];
            h = (h ^ (uint32_t)got) * 0x01000193u;
        }
        check(name, bad, 0);
        char nm[40]; int p = 0; for (const char *s = name; *s; s++) nm[p++] = *s;
        if (pim) { nm[p++] = '_'; nm[p++] = 'p'; nm[p++] = 'i'; nm[p++] = 'm'; } nm[p] = 0;
        report(nm, h);
    }
}

// W4A8 (generation 2 only): signed 4-bit weights, two per byte (low nibble = even column), int8 activations
static int32_t w4v(uint32_t s, uint32_t i, uint32_t j) { int32_t v = (uint8_t)wv(s ^ 0x4444u, i, j) & 15; return v >= 8 ? v - 16 : v; }
static void small4(const char *name, uint32_t seed, uint32_t m, uint32_t n, uint32_t ws, uint32_t fl, int pimok) {
    uint32_t W = NMEM, X = NMEM + 0x100000, B = NMEM + 0x104000, Y = NMEM + 0x110000;
    fl |= 1 << 12;
    for (uint32_t i = 0; i < m; i++)
        for (uint32_t j = 0; j < n; j += 16) {
            uint64_t d = 0;
            for (int k = 0; k < 16; k++) d |= (uint64_t)(w4v(seed, i, j + k) & 15) << (4 * k);
            *(volatile uint64_t *)(uintptr_t)(W + i * ws + j / 2) = d;
        }
    for (uint32_t j = 0; j < n; j++) R8(X + j) = (uint8_t)xv(seed, j);
    for (uint32_t i = 0; i < m; i++) R32(B + 4 * i) = (uint32_t)bv(seed, i);
    for (uint32_t i = 0; i < m; i++) {
        int64_t a = (fl & (1 << 10)) ? bv(seed, i) : 0;
        for (uint32_t j = 0; j < n; j++) a += w4v(seed, i, j) * xv(seed, j);
        int32_t w = post(a, fl);
        if (fl & (1 << 8)) w = w > 127 ? 127 : w < -128 ? -128 : w;
        want[i] = w;
    }
    for (int pim = 0; pim <= pimok; pim++) {
        for (uint32_t i = 0; i < m; i++) R32(Y + 4 * i) = 0xDEADBEEF;
        check(pim ? "W4 PIM status" : "W4 status", npx_run(W, ws, X, Y, B, m, n, fl, pim) & 6, 2);
        uint32_t bad = 0, h = 0x811C9DC5u;
        for (uint32_t i = 0; i < m; i++) {
            int32_t got = (fl & (1 << 8)) ? (int8_t)R8(Y + i) : (int32_t)R32(Y + 4 * i);
            bad += got != want[i];
            h = (h ^ (uint32_t)got) * 0x01000193u;
        }
        check(name, bad, 0);
        char nm[40]; int p = 0; for (const char *s = name; *s; s++) nm[p++] = *s;
        if (pim) { nm[p++] = '_'; nm[p++] = 'p'; nm[p++] = 'i'; nm[p++] = 'm'; } nm[p] = 0;
        report(nm, h);
    }
}

// 2:4 sparse INT4 (generation 3): per group of 4 weights two kept values (INT4) at positions p0, p1 (2 bits each)
static uint32_t sph(uint32_t s, uint32_t i, uint32_t g) { uint32_t h = (i * 2246822519u) ^ (g * 3266489917u) ^ s; h ^= h >> 15; h *= 0x2c1b3c6du; h ^= h >> 12; return h; }
static void small4s(const char *name, uint32_t seed, uint32_t m, uint32_t n, uint32_t ws, uint32_t fl, int pimok) {
    uint32_t W = NMEM, X = NMEM + 0x100000, B = NMEM + 0x104000, Y = NMEM + 0x110000, nb = (n + 79) / 80;
    fl |= (1 << 12) | (1 << 13);
    for (uint32_t i = 0; i < m; i++)
        for (uint32_t b = 0; b < nb; b++) {
            uint8_t by[32] = {0};
            for (uint32_t e = 0; e < 20; e++) {
                uint32_t h = sph(seed, i, b * 20 + e);
                by[3 * (e / 2) + e % 2] = (uint8_t)h;                                    // two INT4 values
                by[3 * (e / 2) + 2] |= (uint8_t)(((h >> 8) & 15) << (4 * (e % 2)));      // two positions
            }
            for (int k = 0; k < 4; k++) {
                uint64_t d = 0; for (int q = 0; q < 8; q++) d |= (uint64_t)by[8 * k + q] << (8 * q);
                *(volatile uint64_t *)(uintptr_t)(W + i * ws + b * 32 + 8 * k) = d;
            }
        }
    for (uint32_t j = 0; j < n; j++) R8(X + j) = (uint8_t)xv(seed, j);
    for (uint32_t i = 0; i < m; i++) R32(B + 4 * i) = (uint32_t)bv(seed, i);
    for (uint32_t i = 0; i < m; i++) {
        int64_t a = (fl & (1 << 10)) ? bv(seed, i) : 0;
        for (uint32_t g = 0; g < n / 4; g++) {
            uint32_t h = sph(seed, i, g);
            int32_t v0 = h & 15, v1 = (h >> 4) & 15; v0 = v0 >= 8 ? v0 - 16 : v0; v1 = v1 >= 8 ? v1 - 16 : v1;
            a += v0 * xv(seed, g * 4 + ((h >> 8) & 3)) + v1 * xv(seed, g * 4 + ((h >> 10) & 3));
        }
        int32_t w = post(a, fl);
        if (fl & (1 << 8)) w = w > 127 ? 127 : w < -128 ? -128 : w;
        want[i] = w;
    }
    for (int pim = 0; pim <= pimok; pim++) {
        for (uint32_t i = 0; i < m; i++) R32(Y + 4 * i) = 0xDEADBEEF;
        check(pim ? "W4S PIM status" : "W4S status", npx_run(W, ws, X, Y, B, m, n, fl, pim) & 6, 2);
        uint32_t bad = 0, h = 0x811C9DC5u;
        for (uint32_t i = 0; i < m; i++) {
            int32_t got = (fl & (1 << 8)) ? (int8_t)R8(Y + i) : (int32_t)R32(Y + 4 * i);
            bad += got != want[i];
            h = (h ^ (uint32_t)got) * 0x01000193u;
        }
        check(name, bad, 0);
        char nm[40]; int p = 0; for (const char *s = name; *s; s++) nm[p++] = *s;
        if (pim) { nm[p++] = '_'; nm[p++] = 'p'; nm[p++] = 'i'; nm[p++] = 'm'; } nm[p] = 0;
        report(nm, h);
    }
}

void trap_handler(void) { puts_("unexpected trap\n"); R32(SYS + 4) = 99; for (;;) ; }

void hart_main(int hart) {
    if (hart) for (;;) ;
    uint32_t st0 = R32(NPX + 0x04), cfg = R32(NPX + 0x4C);
    int pimok = (st0 >> 3) & 1;
    puts_("\ngemv_test: NPU memory "); putd(cfg >> 16); puts_(" MB, "); putd(cfg & 255); puts_(" MAC lanes, ");
    putd((cfg >> 8) & 255); puts_(" banks, PIM "); puts_(pimok ? "on\n" : "off\n");
    uint32_t cfg2 = R32(NPX + 0x50), gen = (cfg2 >> 8) & 255;
    if (gen < 2) gen = 1;
    puts_("NPXGEN gen="); putd(gen); puts_(" channels="); putd(gen >= 2 ? (cfg2 & 255) : 1); puts_(" zhbm="); putd((cfg2 >> 16) & 1); puts_("\n");

    // parameter checks: N not a multiple of 32; PIM layout (generation 1: stride not a 2 KB multiple; generation 2
    // takes any 32-byte layout)
    check("error on N=33", npx_run(NMEM, 64, NMEM + 0x100000, NMEM + 0x110000, 0, 8, 33, 0, 0) & 6, 6);
    if (gen < 2) check("error on PIM layout", npx_run(NMEM, 64, NMEM + 0x100000, NMEM + 0x110000, 0, 8, 64, 0, 1) & 6, 6);
    else {
        check("error on W4 with N=32", npx_run(NMEM, 64, NMEM + 0x100000, NMEM + 0x110000, 0, 8, 32, 1 << 12, 0) & 6, 6);
        check("error on FP8 with W4", npx_run(NMEM, 64, NMEM + 0x100000, NMEM + 0x110000, 0, 8, 64, (1 << 11) | (1 << 12), 0) & 6, 6);
        check("error on stride < row bytes", npx_run(NMEM, 32, NMEM + 0x100000, NMEM + 0x110000, 0, 8, 128, 1 << 12, 0) & 6, 6);
    }
    check("error on address outside NPU memory", npx_run(0x80000000u, 64, NMEM + 0x100000, NMEM + 0x110000, 0, 8, 64, 0, 0) & 6, 6);

    // big case, preloaded by tools/gemv_gen.py (magic word at 0x6100_5FF8)
    if (R32(NMEM + 0x1005FF8) == 0x47454D56u) {
        uint32_t M = 4096, N = 4096, fl = (1 << 10) | 4;
        puts_("big 4096x4096 GEMV (16 MB of int8 weights)\n");
        check("big status", npx_run(NMEM, 4096, NMEM + 0x1000000, NMEM + 0x1100000, NMEM + 0x1001000, M, N, fl, 0) & 6, 2);
        report("big", fnv(NMEM + 0x1100000, M));
        if (pimok) {
            check("big PIM status", npx_run(NMEM, 4096, NMEM + 0x1000000, NMEM + 0x1200000, NMEM + 0x1001000, M, N, fl, 1) & 6, 2);
            report("big_pim", fnv(NMEM + 0x1200000, M));
            uint32_t d = 0;
            for (uint32_t i = 0; i < M; i++) d += R32(NMEM + 0x1100000 + 4 * i) != R32(NMEM + 0x1200000 + 4 * i);
            check("big normal == PIM", d, 0);
        }
    }

    // big FP8 E4M3 case, preloaded (magic 'FP8E' at 0x6300_FFF8): FP32 output, checked against tools/fp8ref.py
    if (R32(NMEM + 0x300FFF8) == 0x46503845u) {
        uint32_t M = 4096, N = 4096, fl = 1 << 11;
        puts_("big 4096x4096 FP8 E4M3 GEMV (16 MB of fp8 weights, fp32 out)\n");
        check("big FP8 status", npx_run(NMEM + 0x2000000, 4096, NMEM + 0x3000000, NMEM + 0x3100000, 0, M, N, fl, 0) & 6, 2);
        report("big_fp8", fnv(NMEM + 0x3100000, M));
        if (pimok) {
            check("big FP8 PIM status", npx_run(NMEM + 0x2000000, 4096, NMEM + 0x3000000, NMEM + 0x3200000, 0, M, N, fl, 1) & 6, 2);
            report("big_fp8_pim", fnv(NMEM + 0x3200000, M));
            uint32_t d = 0;
            for (uint32_t i = 0; i < M; i++) d += R32(NMEM + 0x3100000 + 4 * i) != R32(NMEM + 0x3200000 + 4 * i);
            check("big FP8 normal == PIM", d, 0);
        }
    }
    check("error on FP8 with bias", npx_run(NMEM, 64, NMEM + 0x100000, NMEM + 0x110000, NMEM + 0x101000, 8, 64, (1 << 11) | (1 << 10), 0) & 6, 6);
#ifndef QUICK
    small8("f48x96", 21, 48, 96, 96, 0, 0, -1);                              // FP8 in, FP32 out
    small8("f64x2048_f8", 22, 64, 2048, 2048, (1 << 9) | (1 << 8) | 3, pimok, -1);  // FP8 out, ReLU, x2^-3
    small8("f8x64_nan", 23, 8, 64, 2048, 0, pimok, 3);                       // a NaN weight in row 3
    rmode = 1;
    small8("f64x64_f8range", 25, 64, 64, 2048, (1 << 8) | 3, pimok, -1);    // FP8 out: subnormal, normal, 448
    small8("f64x64_range", 25, 64, 64, 2048, 3, pimok, -1);                  // same sums, FP32 out
    rmode = 0;
    small("s48x96", 11, 48, 96, 96, (1 << 10), 0);                          // int32 + bias
    small("s64x128_i8", 12, 64, 128, 128, (1 << 10) | (1 << 9) | (1 << 8) | 7, 0);  // int8, ReLU, >>7
#endif
#ifdef QUICK  // second simulator (Icarus, ~100-600 clocks/s): small PIM-layout cases: int32, int8, FP8
    small8("fq8x64", 24, 8, 64, 2048, 2, pimok, 5);
    small("q8x64", 15, 8, 64, 2048, (1 << 10) | 2, pimok);
    small("q32x96_i8", 16, 32, 96, 4096, (1 << 10) | (1 << 9) | (1 << 8) | 5, pimok);
#else
    small("p40x2400", 13, 40, 2400, 4096, (1 << 10) | 3, pimok);             // PIM layout, 2 pages per row
    small("p64x2048_i8", 14, 64, 2048, 2048, (1 << 10) | (1 << 9) | (1 << 8) | 9, pimok);
#endif

    if (gen >= 2) {                                                           // generation 2 (X1 DX-M2)
        if (gen >= 3) {                                                       // generation 3: 2:4 sparse INT4
#ifdef QUICK
            small4s("w4s_q8x160", 41, 8, 160, 96, (1 << 10) | 2, pimok);          // 2 bursts per row, odd stride
#else
            small4s("w4s_32x4096", 42, 32, 4096, 1664, (1 << 10) | 5, pimok);     // a Llama row: 52 bursts
            small4s("w4s_32x96_i8", 43, 32, 96, 64, (1 << 9) | (1 << 8) | 4, pimok); // partial last burst, int8 out
#endif
            check("error on sparse without INT4", npx_run(NMEM, 64, NMEM + 0x100000, NMEM + 0x110000, 0, 8, 64, 1 << 13, 0) & 6, 6);
        }
#ifdef QUICK
        small4("w4q8x128", 31, 8, 128, 96, (1 << 10) | 3, pimok);                 // odd stride, PIM, bias
        small("q16x96_any", 32, 16, 96, 160, (1 << 10) | 2, pimok);               // PIM with any layout (INT8)
#else
        small4("w4_64x512", 33, 64, 512, 256, (1 << 10) | 4, pimok);              // int32 + bias, >>4
        small4("w4_32x1024_i8", 34, 32, 1024, 544, (1 << 9) | (1 << 8) | 6, pimok); // int8 out, ReLU, odd stride
        small4("w4_8x16384", 35, 8, 16384, 8192, 5, pimok);                       // N = 16384 (gen-2 limit)
        small("g2_24x352_any", 36, 24, 352, 416, (1 << 10) | 1, pimok);          // INT8, PIM, any layout
        small8("g2_f16x160", 37, 16, 160, 224, 2, pimok, 7);                     // FP8, PIM, any layout, NaN
#endif
    }

    // CPU baseline: 256 x 1024 int8 GEMV in software from RAM (needs the 512 MB build)
    if (R32(SYS + 0x1C) >= (64u << 20)) {
        int8_t *w = (int8_t *)0x84000000UL, *x = (int8_t *)0x84100000UL;
        int32_t *y = (int32_t *)0x84200000UL;
        for (uint32_t i = 0; i < 256; i++) for (uint32_t j = 0; j < 1024; j++) w[i * 1024 + j] = wv(5, i, j);
        for (uint32_t j = 0; j < 1024; j++) x[j] = xv(5, j);
        uint64_t c0 = cycles();
        for (uint32_t i = 0; i < 256; i++) {
            int32_t a = 0;
            const int8_t *r = w + i * 1024;
            for (uint32_t j = 0; j < 1024; j++) a += r[j] * x[j];
            y[i] = a;
        }
        uint64_t c1 = cycles();
        uint32_t h = 0x811C9DC5u; for (int i = 0; i < 256; i++) h = (h ^ (uint32_t)y[i]) * 0x01000193u;
        puts_("CPU name=cpu256x1024 cycles="); putd(c1 - c0); puts_(" mac=262144 hash="); putx(h); puts_("\n");
    }
    puts_(fails ? "GEMV TEST FAIL\n" : "GEMV TEST PASS\n");
    R32(SYS + 4) = fails;
    for (;;) ;
}
