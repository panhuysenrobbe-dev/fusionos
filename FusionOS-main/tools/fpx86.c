// Cross-check the Python reference (tools/fpref.py) against this machine's x86 SSE/FMA hardware.
// Rounding modes RNE/RTZ/RDN/RUP (x86 has no RMM). Reports mismatches in result or flags.
#include <fenv.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#pragma STDC FENV_ACCESS ON
static const int RM[4] = {FE_TONEAREST, FE_TOWARDZERO, FE_DOWNWARD, FE_UPWARD};
static float  F(uint64_t v) { uint32_t w = ((v >> 32) == 0xFFFFFFFFu) ? (uint32_t)v : 0x7FC00000u; float f; memcpy(&f, &w, 4); return f; }
static double D(uint64_t v) { double d; memcpy(&d, &v, 8); return d; }
static uint64_t bF(float f) { uint32_t w; memcpy(&w, &f, 4); if (f != f) w = 0x7FC00000u; return 0xFFFFFFFF00000000ull | w; }
static uint64_t bD(double d) { uint64_t w; memcpy(&w, &d, 8); if (d != d) w = 0x7FF8000000000000ull; return w; }
static int flg(void) { int e = fetestexcept(FE_ALL_EXCEPT), f = 0;
  if (e & FE_INVALID) f |= 16; if (e & FE_DIVBYZERO) f |= 8; if (e & FE_OVERFLOW) f |= 4;
  if (e & FE_UNDERFLOW) f |= 2; if (e & FE_INEXACT) f |= 1; return f; }
int main(int argc, char **argv) {
  FILE *fp = fopen(argv[1], "r"); char line[256]; long n = 0, bad = 0, skip = 0, known = 0;
  while (fgets(line, sizeof line, fp)) {
    unsigned ins, rm, ef; unsigned long long a, b, c, x, er;
    if (sscanf(line, "%x %u %llx %llx %llx %llx %llx %x", &ins, &rm, &a, &b, &c, &x, &er, &ef) != 8) continue;
    unsigned op = ins & 0x7F, f5 = ins >> 27, d = (ins >> 25) & 1, r2 = (ins >> 20) & 31;
    if (rm > 3) { skip++; continue; }
    volatile float fa = F(a), fb = F(b), fc = F(c); volatile double da = D(a), db = D(b), dc = D(c);
    uint64_t res; int ok = 1;
    fesetround(RM[rm]); feclearexcept(FE_ALL_EXCEPT);
    if (op == 0x53 && f5 <= 3) {
      if (d) { double r = f5 == 0 ? da + db : f5 == 1 ? da - db : f5 == 2 ? da * db : da / db; res = bD(r); }
      else   { float  r = f5 == 0 ? fa + fb : f5 == 1 ? fa - fb : f5 == 2 ? fa * fb : fa / fb; res = bF(r); }
    } else if (op == 0x53 && f5 == 11) { res = d ? bD(sqrt(da)) : bF(sqrtf(fa)); }
    else if (op != 0x53) {
      int np = (op == 0x4B || op == 0x4F), nc = (op == 0x47 || op == 0x4F);
      if (d) { double r = fma(np ? -da : da, db, nc ? -dc : dc); res = bD(r); }
      else   { float  r = fmaf(np ? -fa : fa, fb, nc ? -fc : fc); res = bF(r); }
    } else if (f5 == 8) { res = d ? bD((double)fa) : bF((float)da); }
    else if (f5 == 0x1A) {
      int64_t s = (r2 == 0) ? (int32_t)x : (r2 == 2) ? (int64_t)x : 0; uint64_t u = (r2 == 1) ? (uint32_t)x : x;
      if (d) res = bD((r2 == 0 || r2 == 2) ? (double)s : (double)u); else res = bF((r2 == 0 || r2 == 2) ? (float)s : (float)u);
    } else if (f5 == 0x18) {               // only in-range cases: compare value and NX
      double v = d ? da : (double)fa; feclearexcept(FE_ALL_EXCEPT);
      if (v != v || (ef & 16)) { skip++; continue; }
      double r = rint(v); int f = flg() & 1;
      uint64_t iv = (r2 & 1) ? (uint64_t)r : (uint64_t)(int64_t)r;
      if (r2 < 2) iv = (uint64_t)(int64_t)(int32_t)(uint32_t)iv;
      if (iv != er || f != (int)ef) { bad++; if (bad < 20) printf("MISMATCH cvt.int %s  got %016llx/%02x\n", strtok(line, "\n"), (unsigned long long)iv, f); }
      n++; continue;
    } else { skip++; continue; }
    int f = flg();
    // a NaN result only has to be NaN (x86 propagates payloads; RISC-V canonicalises)
    int nan_e = d ? ((er & 0x7FFFFFFFFFFFFFFFull) > 0x7FF0000000000000ull) : ((er & 0x7FFFFFFFu) > 0x7F800000u);
    if (nan_e) ok = d ? (res == 0x7FF8000000000000ull) : (res == 0xFFFFFFFF7FC00000ull);
    else ok = (res == er);
    if (f != (int)ef) ok = 0;
    // known, allowed difference: RISC-V raises NV for 0*inf + qNaN in FMA, x86 does not
    if (!ok && op != 0x53 && (ef & 16) && !(f & 16) && nan_e) { known++; n++; continue; }
    n++; if (!ok) { bad++; if (bad < 20) printf("MISMATCH %s  got %016llx/%02x\n", strtok(line, "\n"), (unsigned long long)res, f); }
  }
  printf("x86 cross-check: %ld vectors compared, %ld mismatches, %ld known RISC-V/x86 differences (0*inf+qNaN NV), %ld skipped (RMM / rm-independent ops)\n", n, bad, known, skip);
  return bad != 0;
}
