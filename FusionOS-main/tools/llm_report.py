#!/usr/bin/env python3
"""Token-generation report for sw/llm_bench.c runs.
   llm_report.py OUT.json SEED label=LOG [label=LOG ...]
Every call's hash is checked against Python (tools/llm_ref.py). Per configuration and weight format:
   layer clocks = q + k + v(=k) + o(=q) + gate + up(=gate) + down       (simulated NPU clocks, 1 GHz)
   token clocks = 32 layers + LM head (128256 x 4096: estimated from q's clocks per byte of weights, x 31.3)
   tokens/s     = 1e9 / token clocks
Not included: attention over the KV cache (short context: ~1% of the bytes at 1K tokens), the CPU's vector work
(RMSNorm, RoPE, softmax), gaps between NPU calls. So these are upper bounds for the NPU-bound part of decode.
Energy model (estimates; assumptions, not measurements), per call from the engine counters:
   channel data   LPDDR5X 4.0 pJ/bit (as gemv_report.py); zHBM 1.0 pJ/bit (assumption: short vertical links, no
                  LPDDR PHY; Samsung gives no number)
   in-bank (PIM)  0.8 pJ/bit
   MAC            INT8 0.15 pJ (PIM 0.30), INT4 x INT8 0.08 pJ (PIM 0.16) (assumption: about half an INT8 MAC)
   background     15 mW engine + 40 mW per LPDDR5X channel (gen 1: 1 channel, gen 2: 8), zHBM 20 mW per channel (16)
"""
import json, os, re, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import llm_ref

out, seed = sys.argv[1], int(sys.argv[2])
cfgs = [a.split("=", 1) for a in sys.argv[3:]]
LAYERS, VOCAB, HID = 32, 128256, 4096
res = {"configs": {}, "seed": seed}
for label, log in cfgs:
    t = open(log).read()
    g = re.search(r"llm_bench: NPX gen=(\d+) channels=(\d+) zhbm=(\d+) pim=(\d+)", t)
    gen, nch, zh = int(g[1]), int(g[2]), int(g[3])
    ok, bad, _ = llm_ref.check(t, seed)
    calls = []
    for m in re.finditer(r"^LLMCALL (.*)$", t, re.M):
        d = dict(kv.split("=", 1) for kv in m[1].split())
        calls.append({k: (v if k in ("name", "w", "x", "hash") else int(v)) for k, v in d.items()})
    # generation 2: independent timing bounds per call (channel rate + aligned refresh; PIM group minimum)
    inb = []
    if gen >= 2:
        # PIM group floor: overlapped groups (2026-12-01) hide the read-out, so the floor is tFAW ramp + tRP + tRCD +
        # column operations; the ceiling stays the serial group (+ read-out) with slack
        rate, rfc, grp, grpo = ((32.0, 274, 12 * 3 + 14 + 14 + 256 + 16 + 2, 12 * 3 + 14 + 14 + 256) if zh else
                                (19.2, 298, 20 * 3 + 18 + 18 + 213 + 28 + 2, 20 * 3 + 18 + 18 + 213))
        for c in calls:
            rf = max(0, c["ref"] // nch - 1) * rfc
            if c["pops"]:
                g = -(-(c["pops"] // 64 // nch) // 16); lo = g * grpo + rf; hi = int((g * grp + rf) * 1.15) + 2000 + (c["ref"] // nch + 1) * 600
            else:
                lo = int((c["rd"] + c["wr"]) / (nch * rate)) + rf; hi = int(lo * 1.05) + 400 + (c["ref"] // nch + 1) * 340
            inb.append(lo <= c["cycles"] <= hi)
    e_ch = 1.0 if zh else 4.0
    bg = 0.015 + (0.020 if zh else 0.040) * nch
    sets = {}
    for c in calls:
        w4 = c["name"].endswith("_w4") or c["name"].endswith("_w4s")
        sp = c["name"].endswith("_w4s")
        e_mac = (0.16 if c["pim"] else 0.08) if w4 else (0.30 if c["pim"] else 0.15)
        e = ((c["rd"] + c["wr"]) * 8 * e_ch + c["pbytes"] * 8 * 0.8 + c["mac"] * e_mac) * 1e-6 + bg * c["cycles"] / 1000.0
        key = ("w4s" if sp else "w4" if w4 else "i8") + ("_pim" if c["pim"] else "")
        mat = c["name"].split("_")[0]
        s = sets.setdefault(key, {})
        a = s.setdefault(mat, dict(cycles=0, uJ=0.0, rd=0, pbytes=0, mac=0, parts=0))
        a["cycles"] += c["cycles"]; a["uJ"] += e; a["rd"] += c["rd"]; a["pbytes"] += c["pbytes"]; a["mac"] += c["mac"]; a["parts"] += 1
    R = {}
    for key, s in sets.items():
        mult = dict(q=2, k=2, gate=2, down=1)            # (q, o), (k, v), (gate, up), down
        layer = sum(s[mm]["cycles"] * mult[mm] for mm in mult)
        layer_uJ = sum(s[mm]["uJ"] * mult[mm] for mm in mult)
        head = s["q"]["cycles"] * VOCAB / HID
        head_uJ = s["q"]["uJ"] * VOCAB / HID
        tok = LAYERS * layer + head
        tok_uJ = LAYERS * layer_uJ + head_uJ
        rb = (lambda n: (n + 79) // 80 * 32) if key.startswith("w4s") else (lambda n: n // 2) if key.startswith("w4") else (lambda n: n)
        wbytes = 2 * 4096 * rb(4096) + 2 * 1024 * rb(4096) + 2 * 14336 * rb(4096) + 4096 * rb(14336)
        R[key] = dict(layer_clocks=layer, token_clocks=tok, tok_per_s=1e9 / tok, mJ_per_token=tok_uJ / 1000,
                      power_W=tok_uJ / tok * 1000, layer_weight_bytes=wbytes,
                      eff_GBps=wbytes / layer,
                      matrices={k: v for k, v in s.items()})
    res["configs"][label] = dict(gen=gen, channels=nch, zhbm=zh, calls=len(calls), python_ok=ok, python_bad=bad,
                                 timing_in_bounds=f"{sum(inb)}/{len(inb)}" if inb else "n/a", timing_ok=all(inb),
                                 test_pass="LLM BENCH PASS" in t and "POWEROFF code=0" in t, sets=R)
c = res["configs"]
res["all_ok"] = all(v["python_bad"] == 0 and v["python_ok"] > 0 and v["test_pass"] and v["timing_ok"] for v in c.values())
json.dump(res, open(out, "w"), indent=1)
print(f"{'config':10} {'set':7} {'layer clk':>10} {'tok/s':>7} {'mJ/tok':>7} {'W':>6} {'GB/s eff':>8}")
for label, v in c.items():
    for key, r in v["sets"].items():
        print(f"{label:10} {key:7} {r['layer_clocks']:10d} {r['tok_per_s']:7.1f} {r['mJ_per_token']:7.1f} {r['power_W']:6.2f} {r['eff_GBps']:8.1f}")
    print(f"{label:10} python: {v['python_ok']} calls match, {v['python_bad']} mismatch; timing bounds {v['timing_in_bounds']}; test {'PASS' if v['test_pass'] else 'FAIL'}")
print("ALL OK" if res["all_ok"] else "FAIL")
sys.exit(0 if res["all_ok"] else 1)
