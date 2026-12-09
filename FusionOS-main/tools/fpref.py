#!/usr/bin/env python3
"""Independent IEEE-754 reference for the Fusion FPU (RISC-V F/D semantics).

Exact big-integer arithmetic, then one rounding routine written separately from the RTL.
Emits test vectors:  ins rm a b c x  expected_result expected_flags   (hex, one per line)

usage: fpref.py OUT N_PER_CASE [seed]
"""
import math, random, sys

P   = {0: 24, 1: 53}
EMIN = {0: -126, 1: -1022}
EMAX = {0: 127, 1: 1023}
EB  = {0: 8, 1: 11}
NV, DZ, OF, UF, NX = 16, 8, 4, 2, 1
QNAN = {0: 0xFFFFFFFF7FC00000, 1: 0x7FF8000000000000}
M64 = (1 << 64) - 1

def box(d, bits):  return bits if d else (0xFFFFFFFF << 32) | bits

def decode(d, v):
    """-> ('nan', snan) | ('inf', s) | ('zero', s) | ('num', s, M, E)  value = M * 2^E"""
    if not d:
        if (v >> 32) != 0xFFFFFFFF: return ('nan', False)
        v &= 0xFFFFFFFF; w = 32
    else: w = 64
    eb, fb = EB[d], P[d] - 1
    s = (v >> (w - 1)) & 1; ex = (v >> fb) & ((1 << eb) - 1); fr = v & ((1 << fb) - 1)
    if ex == (1 << eb) - 1: return ('nan', not (fr >> (fb - 1)) & 1) if fr else ('inf', s)
    if ex == 0 and fr == 0: return ('zero', s)
    bias = (1 << (eb - 1)) - 1
    if ex == 0: return ('num', s, fr, 1 - bias - fb)
    return ('num', s, fr | (1 << fb), ex - bias - fb)

def enc(d, s, bexp, frac): return box(d, (s << (31 if not d else 63)) | (bexp << (P[d] - 1)) | frac)
def inf(d, s):  return enc(d, s, (1 << EB[d]) - 1, 0)
def zero(d, s): return enc(d, s, 0, 0)

def rnd(d, s, M, E, sticky, rm):
    """round value (M + eps) * 2^E, eps in (0,1) if sticky (M must carry >= p+3 bits when sticky)."""
    p, emin, emax = P[d], EMIN[d], EMAX[d]
    bias = (1 << (EB[d] - 1)) - 1
    assert M > 0
    e = E + M.bit_length() - 1                      # exponent of leading bit
    def round_at(q):                                # round to a multiple of 2^q -> (kept, inexact)
        sh = q - E
        if sh <= 0: return M << (-sh), sticky, False, False
        kept = M >> sh; rem = M & ((1 << sh) - 1); half = 1 << (sh - 1)
        inexact = rem != 0 or sticky
        gt = rem > half or (rem == half and sticky); eq = rem == half and not sticky
        return kept, inexact, gt, eq
    def up(kept, inexact, gt, eq):
        if rm == 0: return gt or (eq and (kept & 1))
        if rm == 1: return False
        if rm == 2: return inexact and s
        if rm == 3: return inexact and not s
        return gt or eq                              # RMM
    # tininess after rounding: unbounded exponent
    k, ix, gt, eq = round_at(e - (p - 1))
    ku = k + up(k, ix, gt, eq)
    eu = e + (1 if ku >> p else 0)
    tiny = eu < emin
    q = max(e, emin) - (p - 1)
    k, ix, gt, eq = round_at(q)
    k += up(k, ix, gt, eq)
    if k >> p: k >>= 1; q += 1
    fl = NX if ix else 0
    if tiny and ix: fl |= UF
    if k >> (p - 1):
        be = q + (p - 1) + bias
        if be >= (1 << EB[d]) - 1:                  # overflow
            toinf = rm in (0, 4) or (rm == 2 and s) or (rm == 3 and not s)
            return (inf(d, s) if toinf else enc(d, s, (1 << EB[d]) - 2, (1 << (p - 1)) - 1)), OF | NX
        return enc(d, s, be, k & ((1 << (p - 1)) - 1)), fl
    return enc(d, s, 0, k), fl                       # subnormal / zero

def r_exact(d, s, M, E, rm):
    if M == 0: return None
    return rnd(d, s, M, E, False, rm)

# ----------------------------------------------------------------------------- operations
def fma(d, a, b, c, negp, negc, rm, noc=False):
    A, B, C = decode(d, a), decode(d, b), decode(d, c)
    nan = A[0] == 'nan' or B[0] == 'nan' or (not noc and C[0] == 'nan')
    snan = (A[0] == 'nan' and A[1]) or (B[0] == 'nan' and B[1]) or (not noc and C[0] == 'nan' and C[1])
    invm = (A[0] == 'inf' and B[0] == 'zero') or (A[0] == 'zero' and B[0] == 'inf')
    if nan or invm: return QNAN[d], NV if (snan or invm) else 0
    sp = (A[1] ^ B[1] ^ negp); sc = (C[1] ^ negc) if C[0] != 'nan' else 0
    pinf = A[0] == 'inf' or B[0] == 'inf'
    if pinf and not noc and C[0] == 'inf' and sp != sc: return QNAN[d], NV
    if pinf: return inf(d, sp), 0
    if not noc and C[0] == 'inf': return inf(d, sc), 0
    pz = A[0] == 'zero' or B[0] == 'zero'
    if pz:
        if noc or C[0] == 'zero': return zero(d, sp if noc else (sp if sp == sc else int(rm == 2))), 0
        return rnd(d, sc, C[2], C[3], False, rm)
    PM, PE = A[2] * B[2], A[3] + B[3]
    if noc or C[0] == 'zero': return rnd(d, sp, PM, PE, False, rm)
    E = min(PE, C[3])
    x = (PM << (PE - E)) * (-1 if sp else 1) + (C[2] << (C[3] - E)) * (-1 if sc else 1)
    if x == 0: return zero(d, int(rm == 2)), 0
    return rnd(d, int(x < 0), abs(x), E, False, rm)

def fdiv(d, a, b, rm):
    A, B = decode(d, a), decode(d, b)
    if A[0] == 'nan' or B[0] == 'nan':
        return QNAN[d], NV if ((A[0] == 'nan' and A[1]) or (B[0] == 'nan' and B[1])) else 0
    s = A[1] ^ B[1]
    if (A[0] == 'inf' and B[0] == 'inf') or (A[0] == 'zero' and B[0] == 'zero'): return QNAN[d], NV
    if A[0] == 'inf': return inf(d, s), 0
    if B[0] == 'zero': return inf(d, s), DZ
    if A[0] == 'zero' or B[0] == 'inf': return zero(d, s), 0
    k = max(0, P[d] + 4 + B[2].bit_length() - A[2].bit_length())
    q, r = divmod(A[2] << k, B[2])
    return rnd(d, s, q, A[3] - B[3] - k, r != 0, rm)

def fsqrt(d, a, rm):
    A = decode(d, a)
    if A[0] == 'nan': return QNAN[d], NV if A[1] else 0
    if A[0] == 'zero': return zero(d, A[1]), 0
    if A[1]: return QNAN[d], NV
    if A[0] == 'inf': return inf(d, 0), 0
    M, E = A[2], A[3]
    if E & 1: M <<= 1; E -= 1
    k = P[d] + 4
    M <<= 2 * k; E -= 2 * k
    r = math.isqrt(M)
    return rnd(d, 0, r, E // 2, r * r != M, rm)

def rawv(d, v):
    if d: return v
    return v & 0xFFFFFFFF if (v >> 32) == 0xFFFFFFFF else 0x7FC00000

def sgn_mag(d, r):
    w = 64 if d else 32
    return (r >> (w - 1)) & 1, r & ((1 << (w - 1)) - 1)

def lt_raw(d, ra, rb):
    sa, ma = sgn_mag(d, ra); sb, mb = sgn_mag(d, rb)
    if sa != sb: return bool(sa)
    return ma < mb if not sa else ma > mb

def fminmax(d, a, b, mx):
    A, B = decode(d, a), decode(d, b)
    fl = NV if ((A[0] == 'nan' and A[1]) or (B[0] == 'nan' and B[1])) else 0
    ra, rb = rawv(d, a), rawv(d, b)
    if A[0] == 'nan' and B[0] == 'nan': return QNAN[d], fl
    if A[0] == 'nan': return box(d, rb), fl
    if B[0] == 'nan': return box(d, ra), fl
    l = lt_raw(d, ra, rb)
    pick = ra if (l != mx) else rb
    return box(d, pick), fl

def fcmp(d, a, b, f3):
    A, B = decode(d, a), decode(d, b)
    anan, bnan = A[0] == 'nan', B[0] == 'nan'
    if f3 == 2: fl = NV if ((anan and A[1]) or (bnan and B[1])) else 0
    else: fl = NV if (anan or bnan) else 0
    if anan or bnan: return 0, fl
    ra, rb = rawv(d, a), rawv(d, b)
    bz = A[0] == 'zero' and B[0] == 'zero'
    eq = ra == rb or bz
    lt = lt_raw(d, ra, rb) and not bz and not eq
    return int(eq if f3 == 2 else lt if f3 == 1 else (lt or eq)), fl

def fclass(d, a):
    A = decode(d, a); r = rawv(d, a)
    s, m = sgn_mag(d, r)
    if A[0] == 'nan': return 1 << (8 if A[1] else 9)
    if A[0] == 'inf': return 1 << (0 if s else 7)
    if A[0] == 'zero': return 1 << (3 if s else 4)
    sub = (m >> (P[d] - 1)) == 0
    return 1 << ((2 if s else 5) if sub else (1 if s else 6))

def fsgnj(d, a, b, f3):
    ra, rb = rawv(d, a), rawv(d, b)
    w = 64 if d else 32
    sa, sb = ra >> (w - 1), rb >> (w - 1)
    s = sb if f3 == 0 else (sb ^ 1) if f3 == 1 else sa ^ sb
    return box(d, (s << (w - 1)) | (ra & ((1 << (w - 1)) - 1))), 0

def sx32(v): v &= 0xFFFFFFFF; return (v | (M64 ^ 0xFFFFFFFF)) if v >> 31 else v

def fcvt_int(d, a, kind, rm):           # kind 0 w, 1 wu, 2 l, 3 lu
    A = decode(d, a)
    lo, hi = [(-(1 << 31), (1 << 31) - 1), (0, (1 << 32) - 1), (-(1 << 63), (1 << 63) - 1), (0, (1 << 64) - 1)][kind]
    def out(n): return sx32(n) if kind < 2 else n & M64
    if A[0] == 'nan': return out(hi), NV
    if A[0] == 'inf': return out(lo if A[1] else hi), NV
    if A[0] == 'zero': return 0, 0
    s, M, E = A[1], A[2], A[3]
    if E >= 0: n, inexact = M << E, False
    else:
        n = M >> -E; rem = M & ((1 << -E) - 1); half = 1 << (-E - 1); inexact = rem != 0
        gt, eq = rem > half, rem == half
        u = {0: gt or (eq and (n & 1)), 1: False, 2: inexact and s, 3: inexact and not s, 4: gt or eq}[rm]
        n += u
    v = -n if s else n
    if v < lo or v > hi: return out(lo if s else hi), NV
    return out(v), NX if inexact else 0

def fcvt_from_int(d, x, kind, rm):
    if kind == 0:   v = x & 0xFFFFFFFF; v = v - (1 << 32) if v >> 31 else v
    elif kind == 1: v = x & 0xFFFFFFFF
    elif kind == 2: v = x - (1 << 64) if x >> 63 else x
    else:           v = x
    if v == 0: return zero(d, 0), 0
    return rnd(d, int(v < 0), abs(v), 0, False, rm)

def fcvt_ff(d, a, rm):                   # d = destination precision
    A = decode(1 - d, a)
    if A[0] == 'nan': return QNAN[d], NV if A[1] else 0
    if A[0] == 'inf': return inf(d, A[1]), 0
    if A[0] == 'zero': return zero(d, A[1]), 0
    return rnd(d, A[1], A[2], A[3], False, rm)

# ----------------------------------------------------------------------------- encodings
OPF, FMAOPS = 0x53, {'fmadd': 0x43, 'fmsub': 0x47, 'fnmsub': 0x4B, 'fnmadd': 0x4F}
def ins_opf(f5, d, rs2, f3): return (f5 << 27) | (d << 25) | (rs2 << 20) | (1 << 15) | (f3 << 12) | (1 << 7) | OPF
def ins_fma(name, d, f3):    return (3 << 27) | (d << 25) | (2 << 20) | (1 << 15) | (f3 << 12) | (1 << 7) | FMAOPS[name]

# ----------------------------------------------------------------------------- operand generators
def special(d, rng):
    p, eb = P[d], EB[d]; s = rng.getrandbits(1)
    cands = [zero(d, s), inf(d, s), QNAN[d], enc(d, s, (1 << eb) - 1, 1),                  # sNaN
             enc(d, s, 0, 1), enc(d, s, 0, (1 << (p - 1)) - 1), enc(d, s, 1, 0),         # min sub, max sub, min norm
             enc(d, s, (1 << eb) - 2, (1 << (p - 1)) - 1), enc(d, s, (1 << (eb - 1)) - 1, 0),  # max, 1.0
             enc(d, s, (1 << (eb - 1)) - 1, rng.getrandbits(p - 1))]
    if not d and rng.random() < 0.15: return rng.getrandbits(64) & ~(0xFFFFFFFF << 32)  # not NaN-boxed
    return rng.choice(cands)

def operand(d, rng, ebase=None, spread=None):
    p, eb = P[d], EB[d]; bias = (1 << (eb - 1)) - 1
    r = rng.random()
    if r < 0.12: return special(d, rng)
    s = rng.getrandbits(1)
    if r < 0.30: return box(d, rng.getrandbits(64 if d else 32))            # uniform bits
    if ebase is None: ebase = bias
    sp = spread if spread is not None else rng.choice([2, 10, 40, bias])
    be = min(max(ebase + rng.randint(-sp, sp), 0), (1 << eb) - 2)
    k = rng.random()
    if k < 0.3:   fr = rng.getrandbits(p - 1)
    elif k < 0.5: fr = (rng.getrandbits(4) << rng.randint(0, p - 5)) & ((1 << (p - 1)) - 1)   # few bits: exact/ties
    elif k < 0.7: fr = ((1 << (p - 1)) - 1) ^ (rng.getrandbits(3) << rng.randint(0, p - 4)) & ((1 << (p - 1)) - 1)  # many ones
    else:         fr = rng.getrandbits(p - 1) & ~((1 << rng.randint(0, p - 2)) - 1)
    return enc(d, s, be, fr & ((1 << (p - 1)) - 1))

def near_tie_add(d, rng):
    """a + b where b is half an ulp of a (or ulp multiples): exercises guard/round/sticky and ties."""
    p, eb = P[d], EB[d]
    be = rng.randint(p + 2, (1 << eb) - 3)
    a = enc(d, rng.getrandbits(1), be, rng.getrandbits(p - 1))
    off = rng.choice([-1, 0, 0, 1, 2, -2])
    bb = be - p + off
    b = enc(d, rng.getrandbits(1), max(bb, 1), rng.choice([0, 0, 1, rng.getrandbits(p - 1)]))
    return a, b

def ints(rng):
    r = rng.random()
    if r < 0.3: return rng.getrandbits(64)
    if r < 0.6: return rng.getrandbits(rng.randint(1, 64))
    if r < 0.8: return (-rng.getrandbits(rng.randint(1, 63))) & M64
    return rng.choice([0, 1, M64, 1 << 63, (1 << 63) - 1, 1 << 31, (1 << 31) - 1, 0xFFFFFFFF, 0x80000000,
                       (1 << 24) + 1, (1 << 53) + 1, 0xFFFFFFFF80000000, (1 << 64) - (1 << 10)])

def gen(n, seed):
    rng = random.Random(seed); out = []
    def emit(ins, rm, a, b, c, x, res, fl): out.append(f"{ins:08x} {rm} {a:016x} {b:016x} {c:016x} {x:016x} {res:016x} {fl:02x}")
    for d in (0, 1):
        bias = (1 << (EB[d] - 1)) - 1
        for rm in range(5):
            for _ in range(n):                        # fadd / fsub
                if rng.random() < 0.4: a, b = near_tie_add(d, rng)
                else:
                    a = operand(d, rng)
                    if rng.random() < .5:
                        ea = (rawv(d, a) >> (P[d] - 1)) & ((1 << EB[d]) - 1)
                        b = operand(d, rng, ea, rng.choice([0, 1, 3, P[d] + 2]))
                    else: b = operand(d, rng)
                sub = rng.getrandbits(1)
                r, f = fma(d, a, ONE[d], b, 0, sub, rm)
                emit(ins_opf(sub, d, 2, rm), rm, a, b, 0, 0, r, f)
            for _ in range(n):                        # fmul (incl. under/overflow ranges)
                ea = rng.choice([bias, bias // 2, bias + bias // 2, 1, (1 << EB[d]) - 2, bias - P[d]])
                a = operand(d, rng, ea, rng.choice([2, 20])); b = operand(d, rng, 2 * bias - ea + rng.randint(-P[d] - 3, 3), rng.choice([0, 2, 20]))
                if rng.random() < .3: b = operand(d, rng)
                r, f = fma(d, a, b, 0, 0, 0, rm, noc=True)
                emit(ins_opf(2, d, 2, rm), rm, a, b, 0, 0, r, f)
            for _ in range(n):                        # fdiv
                a = operand(d, rng); b = operand(d, rng) if rng.random() < .5 else operand(d, rng, rng.randint(1, 2 * bias), 10)
                r, f = fdiv(d, a, b, rm); emit(ins_opf(3, d, 2, rm), rm, a, b, 0, 0, r, f)
            for _ in range(n):                        # fsqrt
                a = operand(d, rng)
                if rng.random() < .5: a &= ~(1 << (63 if d else 31))
                r, f = fsqrt(d, a, rm); emit(ins_opf(11, d, 0, rm), rm, a, 0, 0, 0, r, f)
            for name, (np_, nc) in (('fmadd', (0, 0)), ('fmsub', (0, 1)), ('fnmsub', (1, 0)), ('fnmadd', (1, 1))):
                for _ in range(n // 2):
                    a = operand(d, rng); b = operand(d, rng); c = operand(d, rng)
                    if rng.random() < .4:                 # c ~ -(a*b): massive cancellation
                        A, B = decode(d, a), decode(d, b)
                        if A[0] == 'num' and B[0] == 'num':
                            pr, pf = fma(d, a, b, 0, 0, 0, rng.randint(0, 4), noc=True)
                            c = pr ^ (rng.getrandbits(1) << (63 if d else 31))
                            if rng.random() < .5: c = box(d, (rawv(d, c) + rng.randint(-3, 3)) & ((1 << (64 if d else 32)) - 1))
                    r, f = fma(d, a, b, c, np_, nc, rm)
                    emit(ins_fma(name, d, rm), rm, a, b, c, 0, r, f)
            for kind in range(4):                     # fcvt.int.fp
                for _ in range(n // 2):
                    a = operand(d, rng, bias + rng.choice([0, 10, 30, 31, 32, 52, 62, 63, 64, 65]), 3) if rng.random() < .7 else operand(d, rng)
                    if rng.random() < .25: a = operand(d, rng, bias + rng.randint(-3, 1), 1)
                    r, f = fcvt_int(d, a, kind, rm); emit(ins_opf(0x18, d, kind, rm), rm, a, 0, 0, 0, r, f)
            for kind in range(4):                     # fcvt.fp.int
                for _ in range(n // 2):
                    x = ints(rng); r, f = fcvt_from_int(d, x, kind, rm); emit(ins_opf(0x1A, d, kind, rm), rm, 0, 0, 0, x, r, f)
            for _ in range(n):                        # fcvt.s.d (d=0) / fcvt.d.s (d=1)
                src = 1 - d
                a = operand(src, rng) if rng.random() < .5 else operand(src, rng, (1 << (EB[src] - 1)) - 1 + rng.choice([0, -126, -149, -150, 127, 128, -140]), 4)
                r, f = fcvt_ff(d, a, rm); emit(ins_opf(8, d, 1 - d, rm), rm, a, 0, 0, 0, r, f)
        for rm in range(5):                           # results right at the underflow threshold (tininess after rounding)
            p, bias = P[d], (1 << (EB[d] - 1)) - 1
            for _ in range(n // 2):
                ea = rng.randint(bias // 2, bias + bias // 2); eb_ = bias - ea       # product just below the minimum normal
                fa_ = ((1 << (p - 1)) - 1) ^ rng.getrandbits(rng.randint(0, 4))
                a = enc(d, rng.getrandbits(1), ea, fa_)
                b = enc(d, rng.getrandbits(1), max(1, eb_ + rng.choice([0, 0, 1, -1])), rng.choice([0, 1, rng.getrandbits(3)]))
                r, f = fma(d, a, b, 0, 0, 0, rm, noc=True); emit(ins_opf(2, d, 2, rm), rm, a, b, 0, 0, r, f)
            for _ in range(n // 2):                   # fcvt from the wider/narrower format near 2^emin
                if d == 0:
                    a = enc(1, rng.getrandbits(1), 1023 - 127 + rng.choice([0, 0, -1, 1]), ((1 << 52) - 1) ^ rng.getrandbits(rng.randint(0, 32)))
                    r, f = fcvt_ff(0, a, rm); emit(ins_opf(8, 0, 1, rm), rm, a, 0, 0, 0, r, f)
                else:
                    a = enc(1, rng.getrandbits(1), rng.choice([1, 2]), ((1 << 52) - 1) ^ rng.getrandbits(rng.randint(0, 6)))
                    b = enc(1, rng.getrandbits(1), 1023 - rng.randint(0, 3), rng.getrandbits(52))
                    r, f = fdiv(1, a, b, rm); emit(ins_opf(3, 1, 2, rm), rm, a, b, 0, 0, r, f)
        for _ in range(n):                            # rm-independent ops
            a, b = operand(d, rng), operand(d, rng)
            if rng.random() < .3: b = a ^ (rng.getrandbits(1) << (63 if d else 31))
            f3 = rng.randint(0, 2); r, f = fsgnj(d, a, b, f3); emit(ins_opf(4, d, 2, f3), f3, a, b, 0, 0, r, f)
            f3 = rng.randint(0, 1); r, f = fminmax(d, a, b, f3); emit(ins_opf(5, d, 2, f3), f3, a, b, 0, 0, r, f)
            f3 = rng.randint(0, 2); r, f = fcmp(d, a, b, f3); emit(ins_opf(0x14, d, 2, f3), f3, a, b, 0, 0, r, f)
            r = fclass(d, a); emit(ins_opf(0x1C, d, 0, 1), 1, a, 0, 0, 0, r, 0)
            r = a if d else sx32(a); emit(ins_opf(0x1C, d, 0, 0), 0, a, 0, 0, 0, r, 0)          # fmv.x
            x = ints(rng); r = x if d else box(0, x & 0xFFFFFFFF); emit(ins_opf(0x1E, d, 0, 0), 0, 0, 0, 0, x, r, 0)
    return out

ONE = {0: enc(0, 0, 127, 0), 1: enc(1, 0, 1023, 0)}

if __name__ == "__main__":
    out, n = sys.argv[1], int(sys.argv[2]); seed = int(sys.argv[3]) if len(sys.argv) > 3 else 1
    lines = gen(n, seed)
    open(out, "w").write("\n".join(lines) + "\n")
    print(len(lines), "vectors ->", out)
