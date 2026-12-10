#!/usr/bin/env python3
"""Run every official riscv-test on a given core config; write JSON results."""
import glob, json, os, subprocess, sys
from concurrent.futures import ThreadPoolExecutor
sim, label, out = sys.argv[1], sys.argv[2], sys.argv[3]   # sim = command prefix
tests = sorted(glob.glob(os.environ.get("ISA", "build/isa") + "/*.hex"))
def run(hexf):
    name = os.path.basename(hexf)[:-4]
    toh = open(hexf[:-4] + ".tohost").read().strip()
    cmd = sim.split() + [f"+hex={hexf}", f"+tohost={toh}", "+max=200000"]
    try:
        o = subprocess.run(cmd, capture_output=True, text=True, timeout=int(os.environ.get("ISA_TIMEOUT", "900"))).stdout
    except subprocess.TimeoutExpired:
        o = "RESULT TIMEOUT"
    res = "PASS" if "RESULT PASS" in o else ("FAIL " + next((l for l in o.splitlines() if "RESULT" in l), "no result")).strip()
    return name, res
with ThreadPoolExecutor(os.cpu_count()) as ex:
    results = dict(ex.map(run, tests))
npass = sum(r == "PASS" for r in results.values())
print(f"{label}: PASS {npass} FAIL {len(results) - npass}")
for n, r in results.items():
    if r != "PASS": print("  ", n, r)
json.dump({"config": label, "results": results}, open(out, "w"), indent=1)
