#!/usr/bin/env python3
"""Python reference for sw/llm_bench.c: rebuilds the NPU memory of +npxfill=SEED (splitmix64 per 64-bit word, the
same as fx_npx.v / fx_npx2.v) and recomputes the FNV hash of y for every LLMCALL line of a log.
   llm_ref.py LOG SEED [MEM_MB]   -> prints per-call OK/BAD, exit 0 when all match
   (importable: check(log_text, seed) -> (n_ok, n_bad, details))"""
import re, sys
import numpy as np

M64 = (1 << 64) - 1

def fill(seed, words):
    with np.errstate(over="ignore"):
        i = np.arange(1, words + 1, dtype=np.uint64)
        z = np.uint64(seed) + i * np.uint64(0x9E3779B97F4A7C15)
        z = (z ^ (z >> np.uint64(30))) * np.uint64(0xBF58476D1CE4E5B9)
        z = (z ^ (z >> np.uint64(27))) * np.uint64(0x94D049BB133111EB)
        z = z ^ (z >> np.uint64(31))
    return z.view(np.uint8)            # little-endian bytes, word k at byte 8k

def fnv(words):
    h = 0x811C9DC5
    for w in words.tolist():
        h = ((h ^ (w & 0xFFFFFFFF)) * 0x01000193) & 0xFFFFFFFF
    return h

def gemv(mem, w, ws, x, m, n, fl):
    W = wmat(mem, w, ws, m, n, fl)
    xo = x - 0x60000000
    xv = mem[xo:xo + n].view(np.int8).astype(np.int32)
    acc = np.zeros(m, dtype=np.int64)
    for c in range(0, m, 1024):                      # int32 is exact here: |sum| < 16384 * 128 * 128
        acc[c:c + 1024] = W[c:c + 1024] @ xv
    assert fl & ~(3 << 12) == 0, "llm_bench uses int32 output without shift/bias"
    return (acc & 0xFFFFFFFF).astype(np.uint32)

def wmat(mem, w, ws, m, n, fl):
    """the M x N weight matrix (int32) of a call"""
    w4 = (fl >> 12) & 1
    sp = (fl >> 13) & 1
    rowb = (n + 79) // 80 * 32 if sp else n // 2 if w4 else n
    wo = w - 0x60000000
    rows = np.lib.stride_tricks.as_strided(mem[wo:], shape=(m, rowb), strides=(ws, 1))
    if sp:
        # 2:4 sparse INT4: per burst 10 units of (2 value bytes + 1 position byte); group e of a burst: value byte
        # 3*(e//2) + e%2 (low nibble at position p0, high at p1), positions in byte 3*(e//2)+2, nibble e%2
        nb = rowb // 32
        bur = rows.reshape(m, nb, 32)
        W = np.zeros((m, nb * 80), dtype=np.int32)
        for e in range(20):
            vb = bur[:, :, 3 * (e // 2) + e % 2].astype(np.int32)
            pb = (bur[:, :, 3 * (e // 2) + 2].astype(np.int32) >> (4 * (e % 2))) & 15
            v0 = vb & 15; v1 = vb >> 4; v0 = np.where(v0 >= 8, v0 - 16, v0); v1 = np.where(v1 >= 8, v1 - 16, v1)
            base = np.arange(nb) * 80 + e * 4
            for (v, p) in ((v0, pb & 3), (v1, pb >> 2)):
                cols = base[None, :] + p
                np.add.at(W, (np.arange(m)[:, None].repeat(nb, 1), cols), v)
        W = W[:, :n]
    elif w4:
        lo = (rows & 15).astype(np.int8); hi = (rows >> 4).astype(np.int8)
        lo = np.where(lo >= 8, lo - 16, lo); hi = np.where(hi >= 8, hi - 16, hi)
        W = np.empty((m, n), dtype=np.int32); W[:, 0::2] = lo; W[:, 1::2] = hi
    else:
        W = rows.view(np.int8).astype(np.int32)
    return W

def check(text, seed, mem_mb=64):
    mem = fill(seed, mem_mb * 131072)
    ok = bad = 0; det = []
    for mm in re.finditer(r"^LLMCALL (.*)$", text, re.M):
        d = dict(kv.split("=", 1) for kv in mm[1].split())
        y = gemv(mem, int(d["w"], 16), int(d["ws"]), int(d["x"], 16), int(d["m"]), int(d["n"]), int(d["fl"]))
        h = fnv(y)
        good = h == int(d["hash"], 16)
        ok += good; bad += not good
        det.append((d["name"], d["part"], d["pim"], good))
    return ok, bad, det

if __name__ == "__main__":
    t = open(sys.argv[1]).read()
    ok, bad, det = check(t, int(sys.argv[2]), int(sys.argv[3]) if len(sys.argv) > 3 else 64)
    for n, p, pim, g in det:
        if not g: print("BAD", n, p, pim)
    print(f"llm_ref: {ok} calls match Python, {bad} mismatch")
    sys.exit(0 if bad == 0 and ok > 0 else 1)
