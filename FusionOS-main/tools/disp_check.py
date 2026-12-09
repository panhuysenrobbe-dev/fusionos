#!/usr/bin/env python3
"""Check a disp_test run (simulator log with +frames): every scanned frame must be exactly frame A until the flip,
the frame in progress at the flip must still be A (no tearing), and the frames after it exactly B.
   disp_check.py run.log      exit 0 = pass"""
import re, sys
t = open(sys.argv[1]).read()
m = re.search(r"disp_test: ([0-9a-f]{8}) x ([0-9a-f]{8})", t)
W, H = int(m[1], 16), int(m[2], 16)
def pa(x, y): return 0xFF000000 | ((x * 7 + y * 13) & 255) << 16 | ((x ^ y) & 255) << 8 | ((x * y) & 255)
def pb(x, y): return 0x80000000 | ((x + 3 * y) & 255) << 16 | ((200 - x) & 255) << 8 | ((y * 5) & 255)
def fnv(f):
    h = 0x811C9DC5
    for y in range(H):
        for x in range(W): h = ((h ^ f(x, y)) * 0x01000193) & 0xffffffff
    return h
A, B = fnv(pa), fnv(pb)
# the testbench's DISPLAY lines can land in the middle of a console line: split them out, keeping the order
con, ev, seen = "", [], set()
for piece in re.split(r"(DISPLAY frame=\d+ hash=[0-9a-f]{8} pixels=\d+ cycle=\d+\n?)", t):
    mm = re.match(r"DISPLAY frame=\d+ hash=([0-9a-f]{8})", piece)
    if mm: ev.append(("frame", int(mm[1], 16))); continue
    con += piece
    for k, txt in (("ready", "frame A ready"), ("flip", "flip requested")):   # a marker counts once it is complete
        if k not in seen and txt in con: seen.add(k); ev.append((k, 0))
seq, phase, ok, why = [], None, True, []
for k, h in ev:
    if k != "frame": phase = k; continue
    seq.append(h)
    if phase == "ready": why.append("A" if h == A else "?")
    elif phase == "flip": why.append("A*" if h == A and "A*" not in why and "B" not in why else "B" if h == B else "?"); 
r = "".join(w + " " for w in why).strip()
pre = why[:why.index("A*")] if "A*" in why else []
ok = "A*" in why and len(pre) >= 2 and all(w == "A" for w in pre) and why[-1] == "B" and "?" not in why \
     and "DISP TEST PASS" in con and "POWEROFF code=0" in con
print(f"disp_check {W}x{H}: hashA={A:08x} hashB={B:08x} frames after setup: {r} -> {'PASS' if ok else 'FAIL'}")
sys.exit(0 if ok else 1)
