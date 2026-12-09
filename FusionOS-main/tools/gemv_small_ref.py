#!/usr/bin/env python3
"""Expected result hashes of gemv_test's small FP8 cases, computed in Python (tools/fp8ref.py) from the same
deterministic data generators as the C test. Used by gemv_report.py."""
import os, sys, numpy as np
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import fp8ref
M32 = 0xffffffff
def wv(s, i, j):
    h = ((i * 2654435761) & M32) ^ ((j * 40503) & M32) ^ s; h &= M32
    h ^= h >> 13; h = (h * 0x5bd1e995) & M32; h ^= h >> 15; return h & 0xff
def xv(s, j): return wv(s ^ 0x9e37, 7777, j)
def w8v(s, i, j, r):
    b = wv(s, i, j)
    if r: return (b & 0x87) | ((i % 15) << 3)
    return b ^ 1 if (b & 0x7F) == 0x7F else b
def x8v(s, j, r):
    b = xv(s, j)
    if r: return (b & 0x87) | ((((b >> 3) & 3) + 5) << 3)
    return b ^ 1 if (b & 0x7F) == 0x7F else b
CASES = {  # name: seed, m, n, flags, nanrow, range
    "f48x96": (21, 48, 96, 0, -1, 0), "f64x2048_f8": (22, 64, 2048, (1 << 9) | (1 << 8) | 3, -1, 0),
    "f8x64_nan": (23, 8, 64, 0, 3, 0), "f64x64_f8range": (25, 64, 64, (1 << 8) | 3, -1, 1),
    "f64x64_range": (25, 64, 64, 3, -1, 1), "fq8x64": (24, 8, 64, 2, 5, 0)}
def expected():
    out = {}
    for name, (s, m, n, fl, nanrow, r) in CASES.items():
        W = np.array([[w8v(s, i, j, r) for j in range(n)] for i in range(m)], dtype=np.uint8)
        x = np.array([x8v(s, j, r) for j in range(n)], dtype=np.uint8)
        if nanrow >= 0: W[nanrow, 5] = 0x7F
        y = fp8ref.gemv(W, x, sh=fl & 31, relu=bool(fl & (1 << 9)), out8=bool(fl & (1 << 8)))
        h = 0x811C9DC5
        for v in y: h = ((h ^ v) * 0x01000193) & M32
        out[name] = f"{h:08x}"
    return out
if __name__ == "__main__": print(expected())
