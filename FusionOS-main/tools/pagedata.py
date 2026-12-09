#!/usr/bin/env python3
"""Build the compact data blob the dashboard embeds (everything from real outputs)."""
import json, base64, re
r = json.load(open("build/results.json"))
# area model (stated in the page): logic 0.028 um^2 per gate-equivalent, SRAM 0.034 um^2 per bit
GE_UM2, BIT_UM2 = 0.028, 0.034
def area(b): return b['ge'] * GE_UM2 + b['mem_bits'] * BIT_UM2
B = r['blocks']
blocks = []
def add(id_, name, grp, src, logic_only=False, mem=None, part=1.0, extra=None):
    b = B[src]
    a_logic = b['ge'] * GE_UM2 * part
    a_mem = (mem if mem is not None else b['mem_bits']) * BIT_UM2
    blocks.append(dict(id=id_, name=name, grp=grp, src=src, area=round(a_logic + a_mem, 1),
                       ge=round(b['ge'] * part), flops=round(b['flops'] * part), depth=b['depth'],
                       mem=(mem if mem is not None else b['mem_bits']), **(extra or {})))
for i in range(2):  add(f"x{i}", f"Super core {i}", "cpu", "core_x", extra=dict(hart=i))
for i in range(4):  add(f"p{i}", f"Performance core {i}", "cpu", "core_p", extra=dict(hart=2+i))
for i in range(4):  add(f"e{i}", f"Efficiency core {i}", "cpu", "core_e", extra=dict(hart=6+i))
for i in range(4):  add(f"s{i}", f"SRAM bank {i} (64 KB)", "sram", "fabric", mem=16384*32, part=0)
add("xbar", "Crossbar + atomics", "uncore", "fabric", mem=0)
add("npu", "NPU (8x8 INT8 MAC array)", "npu", "npu")
add("gpu", "GPU raster engine + VRAM", "gpu", "gpu")
add("dma", "DMA engine", "uncore", "dma")
add("clint", "Timer + interrupts (CLINT)", "uncore", "clint")
isa = {}
for k, v in r['isa'].items():
    isa[k] = v['results']
log = [l for l in open("build/soc_run.log").read().splitlines()
       if l.startswith(("===", "[PASS]", "[FAIL]", "METRIC", "SOC TESTS"))]
data = dict(cm=r['coremark'], blocks=blocks, isa=isa, soc=r['soc_tests'], m=r['metrics'], harts=r['harts'],
            total_ge=r['total_ge'], flops=r['total_flops'], mem_bits=r['total_mem_bits'],
            tr=r['logic_transistors'] + r['sram_transistors'], soc_cycles=r['soc_cycles'], log=log,
            fb="data:image/png;base64," + base64.b64encode(open("build/fb.png", "rb").read()).decode())
open("build/pagedata.json", "w").write(json.dumps(data, separators=(",", ":")))
tot = sum(b['area'] for b in blocks)
print("die area um^2", round(tot), " sram share", round(sum(b['area'] for b in blocks if b['grp']=='sram')/tot*100,1), "%")
print("bytes", len(json.dumps(data)))
