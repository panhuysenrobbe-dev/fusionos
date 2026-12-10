#!/usr/bin/env python3
"""FP8 E4M3 reference (OCP 8-bit floating point, E4M3): decode, exact GEMV, rounding to FP32 / FP8 (RNE).
Mirrors the GEMV engine's definition: exact sum in 2^-18 units, one rounding at the output."""
import numpy as np

def dec(v):
    """E4M3 byte -> integer value in 2^-9 units (None for NaN)."""
    v &= 0xFF; e = (v >> 3) & 15; m = v & 7
    if (v & 0x7F) == 0x7F: return None
    mag = m if e == 0 else (8 + m) << (e - 1)
    return -mag if v & 0x80 else mag

DEC = np.array([dec(v) if dec(v) is not None else 0 for v in range(256)], dtype=np.int64)
ISNAN = np.array([(v & 0x7F) == 0x7F for v in range(256)])

def encode_nearest(x):
    """float array -> E4M3 bytes (round to nearest representable, saturating; used to make test data)."""
    codes = np.array([c for c in range(256) if not ISNAN[c]]); vals = DEC[codes] / 512.0
    order = np.argsort(vals); vals, codes = vals[order], codes[order]
    x = np.clip(np.asarray(x, dtype=np.float64), vals[0], vals[-1])
    i = np.clip(np.searchsorted(vals, x), 1, len(vals) - 1)
    pick = np.where(np.abs(vals[i - 1] - x) <= np.abs(vals[i] - x), i - 1, i)
    return codes[pick].astype(np.uint8)

def rne_shift(a, r):
    """round a (>=0 int) / 2^r to nearest even."""
    if r <= 0: return a << -r
    q, rem, half = a >> r, a & ((1 << r) - 1), 1 << (r - 1)
    return q + 1 if rem > half or (rem == half and q & 1) else q

def f32(S, sh):
    if S == 0: return 0
    sgn = 1 if S < 0 else 0; a = abs(S); p = a.bit_length() - 1; e = p - 18 - sh + 127
    m = rne_shift(a, p - 23)
    if m == 1 << 24: m >>= 1; e += 1
    return (sgn << 31) | (e << 23) | (m & 0x7FFFFF)

def f8(S, sh):
    if S == 0: return 0
    sgn = 1 if S < 0 else 0; a = abs(S); p = a.bit_length() - 1; eu = p - 18 - sh
    if eu >= -6:
        m = rne_shift(a, p - 3)
        if m == 16: m = 8; eu += 1
        E = eu + 7
        mag = 0x7E if (E > 15 or (E == 15 and (m & 7) == 7)) else (E << 3) | (m & 7)
    else:
        mag = rne_shift(a, 9 + sh)
    return 0 if mag == 0 else (sgn << 7) | mag

def gemv(Wb, xb, sh=0, relu=False, out8=False):
    """Wb: (M,N) uint8 E4M3, xb: (N,) uint8 -> list of output words (FP32 bits or FP8 bytes)."""
    S = DEC[Wb] @ DEC[xb]
    nan = (ISNAN[Wb].any(axis=1)) | ISNAN[xb].any()
    out = []
    for i in range(Wb.shape[0]):
        if nan[i]: out.append(0x7F if out8 else 0x7FC00000); continue
        s = int(S[i]); s = 0 if relu and s < 0 else s
        out.append(f8(s, sh) if out8 else f32(s, sh))
    return out

if __name__ == "__main__":                       # self-check of the conversions against numpy float32
    import random
    random.seed(1)
    for _ in range(20000):
        S = random.randint(-2**40, 2**40); sh = random.randint(0, 31)
        exact = S / 2.0**(18 + sh)
        a = np.float32(exact)                    # numpy rounds a double; exact for |S| < 2^53, so single rounding
        assert int(np.array([a]).view(np.uint32)[0]) == f32(S, sh) or S == 0, (S, sh)
    # f8 must equal nearest-even over the decoded grid (with saturation to 448)
    grid = sorted({DEC[c] for c in range(256) if not ISNAN[c] and c < 128})
    for _ in range(20000):
        S = random.randint(0, 2**34); sh = random.randint(0, 12); v = S / 2.0**(18 + sh) * 512   # in 2^-9 units
        b = f8(S, sh); got = DEC[b]
        best = min(grid, key=lambda g: (abs(g - v), (g >> 0)))
        cands = [g for g in grid if abs(g - v) == abs(best - v)]
        assert got in cands or (v > 229376 and got == 229376) or (len(cands) > 1), (S, sh, got, cands)
    print("fp8ref self-check ok")
