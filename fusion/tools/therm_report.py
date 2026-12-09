#!/usr/bin/env python3
"""Thermal stress report for sw/therm_test.c runs (X1, all cores + NPU flat out, 10 minutes of phone time).
   therm_report.py OUT.json label=LOG [label=LOG ...]
Per run: throughput over time (core work units and NPU GEMVs per phone-second, relative to the first 10 s), the
sustained value (last 2 minutes), time to the first throttle, peak die / skin temperature, DVFS residency, average
physical power (from the thermal model: includes LogicFolding / A13 factors and the pump).
Checks: the throttle keeps the die <= 95 C + one controller step of overshoot (2 C) and the skin <= 45 C + 1 C whenever
it is on; time and work counters only move forward."""
import json, re, sys

TSCALE = 400000
out = sys.argv[1]
res = {"runs": {}}
for a in sys.argv[2:]:
    label, log = a.split("=", 1)
    t = open(log).read()
    cfg = re.search(r"THERMCFG (.*)", t)
    rows = []
    for m in re.finditer(r"^THERM t_us=(\d+) tj=(\d+) ts=(\d+) lvl=(\d+) mw=(\d+) work=(\d+) npu=(\d+)", t, re.M):
        rows.append(dict(t_s=int(m[1]) * 1e-6 * TSCALE, tj=int(m[2]) / 1000, ts=int(m[3]) / 1000, lvl=int(m[4]),
                         mw=int(m[5]), work=int(m[6]), npu=int(m[7])))
    end = re.search(r"THERMEND (.*)", t)
    mod = re.search(r"THERMMODEL phone_s=(\S+) energy_J=(\S+) avg_W=(\S+)", t)
    thr_on = "throttle on" in t
    r = dict(config=cfg[1] if cfg else "", throttle=thr_on, samples=len(rows), complete=bool(end) and "POWEROFF code=0" in t)
    if rows:
        rate = []
        for i in range(len(rows)):
            p = rows[i - 1] if i else dict(t_s=0.0, work=0, npu=0)
            dt = rows[i]["t_s"] - p["t_s"]
            rate.append(dict(t_s=rows[i]["t_s"], work_per_s=(rows[i]["work"] - p["work"]) / dt,
                             npu_per_s=(rows[i]["npu"] - p["npu"]) / dt))
        w0 = rate[0]["work_per_s"]; n0 = rate[0]["npu_per_s"] or 1
        tail = [x for x in rate if x["t_s"] > rows[-1]["t_s"] - 120]
        r.update(
            trace=[dict(rows[i], work_rel=rate[i]["work_per_s"] / w0, npu_rel=rate[i]["npu_per_s"] / n0) for i in range(len(rows))],
            first_throttle_s=next((x["t_s"] for x in rows if x["lvl"] > 0), None),
            tj_max=max(x["tj"] for x in rows), ts_max=max(x["ts"] for x in rows),
            sustained_work_rel=sum(x["work_per_s"] for x in tail) / len(tail) / w0,
            sustained_npu_rel=sum(x["npu_per_s"] for x in tail) / len(tail) / n0,
            avg_work_rel=(rows[-1]["work"] / rows[-1]["t_s"]) / w0,
            work_total=rows[-1]["work"], npu_total=rows[-1]["npu"], phone_s=rows[-1]["t_s"],
            monotonic=all(rows[i]["work"] >= rows[i - 1]["work"] and rows[i]["t_s"] > rows[i - 1]["t_s"] for i in range(1, len(rows))))
        if end:
            d = dict(kv.split("=") for kv in end[1].split())
            tot = sum(int(d[f"lvl{i}"]) for i in range(4))
            r["level_residency"] = [int(d[f"lvl{i}"]) / tot for i in range(4)]
            r["level_changes"] = int(d["changes"])
        if mod: r.update(model_phone_s=float(mod[1]), energy_J=float(mod[2]), avg_W=float(mod[3]))
        if thr_on: r["limits_held"] = r["tj_max"] <= 97.0 and r["ts_max"] <= 46.0
    res["runs"][label] = r
ok = all(v.get("complete") and v.get("monotonic") and v.get("limits_held", True) for v in res["runs"].values())
res["all_ok"] = ok
json.dump(res, open(out, "w"), indent=1)
print(f"{'run':14} {'1st thr s':>9} {'Tj max':>7} {'Tskin max':>9} {'sust CPU':>8} {'sust NPU':>8} {'avg W':>6} {'L0-1/2-3/4-5/6-7 %':>20}")
for k, v in res["runs"].items():
    if "trace" not in v: print(k, "no data"); continue
    lr = "/".join(f"{x * 100:.0f}" for x in v.get("level_residency", [0, 0, 0, 0]))
    ft = f"{v['first_throttle_s']:.0f}" if v["first_throttle_s"] is not None else "-"
    print(f"{k:14} {ft:>9} {v['tj_max']:7.1f} {v['ts_max']:9.1f} {v['sustained_work_rel']:8.2f} {v['sustained_npu_rel']:8.2f} {v.get('avg_W', 0):6.2f} {lr:>20}")
print("ALL OK" if ok else "FAIL")
sys.exit(0 if ok else 1)
