#!/usr/bin/env python3
"""Big GEMV cases for gemv_test (NPU-memory preload for +npxhex=, plus the expected result hashes).
  INT8: 4096x4096 W at 0x6000_0000 (stride 4096), x at 0x6100_0000, int32 bias at 0x6100_1000, magic 0x6100_5FF8
  FP8 E4M3: 4096x4096 W at 0x6200_0000, x at 0x6300_0000, magic 0x6300_FFF8; FP32 output, reference tools/fp8ref.py
   gemv_gen.py OUTDIR"""
import sys, os, json, numpy as np
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import fp8ref
out = sys.argv[1]
M = N = 4096; SH = 4
rng = np.random.default_rng(20261129)
W = rng.integers(-128, 128, size=(M, N), dtype=np.int8)
x = rng.integers(-128, 128, size=N, dtype=np.int8)
b = rng.integers(-5000, 5000, size=M, dtype=np.int32)
a = (W.astype(np.int64) @ x.astype(np.int64)) + b
a = a.astype(np.int64)
a32 = ((a + 2**31) % 2**32 - 2**31)                          # int32 wrap (never happens at these sizes)
y = (a32 + (1 << (SH - 1))) >> SH                             # rounded arithmetic shift, as the engine
y32 = (y.astype(np.int64) & 0xffffffff).astype(np.uint64)
h = 0x811C9DC5
for v in y32.tolist(): h = ((h ^ v) * 0x01000193) & 0xffffffff
mem = np.zeros(0x3010000, dtype=np.uint8)                     # up to 0x6301_0000
mem[0:M * N] = W.view(np.uint8).reshape(-1)
mem[0x1000000:0x1000000 + N] = x.view(np.uint8)
mem[0x1001000:0x1001000 + 4 * M] = b.view(np.uint8)
mem[0x1005FF8:0x1005FFC] = np.frombuffer(np.uint32(0x47454D56).tobytes(), dtype=np.uint8)
# FP8 E4M3 case: weights ~ N(0, 0.5), activations ~ N(0, 1), rounded to E4M3 (includes subnormals)
W8 = fp8ref.encode_nearest(rng.normal(0, 0.5, size=(M, N)))
x8 = fp8ref.encode_nearest(rng.normal(0, 1.0, size=N))
y8 = fp8ref.gemv(W8, x8, sh=0)
# independent check of the reference: float64 BLAS is exact here (every partial sum is a multiple of 2^-18 below 2^35),
# so a single float32 rounding of it must give the same bits as fp8ref's integer path
yd = (fp8ref.DEC[W8].astype(np.float64) / 512) @ (fp8ref.DEC[x8].astype(np.float64) / 512)
assert (yd.astype(np.float32).view(np.uint32) == np.array(y8, dtype=np.uint32)).all(), "fp8ref disagrees with float64"
h8 = 0x811C9DC5
for v in y8: h8 = ((h8 ^ v) * 0x01000193) & 0xffffffff
mem[0x2000000:0x2000000 + M * N] = W8.reshape(-1)
mem[0x3000000:0x3000000 + N] = x8
mem[0x300FFF8:0x300FFFC] = np.frombuffer(np.uint32(0x46503845).tobytes(), dtype=np.uint8)   # 'FP8E'
import struct
yf = [struct.unpack("<f", struct.pack("<I", v))[0] for v in y8[:4]]
words = mem.view("<u8")
with open(f"{out}/npx.hex", "w") as f:
    f.write("\n".join(f"{int(v):016x}" for v in words.tolist())); f.write("\n")
json.dump({"big_hash": f"{h:08x}", "fp8_hash": f"{h8:08x}", "fp8_y0_3": yf, "M": M, "N": N, "shift": SH,
           "y0": int(y[0]), "y_max": int(abs(y).max())},
          open(f"{out}/expected.json", "w"), indent=1)
print(f"big hash {h:08x}, |y| max {abs(y).max()}; fp8 hash {h8:08x}, y[0..3] = {yf}")
