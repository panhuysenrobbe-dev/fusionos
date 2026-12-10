#!/usr/bin/env python3
"""GEMV report: checks the run (hashes vs Python, normal == PIM) and estimates energy and power from the engine's
counters.   gemv_report.py LOG EXPECTED.json OUT.json [label]

Energy model (estimates; every constant is an assumption stated here, not a measurement):
  E_CH   = 4.0 pJ/bit  data over the LPDDR5X channel (Micron quotes ~4 pJ/bit for LPDDR5X; array + I/O)
  E_PIM  = 0.8 pJ/bit  data read inside a bank by a PIM unit (20% of E_CH: SK hynix states ~80% lower power for
                       GDDR6-AiM because data does not leave the DRAM)
  E_MAC  = 0.15 pJ     one INT8 MAC + int32 accumulate + x-buffer read in the NPU (3-5 nm class; Horowitz ISSCC 2014
                       gives ~0.2 pJ for an 8-bit multiply and ~0.1 pJ for a 32-bit add at 45 nm)
  E_PMAC = 0.30 pJ     one INT8 MAC in a PIM unit (DRAM process logic is ~2x less efficient)
  E_MAC8 = 0.25 pJ     one FP8 E4M3 MAC with exact (wide fixed-point) accumulation in the NPU; E_PMAC8 = 0.45 pJ in PIM
  P_BG   = 55 mW       channel background (active standby + refresh) 40 mW + engine idle/clock 15 mW
  clock  = 1 GHz
"""
import json, os, re, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
E_CH, E_PIM, E_MAC, E_PMAC, P_BG = 4.0, 0.8, 0.15, 0.30, 0.055
E_MAC8, E_PMAC8 = 0.25, 0.45
log, exp, out = sys.argv[1], sys.argv[2], sys.argv[3]
t = open(log).read()
X = json.load(open(exp))
runs = {}
for m in re.finditer(r"^GEMV name=(\S+) (.*)$", t, re.M):
    d = dict(kv.split("=", 1) for kv in m[2].split() if "=" in kv)
    runs[m[1]] = {k: (v if k == "hash" else int(v)) for k, v in d.items()}
cpu = {m[1]: dict(cycles=int(m[2]), mac=int(m[3]), hash=m[4]) for m in re.finditer(r"CPU name=(\S+) cycles=(\d+) mac=(\d+) hash=(\S+)", t)}
res = dict(pass_test="GEMV TEST PASS" in t and "POWEROFF code=0" in t, runs={}, cpu=cpu, checks={})
for n, r in runs.items():
    pim = n.endswith("pim")
    us = r["cycles"] / 1000.0
    e_ch = (r["rd"] + r["wr"]) * 8 * E_CH * 1e-6                  # uJ
    e_in = r["pbytes"] * 8 * E_PIM * 1e-6
    fp8 = n.startswith("big_fp8") or n.startswith("f")
    e_mac = r["mac"] * ((E_PMAC8 if pim else E_MAC8) if fp8 else (E_PMAC if pim else E_MAC)) * 1e-6
    e_bg = P_BG * us                                               # W * us = uJ
    e = e_ch + e_in + e_mac + e_bg
    res["runs"][n] = dict(r, us=us, gbps=(r["rd"] + r["pbytes"]) / r["cycles"], mac_per_clk=r["mac"] / r["cycles"],
                          e_channel_uJ=e_ch, e_inbank_uJ=e_in, e_mac_uJ=e_mac, e_background_uJ=e_bg, e_total_uJ=e,
                          power_W=e / us, pj_per_mac=e * 1e6 / r["mac"], tops_per_W=2 * r["mac"] / (e * 1e-6) / 1e12)
c = res["checks"]
g2 = re.search(r"NPXGEN gen=(\d+) channels=(\d+) zhbm=(\d+)", t)
gen, nch, zh = (int(g2[1]), int(g2[2]), int(g2[3])) if g2 else (1, 1, 0)
res["npx"] = dict(gen=gen, channels=nch, zhbm=zh)
# independent analytic timing bounds (contiguous streams and PIM): bursts + refreshes <= cycles <= that + slack
for n, r in runs.items():
    if gen >= 2:
        # generation 2: NCH channels, each at most RATE bytes per clock; all channels refresh together (RFC clocks)
        # PIM group: serial = tFAW ramp + tRP + tRCD + column operations + read-out; overlapped (2026-12-01) = the
        # next group's precharge/activates start when the column operations end, so the read-out is hidden
        rate, rfc, grp, grpo = ((32.0, 274, 12 * 3 + 14 + 14 + 256 + 16 + 2, 12 * 3 + 14 + 14 + 256) if zh else
                                (19.2, 298, 20 * 3 + 18 + 18 + 213 + 28 + 2, 20 * 3 + 18 + 18 + 213))
        rf = max(0, r["ref"] // nch - 1) * rfc
        if r["pops"]:
            groups = -(-(r["pops"] // 64 // nch) // 16)
            lo = groups * grpo + rf
            hi = int((groups * grp + rf) * 1.15) + 2000 + (r["ref"] // nch + 1) * 600
        elif n in ("big", "big_fp8"):
            lo = int((r["rd"] + r["wr"]) / (nch * rate)) + rf
            hi = int(lo * 1.05) + 400 + (r["ref"] // nch + 1) * 340
        else: continue
        res["runs"][n]["bounds"] = [lo, hi]
        c[f"{n}_timing_in_bounds"] = lo <= r["cycles"] <= hi
        continue
    if r["pops"]:
        # a refresh already running at the start counts in "ref" but may be nearly over: count ref-1 in the floor
        lo = (r["pops"] // 64 + 15) // 16 * 255 + max(0, r["ref"] - 1) * 298 + (r["rd"] + r["wr"]) // 32
        hi = lo + r["ref"] * 600 + 300               # each refresh: up to 300 waiting + 298 refreshing
    elif n in ("big", "big_fp8", "s48x96", "s64x128_i8", "f48x96"):
        lo = (r["rd"] + r["wr"]) // 32 + max(0, r["ref"] - 1) * 298
        hi = int(lo * 1.03) + 200 + r["ref"] * 340   # each refresh: 298 + re-opening pages
    else: continue
    res["runs"][n]["bounds"] = [lo, hi]
    c[f"{n}_timing_in_bounds"] = lo <= r["cycles"] <= hi
# exact cycle baseline (recorded from the reviewed design) when given
import os
bf = os.environ.get("GEMV_BASELINE")
if bf and os.path.exists(bf):
    B = json.load(open(bf))
    c["cycles_equal_baseline"] = all(runs.get(n, {}).get("cycles") == v for n, v in B.items())
if "big" in runs or os.environ.get("GEMV_NEED_BIG"): c["big_hash_matches_python"] = runs.get("big", {}).get("hash") == X["big_hash"]
if "big_pim" in runs: c["big_pim_hash_matches_python"] = runs["big_pim"]["hash"] == X["big_hash"]
if "big_fp8" in runs or os.environ.get("GEMV_NEED_BIG"): c["big_fp8_hash_matches_python"] = runs.get("big_fp8", {}).get("hash") == X["fp8_hash"]
if "big_fp8_pim" in runs: c["big_fp8_pim_hash_matches_python"] = runs["big_fp8_pim"]["hash"] == X["fp8_hash"]
for n in runs:
    if n.endswith("_pim") and n[:-4] in runs: c[f"{n[:-4]}_normal_eq_pim"] = runs[n]["hash"] == runs[n[:-4]]["hash"]
# small FP8 cases: hashes against Python (same data generators as the C test)
import gemv_small_ref
SR = gemv_small_ref.expected()
for n, r in runs.items():
    base = n[:-4] if n.endswith("_pim") else n
    if base in SR: c[f"{n}_matches_python"] = r["hash"] == SR[base]
c["test_pass"] = res["pass_test"]
res["all_ok"] = all(c.values())
if len(sys.argv) > 4: res["label"] = sys.argv[4]
json.dump(res, open(out, "w"), indent=1)
print(f"{'run':18} {'cycles':>9} {'GB/s':>6} {'MAC/clk':>8} {'energy uJ':>10} {'power W':>8} {'pJ/MAC':>7}")
for n, r in res["runs"].items():
    print(f"{n:18} {r['cycles']:9d} {r['gbps']:6.1f} {r['mac_per_clk']:8.1f} {r['e_total_uJ']:10.2f} {r['power_W']:8.3f} {r['pj_per_mac']:7.2f}")
for n, r in cpu.items(): print(f"{n:18} {r['cycles']:9d}  CPU software: {r['mac'] / r['cycles']:.3f} MAC/clk")
print("checks:", c, "->", "ALL OK" if res["all_ok"] else "FAIL")
sys.exit(0 if res["all_ok"] else 1)
