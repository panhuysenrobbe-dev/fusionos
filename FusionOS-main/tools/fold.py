#!/usr/bin/env python3
"""
fold.py — LogicFolding (2-tier face-to-face hybrid-bonded logic) model on a REAL placed design.

Input : the placed+routed DEF from OpenROAD and the ASAP7 standard-cell LEF.
Method: Shrunk-2D (the standard academic flow for monolithic/hybrid-bonded 3D logic):
  1. keep the real 2D placement topology, shrink the footprint to 1/2  -> every net is 1/sqrt(2) shorter
  2. partition cells into two tiers inside small bins (area-balanced per bin, so each tier is
     locally full and the folded footprint really is half), with an FM-style pass that moves
     cells to un-cut nets
  3. every net that ends up with pins on both tiers needs >= 1 vertical connection (hybrid bond)
  4. check that count against what a given bond pitch can physically supply in the folded footprint
Also models the naive alternative ("just stack layers"): whole blocks on different tiers ->
footprint halves at the SoC level but no wire inside a block gets shorter.

Usage: fold.py <final.def> <out.json> [bin_um] [bond_pitch_um]
"""
import json, math, re, sys, random
from collections import defaultdict

DEF, OUT = sys.argv[1], sys.argv[2]
BIN = float(sys.argv[3]) if len(sys.argv) > 3 else 4.0       # partition bin (um, in 2D coords)
PITCH = float(sys.argv[4]) if len(sys.argv) > 4 else 1.5     # hybrid-bond pitch (um), Huawei: 1.5
LEF = "/home/claude/the-openroad-project/orfs/flow/platforms/asap7/lef/asap7sc7p5t_28_R_1x_220121a.lef"
random.seed(1)

# ---------------------------------------------------------------- LEF cell sizes
size = {}
cur = None
for l in open(LEF):
    t = l.split()
    if not t: continue
    if t[0] == "MACRO": cur = t[1]
    elif t[0] == "SIZE" and cur: size[cur] = (float(t[1]), float(t[3]))
    elif t[0] == "END" and len(t) > 1 and t[1] == cur: cur = None

# ---------------------------------------------------------------- DEF
txt = open(DEF).read()
dbu = int(re.search(r"UNITS DISTANCE MICRONS (\d+)", txt).group(1))
da = list(map(int, re.search(r"DIEAREA \( (-?\d+) (-?\d+) \) \( (-?\d+) (-?\d+) \)", txt).groups()))
die_w, die_h = (da[2] - da[0]) / dbu, (da[3] - da[1]) / dbu

comp = {}                         # name -> (cell, x, y, area)
sec = txt[txt.index("\nCOMPONENTS"):txt.index("END COMPONENTS")]
for m in re.finditer(r"-\s+(\S+)\s+(\S+)(?:[^;]*?)\+\s+(?:PLACED|FIXED)\s+\(\s*(-?\d+)\s+(-?\d+)\s*\)", sec):
    n, c, x, y = m.group(1), m.group(2), int(m.group(3)) / dbu, int(m.group(4)) / dbu
    w, h = size.get(c, (0.0, 0.0))
    comp[n] = (c, x + w / 2, y + h / 2, w * h)

pins = {}
if "\nPINS" in txt:
    sec = txt[txt.index("\nPINS"):txt.index("END PINS")]
    for blk in sec.split(";"):
        m = re.search(r"-\s+(\S+)", blk); p = re.search(r"PLACED\s+\(\s*(-?\d+)\s+(-?\d+)", blk)
        if m and p: pins[m.group(1)] = (int(p.group(1)) / dbu, int(p.group(2)) / dbu)

nets = []                         # list of (name, [cells], [io xy], is_clock)
sec = txt[txt.index("\nNETS"):txt.index("END NETS")]
for blk in sec.split(";"):
    m = re.search(r"-\s+(\S+)", blk)
    if not m: continue
    head = blk.split("+")[0]                     # connections come before any '+' keyword
    cells, ios = [], []
    for a, b in re.findall(r"\(\s*(\S+)\s+(\S+)\s*\)", head):
        if a == "PIN":
            if b in pins: ios.append(pins[b])
        elif a in comp: cells.append(a)
    if len(cells) + len(ios) >= 2:
        nets.append((m.group(1), cells, ios, "USE CLOCK" in blk))

def hpwl(points):
    xs = [p[0] for p in points]; ys = [p[1] for p in points]
    return (max(xs) - min(xs)) + (max(ys) - min(ys))

logic = [n for n, v in comp.items() if v[3] > 0 and not re.match(r"(TAPCELL|FILLER|DECAP|FILL)", v[0])]
logic_set = set(logic)
area_logic = sum(comp[n][3] for n in logic)
wl2d = sum(hpwl([comp[c][1:3] for c in cl] + io) for _, cl, io, _ in nets)

# ---------------------------------------------------------------- tier partition (bin-local, FM-style)
tier = {}
bins = defaultdict(list)
for n in logic: bins[(int(comp[n][1] // BIN), int(comp[n][2] // BIN))].append(n)
cell_nets = defaultdict(list)
for i, (_, cl, _, _) in enumerate(nets):
    for c in cl:
        if c in logic_set: cell_nets[c].append(i)
# initial: within each bin sort by x and alternate area-greedy -> balanced
bin_area = {}
for b, cl in bins.items():
    cl.sort(key=lambda n: (comp[n][1], comp[n][2]))
    a = [0.0, 0.0]
    for n in cl:
        t = 0 if a[0] <= a[1] else 1
        tier[n] = t; a[t] += comp[n][3]
    bin_area[b] = a
for n in comp:
    if n not in tier: tier[n] = 0          # taps/fillers: irrelevant for cut
binof = {n: b for b, cl in bins.items() for n in cl}
cnt = [[0, 0] for _ in nets]               # pins per tier on each net
for i, (_, cl, io, _) in enumerate(nets):
    for c in cl:
        if c in logic_set: cnt[i][tier[c]] += 1
    cnt[i][0] += len(io)                   # I/O pins live on the bottom tier
def cut_count(): return sum(1 for a, b in cnt if a and b)
cut0 = cut_count()
TOL = 0.12                                 # per-bin area imbalance allowed
for _pass in range(4):
    moved = 0
    order = logic[:]; random.shuffle(order)
    for n in order:
        f = tier[n]; t = 1 - f; g = 0
        for i in cell_nets[n]:
            a = cnt[i]
            if a[f] == 1 and a[t] > 0: g += 1      # net becomes un-cut
            if a[t] == 0 and a[f] > 1: g -= 1      # net becomes cut
        if g <= 0: continue
        b = binof[n]; ba = bin_area[b]; ar = comp[n][3]; tot = ba[0] + ba[1]
        if (ba[t] + ar) - (ba[f] - ar) > TOL * tot + 2 * ar: continue
        tier[n] = t; ba[f] -= ar; ba[t] += ar; moved += 1
        for i in cell_nets[n]: cnt[i][f] -= 1; cnt[i][t] += 1
    if not moved: break
cut = cut_count()
imb = max(abs(a[0] - a[1]) for a in bin_area.values() if a[0] + a[1] > 0)

# ---------------------------------------------------------------- results
fold_fp = die_w * die_h / 2                # footprint of the folded block (um^2)
bond_capacity = fold_fp / (PITCH * PITCH)  # bonds a full-area array at this pitch can supply
k = 1 / math.sqrt(2)
res = dict(
    die_um=[round(die_w, 3), round(die_h, 3)], die_area_um2=round(die_w * die_h, 1),
    logic_cells=len(logic), logic_cell_area_um2=round(area_logic, 1), nets=len(nets),
    hpwl_2d_um=round(wl2d, 1), hpwl_fold_um=round(wl2d * k, 1), wire_reduction=round(1 - k, 4),
    bin_um=BIN, cut_nets_initial=cut0, cut_nets=cut, cut_fraction=round(cut / len(nets), 4),
    fold_footprint_um2=round(fold_fp, 1), bond_pitch_um=PITCH, bond_capacity=int(bond_capacity),
    bond_utilisation=round(cut / bond_capacity, 4),
    bonds_per_mm2_needed=int(cut / (fold_fp * 1e-6)), bonds_per_mm2_available=int(1e6 / (PITCH * PITCH)),
    max_pitch_um_that_fits=round(math.sqrt(fold_fp / cut), 3),
    naive_stack=dict(note="whole blocks on separate tiers: SoC footprint halves, intra-block wires unchanged",
                     hpwl_um=round(wl2d, 1), bonds="only block-to-block buses"),
)
json.dump(res, open(OUT, "w"), indent=1)

# ---------------------------------------------------------------- accordion (paper) folds: granularity sweep
# Cut the real placement into vertical stripes of width w; even stripes stay on tier 0, odd stripes are
# mirrored onto tier 1 above their neighbour (an accordion fold).  w = W/2 is one big paper fold;
# small w approaches cell-level folding.  Each net with pins on both tiers needs a bond.
x0 = da[0] / dbu
def accordion(w):
    def m(x):
        i = int((x - x0) // w); u = (x - x0) - i * w; p_ = i // 2
        return (p_ * w + (u if i % 2 == 0 else w - u), i % 2)
    wl = 0.0; cutn = 0
    for _, cl, io, _ in nets:
        pts = [(comp[c][1], comp[c][2]) for c in cl] + list(io)
        mp = [(m(x)[0], y, m(x)[1]) for x, y in pts]
        xs = [a for a, _, _ in mp]; ys = [b for _, b, _ in mp]; ts = {t for _, _, t in mp}
        wl += (max(xs) - min(xs)) + (max(ys) - min(ys))
        cutn += (len(ts) > 1)
    return wl, cutn
sweep = []
w = die_w / 2
while w >= 0.8:
    wl, cutn = accordion(w)
    sweep.append(dict(stripe_um=round(w, 3), hpwl_um=round(wl, 1), k=round(wl / wl2d, 4), cut_nets=cutn,
                      bonds_per_mm2=int(cutn / (fold_fp * 1e-6)), fits_1p5um=cutn <= bond_capacity))
    w /= 2
fit = [r for r in sweep if r["fits_1p5um"]]
best = min(fit, key=lambda r: r["k"]) if fit else None
res["accordion_sweep"] = sweep
res["best_fit_at_pitch"] = best
res["cell_level"] = dict(k=round(k, 4), cut_nets=cut, bonds_per_mm2=res["bonds_per_mm2_needed"], fits=cut <= bond_capacity)
json.dump(res, open(OUT, "w"), indent=1)
for r in sweep: print(r)
print("best within bond budget:", best)

# ---------------------------------------------------------------- Shrunk-2D + bin-level min-cut tiers + legalisation
# Granularity sweep: partition bins of size B (in the folded footprint).  Inside each bin the cells are
# split by area into two tiers (geometric seed + FM refinement to cut fewer nets), then each tier is
# re-spread over the whole bin (rank-preserving in x), i.e. the legalisation displacement is real.
def shrunk_fold(B, passes=6):
    sx = {n: (comp[n][1] - x0) * k for n in logic}; sy = {n: (comp[n][2] - da[1] / dbu) * k for n in logic}
    bw = die_w * k
    bn = defaultdict(list)
    for n in logic: bn[(int(sx[n] // B), int(sy[n] // B))].append(n)
    t_ = {}; ba_ = {}
    for b, cl in bn.items():
        cl.sort(key=lambda n: sx[n]); tot = sum(comp[n][3] for n in cl); acc = 0.0; a = [0.0, 0.0]
        for n in cl:
            tt = 0 if acc < tot / 2 else 1; acc += comp[n][3]; t_[n] = tt; a[tt] += comp[n][3]
        ba_[b] = a
    bo = {n: b for b, cl in bn.items() for n in cl}
    cn = [[0, 0] for _ in nets]
    for i, (_, cl, io, _) in enumerate(nets):
        for c in cl:
            if c in logic_set: cn[i][t_[c]] += 1
        cn[i][0] += len(io)
    for _ in range(passes):
        mv = 0
        for n in logic:
            f = t_[n]; t = 1 - f; g = 0
            for i in cell_nets[n]:
                a = cn[i]
                if a[f] == 1 and a[t] > 0: g += 1
                if a[t] == 0 and a[f] > 1: g -= 1
            if g <= 0: continue
            a = ba_[bo[n]]; ar = comp[n][3]; tot = a[0] + a[1]
            if (a[t] + ar) - (a[f] - ar) > 0.10 * tot + 2 * ar: continue
            t_[n] = t; a[f] -= ar; a[t] += ar; mv += 1
            for i in cell_nets[n]: cn[i][f] -= 1; cn[i][t] += 1
        if not mv: break
    # legalise: per bin per tier spread cells across the bin width keeping x order
    lx = {}
    for b, cl in bn.items():
        b0 = b[0] * B; b1 = min(b0 + B, bw)
        for tt in (0, 1):
            m_ = sorted((n for n in cl if t_[n] == tt), key=lambda n: sx[n])
            for r, n in enumerate(m_): lx[n] = b0 + (r + 0.5) / len(m_) * (b1 - b0)
    wl = 0.0
    for _, cl, io, _ in nets:
        pts = [(lx[c], sy[c]) if c in logic_set else ((comp[c][1] - x0) * k, (comp[c][2] - da[1] / dbu) * k) for c in cl]
        pts += [((x - x0) * k, (y - da[1] / dbu) * k) for x, y in io]
        wl += hpwl(pts)
    cutn = sum(1 for a, b2 in cn if a and b2)
    return dict(bin_um=B, hpwl_um=round(wl, 1), k=round(wl / wl2d, 4), cut_nets=cutn,
                bonds_per_mm2=int(cutn / (fold_fp * 1e-6)), fits_1p5um=cutn <= bond_capacity,
                pitch_needed_um=round(math.sqrt(fold_fp / max(cutn, 1)), 3))
sh = []
for B in (2, 4, 8, 16, 32, 64):
    r = shrunk_fold(B); sh.append(r); print("shrunk2d", r)
res["shrunk2d_sweep"] = sh
fit2 = [r for r in sh if r["fits_1p5um"]]
res["best_shrunk2d_at_pitch"] = min(fit2, key=lambda r: r["k"]) if fit2 else None
print("best shrunk2d within budget:", res["best_shrunk2d_at_pitch"])
json.dump(res, open(OUT, "w"), indent=1)
