#!/usr/bin/env python3
"""Python reference for sw/prompt_bench.c (X1 NPU batch mode + attention): rebuilds the NPU memory of +npxfill=SEED,
recomputes every PCALL (B vectors at X + i*N, one weight matrix, y = B x M int32) and every ATTNP (the CPU's integer
softmax of the previous scores call, written into memory at PA as the bench does), and checks the hashes.
   prompt_ref.py LOG SEED OUT.json
Also reports: prefill speed per layer (B tokens share a weight stream) and attention per decode token (8 KV heads per
layer, 32 layers) at the measured contexts."""
import json, re, sys
import numpy as np
sys.path.insert(0, __import__("os").path.dirname(__file__))
from llm_ref import fill, fnv, wmat

NM = 0x60000000
PA = NM + 0x3D00000
T8 = [127, 116, 107, 98, 90, 82, 76, 69]

def batch(mem, w, ws, x, m, n, fl, b):
    W = wmat(mem, w, ws, m, n, fl)
    xo = x - NM
    X = mem[xo:xo + b * n].view(np.int8).astype(np.int32).reshape(b, n).T          # n x b
    Y = np.zeros((b, m), dtype=np.int64)
    for c in range(0, m, 2048):
        Y[:, c:c + 2048] = (W[c:c + 2048] @ X).T
    return Y

def main():
    t = open(sys.argv[1]).read(); seed = int(sys.argv[2]); out = sys.argv[3]
    mem = fill(seed, 64 * 131072)
    res = dict(calls=[], attn=[], checks={}); c = res["checks"]
    last = None
    for line in t.splitlines():
        if line.startswith("PCALL "):
            d = dict(kv.split("=", 1) for kv in line[6:].split())
            b, m, n = int(d["b"]), int(d["m"]), int(d["n"])
            Y = batch(mem, int(d["w"], 16), int(d["ws"]), int(d["x"], 16), m, n, int(d["fl"]), b)
            last = (Y, b, m)
            h = fnv((Y.reshape(-1) & 0xFFFFFFFF).astype(np.uint32))
            ok = h == int(d["hash"], 16)
            c[f"{d['name']}_matches_python"] = ok
            res["calls"].append(dict(name=d["name"], b=b, m=m, n=n, cycles=int(d["cycles"]), mac=int(d["mac"]), rd=int(d["rd"]), ok=ok))
        elif line.startswith("ATTNP "):
            d = dict(kv.split("=", 1) for kv in line[6:].split())
            L, h = int(d["L"]), int(d["heads"])
            Y = last[0].astype(np.int64)
            P = np.zeros((h, L), dtype=np.uint8)
            for q in range(h):
                s = Y[q]; mx = s.max()
                dd = ((mx - s) & 0xFFFFFFFF) >> 12
                P[q] = np.where(dd >= 64, 0, np.array(T8)[dd & 7] >> np.minimum(dd >> 3, 31))
            mem[PA - NM:PA - NM + h * L] = P.reshape(-1)
            hp = fnv(mem[PA - NM:PA - NM + h * L].view(np.uint32))
            c[f"attn_p_L{L}_matches_python"] = hp == int(d["hash"], 16)
            c[f"attn_p_L{L}_sum0"] = int(P[0].sum()) == int(d["sum0"])
        elif line.startswith("ATTN "):
            d = dict(kv.split("=", 1) for kv in line[5:].split())
            res["attn"].append({k: int(v) for k, v in d.items()})
        elif line.startswith("ATTNCPU "):
            d = dict(kv.split("=", 1) for kv in line[8:].split())
            res["attn_cpu"] = {k: int(v) for k, v in d.items()}
            c["attn_cpu_equals_npu"] = d["matches_npu"] == "1"
    c["bench_pass"] = "PROMPT BENCH PASS" in t and "POWEROFF code=0" in t
    # NPU memory self-refresh: the idle memory entered it, the PMU saw it (39 mW), the next call paid tXSR (300)
    m = re.search(r"^SRTEST (.*)$", t, re.M)
    if m:
        d = {k: int(v) for k, v in (kv.split("=") for kv in m[1].split())}
        res["sr"] = d
        c["sr_entered"] = d["sr_cycles"] >= 2000 and d["exits"] >= 1 and d["pmu_sr"] == 1 and d["pmu_npu_mw"] == 39
        c["sr_exit_costs_txsr"] = 250 <= d["cyc_sr"] - d["cyc_awake"] <= 400
    # NPU DVFS domain: at NPU level 7 (0.3 of the clock) the engine-bound call takes >= 1.5x longer; the CPU
    # domain stays at level 0 under policy 1
    m = re.search(r"^NPUDVFS (.*)$", t, re.M)
    if m:
        d = {k: int(v) for k, v in (kv.split("=") for kv in m[1].split())}
        res["npu_dvfs"] = d
        c["npu_domain_slows_npu"] = d["cyc_l7"] >= 1.5 * d["cyc_full"]
        c["npu_domain_levels"] = (d["lvl_l7"] & 7) == 0 and ((d["lvl_l7"] >> 4) & 7) == 7 and (d["lvl_full"] & 0x77) == 0
    C = {x["name"]: x for x in res["calls"]}
    # batch MAC limit: B x weights per burst x bursts per clock <= 16384
    for x in res["calls"]:
        x["mac_per_clk"] = x["mac"] / x["cycles"]
        c[f"{x['name']}_mac_rate_ok"] = x["mac_per_clk"] <= 16384
    # prefill: one layer = q, k, v(=k), o(=q), gate, up(=gate), down at B = 16, W4A8, per 16 tokens
    if all(k in C for k in ("q_w4_b16", "k_w4_b16", "gate_w4_b16", "down_w4_b16")):
        lay16 = 2 * C["q_w4_b16"]["cycles"] + 2 * C["k_w4_b16"]["cycles"] + 2 * C["gate_w4_b16"]["cycles"] + C["down_w4_b16"]["cycles"]
        res["prefill"] = dict(layer_cycles_per_16_tokens=lay16, tokens_per_s=16 / (lay16 * 32 * 1e-9),
                              note="weight GEMVs only, 32 layers, 1 GHz; attention of the prompt not included")
    if "q_i8_b1" in C:
        res["batch_speedup_q_i8"] = {str(x["b"]): C["q_i8_b1"]["cycles"] * x["b"] / x["cycles"] for x in res["calls"] if x["name"].startswith("q_i8_")}
    # attention per decode token: 8 KV heads per layer x 32 layers (the CPU softmax runs on one core)
    for a in res["attn"]:
        a["per_token_ms"] = a["kv_head_cyc"] * 8 * 32 * 1e-6
        a["npu_share"] = (a["scores_npu"] + a["out_npu"]) / a["kv_head_cyc"]
    if "attn_cpu" in res and res["attn"]:
        a1 = res["attn"][0]
        res["attn_cpu"]["per_token_ms"] = res["attn_cpu"]["cyc"] * 32 * 32 * 1e-6     # 32 query heads x 32 layers
        res["attn_speedup_cpu_L"] = res["attn_cpu"]["cyc"] * 4 / a1["kv_head_cyc"]
    res["all_ok"] = all(c.values())
    json.dump(res, open(out, "w"), indent=1)
    for x in res["calls"]:
        print(f"{x['name']:12} B={x['b']:2d} {x['m']:5d}x{x['n']:5d} {x['cycles']:8d} cyc {x['mac_per_clk']:7.0f} MAC/clk {'ok' if x['ok'] else 'BAD'}")
    if "batch_speedup_q_i8" in res: print("batch speed-up (tokens per time vs B=1):", {k: round(v, 2) for k, v in res["batch_speedup_q_i8"].items()})
    if "prefill" in res: print(f"prefill (B=16, W4A8): {res['prefill']['tokens_per_s']:.0f} tokens/s")
    for a in res["attn"]:
        print(f"attention L={a['L']}: {a['kv_head_cyc']} cyc per KV head (NPU {a['npu_share'] * 100:.0f}%), {a['per_token_ms']:.2f} ms per token")
    if "attn_cpu" in res: print(f"CPU-only attention L={res['attn_cpu']['L']}: {res['attn_cpu']['per_token_ms']:.1f} ms per token -> NPU {res.get('attn_speedup_cpu_L', 0):.1f}x faster")
    if "sr" in res: print(f"self-refresh: call after idle {res['sr']['cyc_sr']} cyc vs awake {res['sr']['cyc_awake']} cyc")
    if "npu_dvfs" in res: print(f"NPU DVFS level 7: {res['npu_dvfs']['cyc_l7']} cyc vs {res['npu_dvfs']['cyc_full']} at full speed")
    print("checks:", sum(c.values()), "/", len(c), "->", "ALL OK" if res["all_ok"] else "FAIL")
    sys.exit(0 if res["all_ok"] else 1)

main()
