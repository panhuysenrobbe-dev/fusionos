#!/usr/bin/env python3
"""Independent reference for sw/m4_selftest.c: computes the expected 1080x2340 ARGB8888 frame and compares it with
the simulator's dumps.   m4_ref.py frame.hex [panel.hex]"""
import sys
W, H = 1080, 2340
def argb(a, r, g, b): return a << 24 | r << 16 | g << 8 | b
def blend(d, s, al):
    o = 0xFF000000
    for sh in (0, 8, 16):
        dc, sc = (d >> sh) & 255, (s >> sh) & 255
        o |= (dc + (((sc - dc) * al) >> 8)) << sh
    return o
def in_rrect(x, y, x0, y0, x1, y1, r):
    if x < x0 or x >= x1 or y < y0 or y >= y1: return False
    cx = x0 + r if x < x0 + r else (x1 - r - 1 if x >= x1 - r else x)
    cy = y0 + r if y < y0 + r else (y1 - r - 1 if y >= y1 - r else y)
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r

fb = [0] * (W * H)
for y in range(H):
    c = argb(255, 18 + y * 70 // H, 30 + y * 110 // H, 90 + y * 140 // H)
    fb[y * W:(y + 1) * W] = [c] * W
for y in range(96): fb[y * W:(y + 1) * W] = [argb(255, 10, 12, 20)] * W
for y in range(900, 1300):
    for x in range(340, 740):
        if (x - 540) ** 2 + (y - 1100) ** 2 <= 190 * 190: fb[y * W + x] = blend(fb[y * W + x], argb(255, 255, 140, 40), 200)
for y in range(700, 1500):
    for x in range(90, 990):
        if not in_rrect(x, y, 90, 700, 990, 1500, 64): continue
        rim = not in_rrect(x, y, 93, 703, 987, 1497, 61)
        fb[y * W + x] = blend(fb[y * W + x], 0xFFFFFFFF, 150 if rim else 90)
for y in range(40, 56):
    for x in range(1032, 1048): fb[y * W + x] = 0xFF40D030
for y in range(128):
    for x in range(128):
        fb[(1800 + y) * W + 476 + x] = argb(255, 240, 240, 250) if ((x >> 4) ^ (y >> 4)) & 1 else argb(255, 2 * x, 60, 2 * y)

h = 0x811C9DC5
for v in fb: h = ((h ^ v) * 0x01000193) & 0xffffffff
print(f"reference frame hash={h:08x}")
bad = 0
for fn in sys.argv[1:]:
    px = [int(l, 16) for l in open(fn) if l.strip()]
    diff = [i for i in range(W * H) if px[i] != fb[i]]
    print(f"{fn}: {len(px)} pixels, {len(diff)} differ from the reference" +
          (f" (first at x={diff[0] % W} y={diff[0] // W}: {px[diff[0]]:08x} vs {fb[diff[0]]:08x})" if diff else ""))
    bad += len(diff) > 0
sys.exit(bad)
