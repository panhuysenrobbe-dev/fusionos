#!/usr/bin/env python3
"""Check a pmu_test run: the measured power of each phase against the PMU's per-core model (sum of the states the
cores were in), and that every core received exactly as many clock edges as the PMU says it was clocked.
   pmu_check.py LOG"""
import re, sys
t = open(sys.argv[1]).read()
ph = {m[1]: int(m[2]) for m in re.finditer(r"PMU phase=(\S+) mw=(\d+)", t)}
npu = {m[1]: int(m[2]) for m in re.finditer(r"PMU phase=(\S+) mw=\d+ .*npu_mw=(\d+)", t)}   # X1: NPU memory background
cores = [dict(zip(("run", "wfi", "gated", "mr", "mw", "mg", "off", "mo"), map(int, m.groups()[1:]))) | {"h": int(m[1])}
         for m in re.finditer(r"PMU core=(\d+) run=(\d+) wfi=(\d+) gated=(\d+) mw_run=(\d+) mw_wfi=(\d+) mw_gated=(\d+) off=(\d+) mw_off=(\d+)", t)]
U = 120
exp = {"all_busy": U + sum(c["mr"] for c in cores),
       "9_in_wfi_clock_on": U + cores[0]["mr"] + sum(c["mw"] for c in cores[1:]),
       "9_clock_gated": U + cores[0]["mr"] + sum(c["mg"] for c in cores[1:]),
       "9_power_off": U + cores[0]["mr"] + sum(c["mo"] for c in cores[1:])}
exp = {k: v + npu.get(k, 0) for k, v in exp.items()}
ok = all(ph.get(k) == v for k, v in exp.items()) and len(cores) > 0
wk = re.search(r"PMU wake_from_off_cyc=(\d+) pg_wake=(\d+) pg_events=(\d+)", t)
ok = ok and bool(wk) and int(wk[1]) >= int(wk[2]) and int(wk[3]) >= len(cores) - 1
edges = [tuple(map(int, m.groups())) for m in re.finditer(r"PMUSTAT hart=(\d+) clock_edges=(\d+) run=(\d+) wfi=(\d+) gated=(\d+)", t)]
eok = len(edges) == len(cores) and all(e == r + w for _, e, r, w, g in edges)
gated_edges = sum(g for *_, g in edges)
wb = [int(x) for x in re.findall(r"PMUSTAT hart=\d+ .* wfi_busy=(\d+)", t)]
wbok = all(x == 0 for x in wb)                     # no write from a core while it was in WFI (old logs: no field)
eok = eok and wbok
ok = ok and eok and "PMU TEST PASS" in t
print(f"pmu_check: phases {ph} expected {exp}; clock edges == clocked cycles on all {len(edges)} cores: {eok} "
      f"({gated_edges} edges withheld); wake from off {wk[1] if wk else '?'} clocks (>= {wk[2] if wk else '?'}); writes during WFI: {sum(wb) if wb else 'n/a'} clocks -> {'PASS' if ok else 'FAIL'}")
sys.exit(0 if ok else 1)
