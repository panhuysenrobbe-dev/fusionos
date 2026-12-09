#!/usr/bin/env python3
"""render_def.py — draw a routed DEF (cells + every routed wire, coloured by metal layer) to PNG.
usage: render_def.py final.def out.png [px]"""
import re, sys
import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt
from matplotlib.collections import LineCollection, PatchCollection
from matplotlib.patches import Rectangle

DEF, OUT = sys.argv[1], sys.argv[2]
PX = int(sys.argv[3]) if len(sys.argv) > 3 else 1600
LEF = "/home/claude/the-openroad-project/orfs/flow/platforms/asap7/lef/asap7sc7p5t_28_R_1x_220121a.lef"
size, cur = {}, None
for l in open(LEF):
    t = l.split()
    if not t: continue
    if t[0] == "MACRO": cur = t[1]
    elif t[0] == "SIZE" and cur: size[cur] = (float(t[1]), float(t[3]))
txt = open(DEF).read()
dbu = int(re.search(r"UNITS DISTANCE MICRONS (\d+)", txt).group(1))
da = list(map(int, re.search(r"DIEAREA \( (-?\d+) (-?\d+) \) \( (-?\d+) (-?\d+) \)", txt).groups()))
W, H = (da[2] - da[0]) / dbu, (da[3] - da[1]) / dbu

LAYER_C = {"M1": "#5a6470", "M2": "#3d8bff", "M3": "#ff5c5c", "M4": "#43d17f", "M5": "#f2c14e",
           "M6": "#b46cff", "M7": "#2bd4c8", "M8": "#ff9d3d", "M9": "#ffffff"}
segs = {k: [] for k in LAYER_C}
def collect(section, special):
    for blk in section.split(";"):
        for m in re.finditer(r"(?:ROUTED|NEW)\s+(M\d)\s+(\d+\s+)?(?:\+\s+SHAPE\s+\S+\s+)?((?:\(\s*[-\d*]+\s+[-\d*]+(?:\s+-?\d+)?\s*\)\s*(?:[A-Za-z]\S*\s*)?)+)", blk):
            layer = m.group(1)
            pts, last = [], None
            for x, y in re.findall(r"\(\s*([-\d*]+)\s+([-\d*]+)", m.group(3)):
                px = last[0] if x == "*" else int(x) / dbu
                py = last[1] if y == "*" else int(y) / dbu
                last = (px, py); pts.append(last)
            for a, b in zip(pts, pts[1:]): segs[layer].append((a, b, special))
s0 = txt.index("\nSPECIALNETS") if "\nSPECIALNETS" in txt else None
if s0: collect(txt[s0:txt.index("END SPECIALNETS")], True)
collect(txt[txt.index("\nNETS"):txt.index("END NETS")], False)

cells = []
sec = txt[txt.index("\nCOMPONENTS"):txt.index("END COMPONENTS")]
for m in re.finditer(r"-\s+\S+\s+(\S+)(?:[^;]*?)\+\s+(?:PLACED|FIXED)\s+\(\s*(-?\d+)\s+(-?\d+)\s*\)", sec):
    c = m.group(1); w, h = size.get(c, (0, 0))
    if w == 0: continue
    kind = ("fill" if re.match(r"(FILLER|DECAP|TAPCELL)", c) else "ff" if re.match(r"(DFF|DHL|DLL|SDF|ASYNC)", c)
            else "buf" if re.match(r"(BUF|HB)", c) else "logic")
    cells.append((int(m.group(2)) / dbu, int(m.group(3)) / dbu, w, h, kind))

fig = plt.figure(figsize=(PX / 100, PX / 100 * H / W), dpi=100)
ax = fig.add_axes([0, 0, 1, 1]); ax.set_xlim(0, W); ax.set_ylim(0, H); ax.axis("off")
fig.patch.set_facecolor("#080a0c")
CC = {"fill": "#14181d", "ff": "#7a4a1d", "buf": "#2a4f6e", "logic": "#3a4250"}
for kind in ("fill", "logic", "buf", "ff"):
    ax.add_collection(PatchCollection([Rectangle((x, y), w, h) for x, y, w, h, k in cells if k == kind],
                                      facecolor=CC[kind], edgecolor="none"))
for layer in ("M2", "M3", "M4", "M5", "M6", "M7"):
    sl = [(a, b) for a, b, sp in segs[layer] if not sp]
    if sl: ax.add_collection(LineCollection(sl, colors=LAYER_C[layer], linewidths=0.35, alpha=0.85))
for layer in ("M1", "M2", "M5", "M6"):
    sl = [(a, b) for a, b, sp in segs[layer] if sp]
    if sl: ax.add_collection(LineCollection(sl, colors="#c9a227" if layer in ("M5", "M6") else "#6b5a3a",
                                            linewidths=1.6 if layer in ("M5", "M6") else 0.5, alpha=0.55))
fig.savefig(OUT, facecolor=fig.get_facecolor())
print("cells", len(cells), {k: len(v) for k, v in segs.items() if v})
