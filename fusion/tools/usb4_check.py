#!/usr/bin/env python3
"""Check a usb4_test run (X1 USB4 v2 / Thunderbolt 5 router + Thunderbolt 5 dock model).
   usb4_check.py LOG OUT.json
Data: every buffer hash the CPU computed equals the hash the dock computed for the same job (TX: what arrived at the
SSD / monitor; RX: what the SSD / camera sent), and the dock saw no packet above the link rate.
Speed: while the link is the bottleneck (the active tunnels could use more), the link carries >= 99% of its rate
(80 Gbps = 10 B/clock, 120 = 15, 40 = 5); PCIe alone reaches >= 99% of the PCIe Gen4 x4 limit (63.0 Gbps of TLPs =
57.6 Gbps of data)."""
import json, re, sys
t = open(sys.argv[1]).read()
runs = []
for m in re.finditer(r"^USB4 name=(\S+) (.*)$", t, re.M):
    d = dict(kv.split("=", 1) for kv in m[2].split())
    runs.append(dict(name=m[1], **{k: (v if k.startswith("h") and k != "hptx" and False else v) for k, v in d.items()}))
dtx = {1: [], 2: []}; drx = {1: [], 3: []}; viol = []
for m in re.finditer(r"^DOCKTX tun=(\d) bytes=(\d+) hash=(\S+) viol=(\d+)", t, re.M):
    dtx[int(m[1])].append((int(m[2]), m[3])); viol.append(int(m[4]))
for m in re.finditer(r"^DOCKRX tun=(\d) bytes=(\d+) hash=(\S+)", t, re.M):
    drx[int(m[1])].append((int(m[2]), m[3]))
cpu = re.search(r"USB4CPU alone_cyc=(\d+) copied=(\d+)", t)
res = dict(runs=[], checks={})
c = res["checks"]
it = {k: iter(v) for k, v in list(dtx.items()) + [(10 + k, v) for k, v in drx.items()]}
for r in runs:
    cyc = int(r["cyc"]); a = r["asym"] == "1"
    lt, lr = (15.0, 5.0) if a else (10.0, 10.0)
    o = dict(name=r["name"], asym=a, cycles=cyc)
    for key, tun, src in (("hptx", 1, "tx"), ("hdp", 2, "tx"), ("hprx", 1, "rx"), ("hurx", 3, "rx")):
        if int(r[key], 16) == 0: continue
        got = next(it[tun if src == "tx" else 10 + tun], (0, "none"))
        ok = got[1] == r[key]
        c[f"{r['name']}_{key[1:]}_matches_dock"] = ok
        o[key[1:]] = dict(cpu=r[key], dock=got[1], bytes=got[0], ok=ok)
    txll, txllb, rxll, rxllb = (int(r[k]) for k in ("txll", "txllb", "rxll", "rxllb"))
    o["tx_link_util"] = txllb / (txll * lt) if txll else None
    o["rx_link_util"] = rxllb / (rxll * lr) if rxll else None
    o["tx_gbps_when_link_bound"] = txllb * 8 / txll if txll else None
    o["rx_gbps_when_link_bound"] = rxllb * 8 / rxll if rxll else None
    o["pcie_tx_data_gbps"] = int(r["ptx"]) * 8 / cyc if r["name"] == "pcie_only" else None
    o["pcie_rx_data_gbps"] = int(r["prx"]) * 8 / int(r["rxb"]) if r["name"] == "pcie_only" else None
    o["stalls"] = int(r["stall"]); o["cpu_copied"] = int(r["cpu_copied"])
    if txll > 1000: c[f"{r['name']}_tx_link_full"] = o["tx_link_util"] >= 0.99
    if rxll > 1000: c[f"{r['name']}_rx_link_full"] = o["rx_link_util"] >= 0.99
    if r["name"] == "pcie_only":
        lim = 63.015 * 256 / 280
        c["pcie_tx_at_gen4x4_limit"] = o["pcie_tx_data_gbps"] >= 0.99 * lim
        c["pcie_rx_at_gen4x4_limit"] = o["pcie_rx_data_gbps"] >= 0.99 * lim
        o["pcie_limit_gbps"] = lim
    if r["name"].endswith("_cpu") and cpu:
        alone = int(cpu[2]) / int(cpu[1]); withu = int(r["cpu_copied"]) / cyc
        o["cpu_copy_B_per_clk"] = withu; o["cpu_copy_alone_B_per_clk"] = alone; o["cpu_slowdown"] = 1 - withu / alone
    res["runs"].append(o)
# wireless hub: every stream's buffer hash equals the radio's, and no radio ever waited (underrun)
air = {s: [] for s in range(6)}
for m in re.finditer(r"^AIR s=(\d) bytes=(\d+) hash=(\S+) under=(\d+)", t, re.M):
    air[int(m[1])].append((int(m[2]), m[3], int(m[4])))
ait = {s: iter(v) for s, v in air.items()}
RN = ["wifi_rx", "wifi_tx", "5g_dl", "5g_ul", "bt_rx", "bt_tx"]
RATE = [11.6, 11.6, 14.8, 4.2, 0.0075, 0.0075]
res["radio"] = []
for m in re.finditer(r"^RADIO name=(\S+) (.*)$", t, re.M):
    d = dict(kv.split("=", 1) for kv in m[2].split())
    o = dict(name=m[1], cycles=int(d["cyc"]), bt_cycles=int(d["bt_cyc"]), stalls=int(d["stalls"]), cpu_copied=int(d["cpu_copied"]), streams={})
    for s, n in enumerate(RN):
        if n not in d: continue
        got = next(ait[s], (0, "none", -1))
        o["streams"][n] = dict(bytes=got[0], ok=got[1] == d[n], underruns=got[2], peak_gbps=RATE[s])
        c[f"{m[1]}_{n}_matches_radio"] = got[1] == d[n]
        c[f"{m[1]}_{n}_no_underrun"] = got[2] == 0
    res["radio"].append(o)
if cpu:
    for o in res["radio"]:
        if o["cpu_copied"]: o["cpu_slowdown"] = 1 - (o["cpu_copied"] / o["cycles"]) / (int(cpu[2]) / int(cpu[1]))
# link power states (CL0s / CL1 / CL2): bursts after long idle gaps, CL on vs CL off. Port PHY model power (assumption):
# CL0 900 mW, CL0s 450, CL1 150, CL2 30. Checks: data intact, the link really went to CL2 between bursts, every wake
# cost at most the CL2 exit time (10 us) plus the transfer, and the CL-off run never left CL0.
CLMW = (900, 450, 150, 30)
res["cl"] = []
for m in re.finditer(r"^USB4CL name=(\S+) (.*)$", t, re.M):
    d = {k: (v if k == "hptx" else int(v)) for k, v in (kv.split("=", 1) for kv in m[2].split())}
    st = [d["cl0"], d["cl0s"], d["cl1"], d["cl2"]]; tot = sum(st)
    o = dict(name=m[1], avg_burst_cyc=d["avg_cyc"], max_burst_cyc=d["max_cyc"], exits=d["exits"], exit_wait=d["wait"],
             residency=[x / tot for x in st], phy_avg_mw=sum(a * b for a, b in zip(st, CLMW)) / tot)
    oks = [next(it[1], (0, "none"))[1] == d["hptx"] for _ in range(d["bursts"])]
    c[f"{m[1]}_data_matches_dock"] = all(oks)
    if m[1] == "cl_on":
        c["cl_on_reaches_cl2"] = d["cl2"] > 0 and d["exits"] == d["bursts"]
        c["cl_on_wake_bounded"] = d["max_cyc"] <= 10000 + 2000
    else:
        c["cl_off_stays_cl0"] = d["cl0s"] == 0 and d["cl1"] == 0 and d["cl2"] == 0 and d["exits"] == 0
    res["cl"].append(o)
if len(res["cl"]) == 2:
    on, off = res["cl"]
    res["cl_saving"] = 1 - on["phy_avg_mw"] / off["phy_avg_mw"]
c["no_rate_violations"] = len(viol) > 0 and all(v == 0 for v in viol)
c["test_done"] = "USB4 TEST DONE" in t and "POWEROFF code=0" in t
res["all_ok"] = all(c.values())
json.dump(res, open(sys.argv[2], "w"), indent=1)
for o in res["runs"]:
    f = lambda x: f"{x:.1f}" if x is not None else "-"
    print(f"{o['name']:12} {'120/40' if o['asym'] else '80/80':6} cycles {o['cycles']:7d}  TX {f(o['tx_gbps_when_link_bound'])} Gbps "
          f"RX {f(o['rx_gbps_when_link_bound'])} Gbps (link-bound)  PCIe {f(o['pcie_tx_data_gbps'])}/{f(o['pcie_rx_data_gbps'])} Gbps data")
for o in res["radio"]:
    print(f"radios {o['name']:12} cycles {o['cycles']:7d}  " + "  ".join(f"{k} {'ok' if v['ok'] else 'BAD'}/{v['underruns']}" for k, v in o["streams"].items()))
for o in res["cl"]:
    print(f"link power {o['name']:7} burst {o['avg_burst_cyc']} cyc (max {o['max_burst_cyc']})  PHY {o['phy_avg_mw']:.0f} mW avg  "
          f"CL0/CL0s/CL1/CL2 " + "/".join(f"{x * 100:.0f}" for x in o["residency"]) + " %")
if "cl_saving" in res: print(f"link power saving with CL states: {res['cl_saving'] * 100:.0f}%")
print("checks:", sum(c.values()), "/", len(c), "->", "ALL OK" if res["all_ok"] else "FAIL")
sys.exit(0 if res["all_ok"] else 1)
