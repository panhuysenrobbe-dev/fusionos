#!/usr/bin/env python3
"""Collect synthesis + simulation results into build/results.json for the dashboard."""
import json, re, glob, os
GE = {'NOT': 0.67, 'NAND': 1.0, 'NOR': 1.0, 'AND': 1.33, 'OR': 1.33, 'XOR': 2.33, 'XNOR': 2.33, 'MUX': 2.33}
FF_GE = 5.5
def stat(name):
    txt = open(f"build/synth/{name}.stat").read()
    cells = {m.group(1): int(m.group(2)) for m in re.finditer(r"\$_(\w+?)_\s+(\d+)", txt)}
    ge = ff = gates = 0
    for k, v in cells.items():
        if 'DFF' in k: ff += v; ge += v * FF_GE
        else: gates += v; ge += v * GE.get(k, 1.0)
    depth = int(re.search(r"length=(\d+)", open(f"build/synth/{name}.ltp").read()).group(1))
    return dict(gates=gates, flops=ff, ge=round(ge), depth=depth)
mem_bits = {   # on-chip memories kept as SRAM macros (bits)
    'core_x': 31*32 + 4096*2 + 8*32 + 8*127, 'core_p': 31*32 + 256*2 + 8*32 + 8*119, 'core_e': 31*32 + 8*119,
    'fabric': 4 * 16384 * 32, 'npu': 4096*8*2 + 8*512*32, 'gpu': 19200*16, 'dma': 0, 'clint': 0}
blocks = {}
for n in mem_bits:
    b = stat(n); b['mem_bits'] = mem_bits[n]; blocks[n] = b
count = {'core_x': 2, 'core_p': 4, 'core_e': 4, 'fabric': 1, 'npu': 1, 'gpu': 1, 'dma': 1, 'clint': 1}
tot_ge = sum(blocks[n]['ge'] * c for n, c in count.items())
tot_ff = sum(blocks[n]['flops'] * c for n, c in count.items())
tot_mem = sum(blocks[n]['mem_bits'] * c for n, c in count.items())
logic_tr = tot_ge * 4                   # ~4 transistors per NAND2-equivalent
sram_tr = tot_mem * 6                   # 6T bit cells
# --- simulation results
isa = {}
for f in glob.glob("build/isa_*.json"):
    d = json.load(open(f)); isa[os.path.basename(f)[4:-5]] = d
log = open("build/soc_run.log").read()
soc_tests = [(m.group(1), m.group(2)) for m in re.finditer(r"\[(PASS|FAIL)\] (.+)", log)]
metrics = {m.group(1): int(m.group(2)) for m in re.finditer(r"METRIC (\w+) (\d+)", log)}
stats = [dict((k, int(v)) for k, v in re.findall(r"(\w+)=(\d+)", l)) for l in log.splitlines() if l.startswith("STAT hart=")]
seen = {}
for s_ in stats: seen[s_['hart']] = s_
cm = {}
for f in glob.glob("build/cm_*.log"):
    t = open(f).read()
    m1 = re.search(r"Total ticks\s*:\s*(\d+)", t); m2 = re.search(r"Iterations\s*:\s*(\d+)", t)
    if m1 and m2:
        cm[os.path.basename(f)[3:-4]] = dict(ticks=int(m1.group(1)), iters=int(m2.group(1)),
            cm_mhz=round(int(m2.group(1)) * 1e6 / int(m1.group(1)), 3), valid="Correct operation validated" in t)
res = dict(coremark=cm, blocks=blocks, count=count, total_ge=tot_ge, total_flops=tot_ff, total_mem_bits=tot_mem,
           logic_transistors=logic_tr, sram_transistors=sram_tr, isa=isa, soc_tests=soc_tests,
           metrics=metrics, harts=[seen[k] for k in sorted(seen)],
           soc_cycles=int(re.search(r"POWEROFF code=\d+ cycles=(\d+)", log).group(1)))
json.dump(res, open("build/results.json", "w"), indent=1)
for n, b in blocks.items(): print(f"{n:8s} x{count[n]}  gates {b['gates']:6d}  flops {b['flops']:5d}  GE {b['ge']:7d}  depth {b['depth']:3d}  mem {b['mem_bits']} b")
print("total GE", tot_ge, "flops", tot_ff, "mem bits", tot_mem, "transistors ~", logic_tr + sram_tr)
print("ISA:", {k: sum(r == 'PASS' for r in v['results'].values()) for k, v in isa.items()})
print("SoC:", sum(p == 'PASS' for p, _ in soc_tests), "/", len(soc_tests))
print("CoreMark:", cm)
