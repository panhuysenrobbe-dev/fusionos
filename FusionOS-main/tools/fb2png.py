#!/usr/bin/env python3
"""Framebuffer dump -> PNG (no external libraries).
  fb2png.py IN.hex OUT.png                      GPU raster VRAM: 160x120 RGB565, one pixel per line
  fb2png.py --argb W H IN.hex OUT.png [HASH]    display frame: ARGB8888 (0xAARRGGBB), one pixel per line;
                                                prints the FNV-1a hash the testbench prints for a scanned frame
"""
import sys, zlib, struct

def png(w, h, rows, ctype):
    def chunk(t, d): return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, ctype, 0, 0, 0)) +
            chunk(b"IDAT", zlib.compress(b"".join(rows), 6)) + chunk(b"IEND", b""))

a = sys.argv[1:]
if a and a[0] == "--argb":
    W, H, src, dst = int(a[1]), int(a[2]), a[3], a[4]
    px = [int(l, 16) for l in open(src) if l.strip()]
    assert len(px) >= W * H, f"{src}: {len(px)} pixels, need {W*H}"
    h = 0x811C9DC5
    for v in px[:W * H]: h = ((h ^ v) * 0x01000193) & 0xffffffff
    rows = []
    for y in range(H):
        r = bytearray(b"\0")
        for v in px[y * W:(y + 1) * W]:
            r += bytes(((v >> 16) & 255, (v >> 8) & 255, v & 255, (v >> 24) & 255))
        rows.append(bytes(r))
    open(dst, "wb").write(png(W, H, rows, 6))
    print(f"{dst}: {W}x{H} ARGB8888, hash={h:08x}")
else:
    W, H = 160, 120
    px = [int(l, 16) for l in open(a[0]) if l.strip()]
    rows = []
    for y in range(H):
        r = bytearray(b"\0")
        for x in range(W):
            v = px[y * W + x]
            R, G, B = (v >> 11) & 31, (v >> 5) & 63, v & 31
            r += bytes(((R << 3) | (R >> 2), (G << 2) | (G >> 4), (B << 3) | (B >> 2)))
        rows.append(bytes(r))
    open(a[1], "wb").write(png(W, H, rows, 2))
