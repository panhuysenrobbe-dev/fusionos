#!/usr/bin/env python3
"""Assemble F3 measured data (PnR sign-off, OoO core, folding/Vt STA, scaling inputs) into build/pagedata.json."""
import json, re, glob, os
os.chdir("/home/claude/fusion")
D = json.load(open("build/pagedata.json"))
P = "pnr/core_e/"

# ---------------- physical design sign-off
so = dict(l.split(None, 1) for l in open(P + "signoff.txt").read().strip().splitlines())
per = float(so["clock_period_ps"]); wns = float(so["setup_wns_ps"]); hold = float(so["hold_wns_ps"])
log = open(P + "flow.log").read()
drc = re.findall(r"Number of violations = (\d+)", log)
# the router writes every remaining violation to drc.rpt at the end of detailed routing
assert os.path.getmtime(P + "drc.rpt") >= os.path.getmtime(P + "placed.def")
drc_n = open(P + "drc.rpt").read().count("violation type")
if drc: drc_n = max(drc_n, int(drc[-1]))
ant = re.findall(r"Found (\d+) net violations", log)
ant_n = int(ant[-1]) if ant else int(re.findall(r"Net violations:\s*(\d+)", open(P + "antenna.rpt").read() or "Net violations: 0")[-1]) if os.path.exists(P + "antenna.rpt") else -1
fin = open(P + "finish.log").read()
place_ok = "PLACEMENT_CHECK_DONE" in fin and "[ERROR" not in fin.split("PLACEMENT_CHECK_DONE")[0]
unrouted = int(so["unrouted_nets"])
pw = re.search(r"^Total\s+([\d.eE+-]+)\s+([\d.eE+-]+)\s+([\d.eE+-]+)\s+([\d.eE+-]+)", open(P + "power.rpt").read(), re.M)
pw = [float(x) for x in pw.groups()]
die = [float(x) for x in re.findall(r"[\d.]+", so["die_um"])]
fold = json.load(open("build/fold_core_e.json"))
checks = [["Design-rule violations (DRC)", str(drc_n), drc_n == 0],
          ["Antenna violations", str(ant_n), ant_n == 0],
          ["Unrouted nets", str(unrouted), unrouted == 0],
          [f"Setup slack at {per:.0f} ps", f"{wns:+.1f} ps", wns >= 0],
          ["Hold slack", f"{hold:+.1f} ps", hold >= 0],
          ["Placement legal", "yes" if place_ok else "no", place_ok]]
pnr = dict(period=per, wns=wns, hold=hold, fmax_mhz=1e6 / (per - min(wns, 0)) if wns < 0 else 1e6 / (per - wns),
           insts=int(so["instances"]), cells_logic=fold["logic_cells"], die=die, power_mw=pw[3] * 1e3,
           checks=checks, checks_pass=sum(c[2] for c in checks))

# ---------------- STA sweeps (fold_sta / vt_sta logs)
def blocks(text, tag):
    out = {}
    for m in re.finditer(tag + r"_BEGIN (.*?)\n(.*?)" + tag + r"_END", text, re.S):
        hdr, body = m.group(1).split(), m.group(2)
        ws = float(re.search(r"worst slack ([-\d.]+)", body).group(1))
        p_ = re.search(r"^Total\s+([\d.eE+-]+)\s+([\d.eE+-]+)\s+([\d.eE+-]+)\s+([\d.eE+-]+)", body, re.M)
        out[tuple(hdr)] = dict(wns=ws, per=per - ws, pw=[float(x) for x in p_.groups()])
    return out
fs = blocks(open(P + "fold_sta.log").read(), "FOLDSTA")
sta = {k[0]: v for k, v in fs.items()}
vs = blocks(open(P + "vt_sta.log").read(), "VTSTA")
vt = {}
for k, v in vs.items():
    vt.setdefault(k[0], {})["flat"] = v

# ---------------- cores (ASAP7 synthesis + CoreMark)
def syn(n):
    st = open(f"build/synth/{n}.asap7.stat").read(); lg = open(f"build/synth/{n}.asap7.log").read()
    return float(re.search(r"Chip area for module '\S+': ([\d.]+)", st).group(1)), float(re.findall(r"Delay =\s*([\d.]+)", lg)[-1])
def cm(f):
    t = open(f).read(); a = re.search(r"Total ticks\s*:\s*(\d+)", t); i = re.search(r"Iterations\s*:\s*(\d+)", t)
    assert "Correct operation validated" in t, f
    return int(i.group(1)) * 1e6 / int(a.group(1))
cores = {}
for c, n, f in [("o", "core_ooo", "build/cm_ooo-Super-rv32ima.log"), ("x", "core_x", "build/cm_v2-Super.log"),
                ("p", "core_p", "build/cm_v2-Perf.log"), ("e", "core_e", "build/cm_v2-Eff.log")]:
    a, d = syn(n); cores[c] = dict(area=a, ld=d, cm=cm(f))

# ---------------- OoO verification + profile
def isa(fn):
    r = json.load(open(fn))["results"]; return [sum(v == "PASS" for v in r.values()), len(r)]
soc = open("build/soc_run_ooo.log").read()
prof = dict(re.findall(r"(\w+)=(\d+)", open("build/ooo_prof.txt").read()))
prof = {k: int(v) for k, v in prof.items()}
ooo = dict(isa=dict(vl=isa("build/bus64_isa_o1.json"), iv=isa("build/bus64_isa_iv_o1.json")),
           soc=[soc.count("[PASS]"), soc.count("[PASS]") + soc.count("[FAIL]")],
           cm_ima=cm("build/cm_ooo-Super-rv32ima.log"), cm_imac=cm("build/cm_ooo-Super-rv32imac.log"),
           cm_inorder=cores["x"]["cm"], prof=dict(cycles=prof["cycles"], d2=prof["disp2"], d1=prof["disp1"],
           redirect=prof["redirect"], qempty=prof["qempty"], lsq=prof["lsq"], d3=prof["disp3"], iq=prof["iq"]))

# ---------------- node factors (TSMC published, cumulative from 7 nm)
steps = [("n7", "7 nm", 1, 1, 1), ("n5", "5 nm", 1.15, 0.70, 1.8), ("n3", "3 nm (N3E)", 1.18, 0.66, 1.6), ("n2", "2 nm (N2)", 1.125, 0.725, 1.1)]
nodes, s_, p_, d_ = [], 1, 1, 1
for i, (id_, nm, s, p, d) in enumerate(steps):
    s_ *= s; p_ *= p; d_ *= d
    nodes.append(dict(id=id_, name=nm, s=round(s_, 4), p=round(p_, 4), d=round(d_, 4), measured=(i == 0)))

D["f3"] = dict(pnr=pnr, ooo=ooo, cores=cores, sta=sta, vt=vt, fold=fold, nodes=nodes,
               huawei=dict(density=238 / 155, fmax_gain=0.127, bonds_total=5e6, pitch_um=1.5))
for key, fn in [("v3-OoO-ima", "build/cm_ooo-Super-rv32ima.log"), ("v3-OoO-imac", "build/cm_ooo-Super-rv32imac.log")]:
    t = open(fn).read()
    D["cm"][key] = dict(ticks=int(re.search(r"Total ticks\s*:\s*(\d+)", t).group(1)), iters=int(re.search(r"Iterations\s*:\s*(\d+)", t).group(1)),
                        cm_mhz=round(cm(fn), 3), valid="Correct operation validated" in t)
# F3 Super cores are the out-of-order cores: update their floorplan blocks, hart stats and console log
ra = cores["o"]["area"] / cores["x"]["area"]
ffo = int(re.search(r"DFFHQNx1_ASAP7_75t_R\s+(\d+)", open("build/synth/core_ooo.asap7.stat").read()).group(1))
ffx = int(re.search(r"DFFHQNx1_ASAP7_75t_R\s+(\d+)", open("build/synth/core_x.asap7.stat").read()).group(1))
for b in D["blocks"]:
    if b["id"] in ("x0", "x1"):
        dge = b["ge"] * (ra - 1); D["tr"] += int(dge * 4)
        b["ge"] = int(b["ge"] * ra); b["area"] = round(b["area"] * ra, 1); b["flops"] = int(b["flops"] * ffo / ffx)
        b["depth"] = f"{cores['o']['ld']:,.0f} ps on ASAP7"; b["name"] = b["name"].replace("Super core", "Super core (OoO)") if "OoO" not in b["name"] else b["name"]
for l in soc.splitlines():
    m = re.match(r"STAT hart=(\d+) (.*)", l)
    if m and int(m.group(1)) < len(D["harts"]):
        D["harts"][int(m.group(1))] = dict(hart=int(m.group(1)), **{k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", m.group(2))})
D["log"] = [l for l in soc.splitlines() if l.startswith(("===", "[PASS]", "[FAIL]", "METRIC", "SOC TESTS"))]
# extend the ISA matrix with the OoO core
D["isa"]["vl_OoO"] = json.load(open("build/bus64_isa_o1.json"))["results"]
D["isa"]["iv_OoO"] = json.load(open("build/bus64_isa_iv_o1.json"))["results"]
# ---------------- L1 caches
for k, fn in [("c_co1", "build/bus64_isa_co1.json"), ("ic_co1", "build/bus64_isa_iv_co1.json"), ("c_cx1", "build/bus64_isa_cx1.json"),
              ("c_cp1", "build/bus64_isa_cp1.json"), ("c_ce1", "build/bus64_isa_ce1.json"), ("ic_ce1", "build/bus64_isa_iv_ce1.json"),
              ("x", "build/bus64_isa_x1.json"), ("p", "build/bus64_isa_p1.json"), ("e", "build/bus64_isa_e1.json"),
              ("iv_Super", "build/bus64_isa_iv_x1.json"), ("iv_Performance", "build/bus64_isa_iv_p1.json"), ("iv_Efficiency", "build/bus64_isa_iv_e1.json")]:
    D["isa"][k] = json.load(open(fn))["results"]
socc = open("build/soc_run_cache.log").read()
crow = []
for key, nm, kb, fc, fn in [("co1", "Super, out of order", 16, "build/cm_c_co1.log", "build/cm_ooo-Super-rv32ima.log"),
                            ("cx1", "Super, in order", 16, "build/cm_c_cx1.log", "build/cm_v2-Super.log"),
                            ("cp1", "Performance", 8, "build/cm_c_cp1.log", "build/cm_v2-Perf.log"),
                            ("ce1", "Efficiency", 4, "build/cm_c_ce1.log", "build/cm_v2-Eff.log")]:
    t = open(fc).read(); tn = open(fn).read()
    assert "Correct operation validated" in t
    tk = int(re.search(r"Total ticks\s*:\s*(\d+)", t).group(1)); tkn = int(re.search(r"Total ticks\s*:\s*(\d+)", tn).group(1))
    c_ = dict(re.findall(r"(\w+)=(\d+)", re.search(r"^CACHE hart=0 .*$", t, re.M).group(0)))
    crow.append(dict(name=nm, kb=kb, ticks=tk, ticks_nc=tkn, imiss=int(c_["imiss"]), dmiss=int(c_["dmiss"]),
                     ihit=int(c_["ihit"]), dhit=int(c_["dhit"])))
    D["cm"]["v4-L1-" + key] = dict(ticks=tk, iters=int(re.search(r"Iterations\s*:\s*(\d+)", t).group(1)), cm_mhz=0, valid=True)
for k, fn in [("v64_x", "build/bus64_isa_x64.json"), ("v64_p", "build/bus64_isa_p64.json"), ("v64_e", "build/bus64_isa_e64.json"),
              ("iv64_e", "build/bus64_isa_iv_e64.json"), ("c64_e", "build/bus64_isa_c64e.json"),
              ("v64_o", "build/bus64_isa_o64.json"), ("iv64_o", "build/bus64_isa_iv_o64.json"), ("c64_o", "build/bus64_isa_co64.json")]:
    D["isa"][k] = json.load(open(fn))["results"]
s64 = open("build/soc_run_rv64.log").read()
r64 = []
t = open("build/cm64_o64.log").read(); assert "Correct operation validated" in t
tk = int(re.search(r"Total ticks\s*:\s*(\d+)", t).group(1))
t32 = int(re.search(r"Total ticks\s*:\s*(\d+)", open("build/cm_ooo-Super-rv32imac.log").read()).group(1))
r64.append(dict(name="Super, out of order", t32=t32, t64=tk, t64n=None, cm64=round(80e6 / tk, 3)))
D["cm"]["v5-RV64-o"] = dict(ticks=tk, iters=80, cm_mhz=round(80e6 / tk, 3), valid=True)
for key, nm, f32, f64 in [("x", "Super, in order", "build/cm_v2-Super.log", "build/cm64_x64.log"),
                          ("p", "Performance", "build/cm_v2-Perf.log", "build/cm64_p64.log"),
                          ("e", "Efficiency", "build/cm_v2-Eff.log", "build/cm64_e64.log")]:
    t = open(f64).read(); assert "Correct operation validated" in t
    tk = int(re.search(r"Total ticks\s*:\s*(\d+)", t).group(1)); t32 = int(re.search(r"Total ticks\s*:\s*(\d+)", open(f32).read()).group(1))
    it = int(re.search(r"Iterations\s*:\s*(\d+)", t).group(1))
    t64n = int(re.search(r"Total ticks\s*:\s*(\d+)", open(f64.replace(".log", "_bus32.log")).read()).group(1))
    r64.append(dict(name=nm, t32=t32, t64=tk, t64n=t64n, cm64=round(it * 1e6 / tk, 3)))
    D["cm"]["v5-RV64-" + key] = dict(ticks=tk, iters=it, cm_mhz=round(it * 1e6 / tk, 3), valid=True)
sf = open("build/soc_run_full64.log").read()
D["f3"]["rv64"] = dict(soc=[s64.count("[PASS]") + sf.count("[PASS]"), s64.count("[PASS]") + s64.count("[FAIL]") + sf.count("[PASS]") + sf.count("[FAIL]")],
                       soc_full=[sf.count("[PASS]"), sf.count("[PASS]") + sf.count("[FAIL]")], rows=r64, ntests=173)
D["f3"]["cache"] = dict(soc=[socc.count("[PASS]"), socc.count("[PASS]") + socc.count("[FAIL]")], lat=12, rows=crow)
# ---------------- X1
def isaN(fn):
    r = json.load(open(fn))["results"]; return [sum(v == "PASS" for v in r.values()), len(r)]
sx = open("build/soc_run_x1.log").read(); sf3 = open("build/soc_run_full64.log").read()
met = lambda t, k: int(re.search(r"METRIC " + k + r" (\d+)", t).group(1))
def cmx(fn):
    t = open(fn).read(); assert "Correct operation validated" in t
    return int(re.search(r"Iterations\s*:\s*(\d+)", t).group(1)) * 1e6 / int(re.search(r"Total ticks\s*:\s*(\d+)", t).group(1))
x64a, x64d = syn("core_x64"); x32a, x32d = syn("core_x"); o32a, o32d = syn("core_ooo")
# the 64-bit OoO core exceeds this workspace's memory in synthesis: estimate it from the measured 32->64-bit
# ratio of the in-order core applied to the measured 32-bit OoO core
o64a, o64d = o32a * x64a / x32a, o32d * x64d / x32d
D["f3"]["x1"] = dict(
    cfg=[["CPU cores", "2 Super + 4 Perf + 4 Eff", "4 Prime (out of order) + 6 Performance (dual-issue)"],
         ["Width", "64-bit", "64-bit"], ["L1 caches per core", "16 / 8 / 4 KB (I + D)", "32 KB Prime, 16 KB Performance"],
         ["Shared memory (L2 role)", "256 KB", "1 MB"], ["NPU", "8×8 INT8 (64 MAC/clk)", "16×16 INT8 (256 MAC/clk)"],
         ["GPU frame", "160×120", "320×240"]],
    isa=dict(prime=isaN("build/x1_isa_prime.json"), prime_iv=isaN("build/x1_isa_prime_iv.json"), perf=isaN("build/x1_isa_perf.json")),
    soc=[sx.count("[PASS]"), sx.count("[PASS]") + sx.count("[FAIL]")],
    cm=dict(prime=cmx("build/cm_x1_prime.log"), perf=cmx("build/cm_x1_perf.log")),
    npu=dict(f3=met(sf3, "npu_64x64x64_cycles"), x1=met(sx, "npu_64x64x64_cycles"), macs=met(sx, "npu_64x64x64_macs")),
    gpu=dict(pixels=met(sx, "gpu_pixels"), cycles=met(sx, "gpu_cycles")),
    o64=dict(area=o64a, ld=o64d, est=True), x64=dict(area=x64a, ld=x64d))
for k, fn in [("x1_prime", "build/x1_isa_prime.json"), ("x1_prime_iv", "build/x1_isa_prime_iv.json"), ("x1_perf", "build/x1_isa_perf.json")]:
    D["isa"][k] = json.load(open(fn))["results"]
for k, fn in [("v6-X1-prime", "build/cm_x1_prime.log"), ("v6-X1-perf", "build/cm_x1_perf.log")]:
    D["cm"][k] = dict(ticks=0, iters=80, cm_mhz=round(cmx(fn), 3), valid=True)

# ---------------- FPU (F + D)
def lastnum(fn, pat):
    m = re.search(pat, open(fn).read()); return [int(x) for x in m.groups()]
fpu_isa = {"fp_o": "build/fp_vl_o64.json", "fp_iv_o": "build/fp_iv_o64.json", "fp_x": "build/fp_vl_x64.json",
           "fp_iv_x": "build/fp_iv_x64.json", "fp_p": "build/fp_vl_f_p64.json", "fp_e": "build/fp_vl_f_e64.json",
           "fp_x1p": "build/fp_vl_x1fp_prime.json", "fp_x1perf": "build/fp_vl_x1fp_perf.json"}
for k, fn in fpu_isa.items(): D["isa"][k] = json.load(open(fn))["results"]
vv = lastnum("build/fpu_vec_vl.log", r"fx_fpu: (\d+) vectors, (\d+) mismatches")
vi = lastnum("build/fpu_vec_iv.log", r"fx_fpu \(Icarus\): (\d+) vectors, (\d+) mismatches")
xx = lastnum("build/fpu_x86.log", r"(\d+) vectors compared, (\d+) mismatches")
sf3f = open("build/soc_run_f3fp.log").read(); sx1f = open("build/soc_run_x1fp.log").read()
fb = []
for key, nm in [("f_o64", "Out of order (F3 Super, X1 Prime)"), ("f_x64", "Super, dual in-order"), ("f_p64", "Performance"), ("f_e64", "Efficiency")]:
    r = {}
    for v in ("soft", "hard"):
        t = open(f"build/fpb_{key}_{v}.log").read()
        m = re.search(r"total cycles=(\d+) flops=(\d+) checksum=(\w+)", t); r[v] = (int(m[1]), int(m[2]), m[3])
    assert r["soft"][2] == r["hard"][2]
    fb.append(dict(name=nm, soft=r["soft"][0], hard=r["hard"][0], flops=r["hard"][1], check=r["hard"][2]))
D["f3"]["fpu"] = dict(vec_vl=vv, vec_iv=vi, x86=xx, mut=json.load(open("build/fpu_mutants.json"))["mutants"],
    soc=[sf3f.count("[PASS]") + sx1f.count("[PASS]"), sf3f.count("[PASS]") + sf3f.count("[FAIL]") + sx1f.count("[PASS]") + sx1f.count("[FAIL]")],
    soc_f3=[sf3f.count("[PASS]"), sf3f.count("[PASS]") + sf3f.count("[FAIL]")], soc_x1=[sx1f.count("[PASS]"), sx1f.count("[PASS]") + sx1f.count("[FAIL]")],
    pi=dict(one=met(sf3f, "fp_pi_cycles_1hart"), all=met(sf3f, "fp_pi_cycles_allharts")), bench=fb,
    diff=lastnum("build/fpdiff.log", r"fpdiff: (\d+) random programs x (\d+) cores, (\d+) mismatches"),
    omut=json.load(open("build/ooo_fp_mutants.json"))["mutants"], ser_ooo=692296)

# ---------------- toward Linux: privilege modes + PMP (in-order cores)
def isaR(fn): return json.load(open(fn))["results"]
pr = {}
for k, fn in [("x", "build/s_priv_s_x64.json"), ("p", "build/s_priv_s_p64.json"), ("e", "build/s_priv_s_e64.json"), ("iv", "build/s_priv_iv_x64.json")]:
    r = isaR(fn); pr[k] = dict(pass_=sum(v == "PASS" for v in r.values()), n=len(r), pending=sorted(t for t, v in r.items() if v != "PASS"))
own = {k: isaN(fn) for k, fn in [("x", "build/s_own_s_x64.json"), ("p", "build/s_own_s_p64.json"), ("e", "build/s_own_s_e64.json"), ("iv", "build/s_own_iv_x64.json")]}
intr = {k: isaN(fn) for k, fn in [("x", "build/s_int_s_x64.json"), ("p", "build/s_int_s_p64.json"), ("e", "build/s_int_s_e64.json"), ("iv", "build/s_int_iv_x64.json")]}
ssoc = open("build/soc_run_sf3.log").read()
vm = {k: isaN(fn) for k, fn in [("x", "build/s_vm_s_x64.json"), ("p", "build/s_vm_s_p64.json"), ("e", "build/s_vm_s_e64.json"), ("iv", "build/s_vm_iv_x64.json")]}
ooo = {}
for k, pre in [("o", "so64"), ("iv", "iv_so64"), ("x1p", "x1s_prime"), ("x1e", "x1s_perf")]:
    ooo[k] = {t: isaN(f"build/s_{t}_{pre}.json") for t in ("priv", "own", "int", "vm")}
sx1s = open("build/soc_run_x1s.log").read()
diffvm = [l for l in open("build/fpdiff_vm.log").read().splitlines() if l.startswith("fpdiff")]
D["f3"]["priv"] = dict(priv=pr, own=own, intr=intr, vm=vm, ooo=ooo, soc=[ssoc.count("[PASS]"), ssoc.count("[PASS]") + ssoc.count("[FAIL]")],
                       soc_x1=[sx1s.count("[PASS]"), sx1s.count("[PASS]") + sx1s.count("[FAIL]")], diffvm=diffvm)

# ---------------- toward Linux, step 4: Linux boots (in-order Super core and out-of-order core, 64 MB RAM)
def lxboot(fn):
    t = open(fn, errors="replace").read()
    m = re.search(r"POWEROFF code=(\d+) cycles=(\d+)", t); st = re.search(r"STAT hart=0 cycles=\d+ instret=(\d+)", t)
    a = t.index("fsbi: Fusion"); b = t.index("STAT hart=0")
    up = re.search(r"uptime : ([\d.]+) s", t); tm = re.search(r"took (\d+) us", t); kv = re.search(r"Linux version (\S+)", t)
    return dict(code=int(m.group(1)), cycles=int(m.group(2)), instret=int(st.group(1)), passes=t.count("[PASS]"), fails=t.count("[FAIL]"),
                ok="FUSION-LINUX-USERSPACE-OK" in t, uptime=up.group(1), sleep_us=int(tm.group(1)), kver=kv.group(1), log=t[a:b].rstrip())
D["f3"]["linux"] = dict(inorder=lxboot("build/linux/boot_inorder.log"), ooo=lxboot("build/linux/boot_ooo.log"))
L = D["f3"]["linux"]; L["pass"] = sum(v["passes"] + v["ok"] + (v["code"] == 0) for v in (L["inorder"], L["ooo"])); L["n"] = sum(v["passes"] + v["fails"] + 2 for v in (L["inorder"], L["ooo"]))

# ---------------- F4 big cores, step 1: TAGE + indirect-target cache (build/f4, tools/f4_regress.sh)
def stat(fn):
    t = open(fn, errors="replace").read(); m = re.search(r"STAT hart=0 (.*)", t)
    d = {k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", m.group(1))}
    tk = re.search(r"Total ticks\s*:\s*(\d+)", t); d["ticks"] = int(tk.group(1)) if tk else None
    d["valid"] = "Correct operation validated" in t; return d
f4cm = []
for nm, old, new in [("F3 Super, 32-bit", "build/cm_ooo-Super-rv32ima.log", "build/f4/cm_o1_ima.log"),
                     ("F3 Super, 32-bit, compressed code", "build/cm_ooo-Super-rv32imac.log", "build/f4/cm_o1_imac.log"),
                     ("F3 Super, 32-bit, with caches", "build/cm_c_co1.log", "build/f4/cm_co1.log"),
                     ("F3 Super, 64-bit", "build/cm64_o64.log", "build/f4/cm_o64.log"),
                     ("X1 Prime, 64-bit, with caches", "build/cm_x1_prime.log", "build/f4/cm_x1p.log")]:
    a, b = stat(old), stat(new); assert a["valid"] and b["valid"], new
    f4cm.append(dict(name=nm, old=a["ticks"], new=b["ticks"], old_mis=a["mispredicts"], new_mis=b["mispredicts"], instret=b["instret"], br=b["branches"]))
def study(fn):
    r = {}
    for l in open(fn).read().splitlines():
        m = re.match(r"\s+hardware today: branch mispredicts (\d+) \(([\d.]+)%\), jump mispredicts (\d+)", l)
        if m: r["hw"] = [int(m[1]), float(m[2])]; r["hw_jump"] = int(m[3])
        m = re.match(r"\s+gshare (\d+)-bit \(\s*([\d.]+) KB\): (\d+) \(([\d.]+)%\)", l)
        if m: r["gshare" + m[1]] = [float(m[2]), float(m[4])]
        m = re.match(r"\s+TAGE (\d) tables x\s*(\d+), tag\s*(\d+), hist (\d+)\.\.(\d+) \(\s*([\d.]+) KB\): (\d+) \(([\d.]+)%\)", l)
        if m: r[f"tage{m[1]}x{m[2]}h{m[5]}"] = [float(m[6]), float(m[8])]
        m = re.match(r"\s+TAGE 6x1024 hist 4\.\.160, update (\d+) branches late: (\d+) \(([\d.]+)%\)", l)
        if m: r[f"lag{int(m[1])}"] = float(m[3])
        m = re.match(r"\s+indirect target cache 64 entries: (\d+)", l)
        if m: r["itc"] = int(m[1])
        m = re.match(r"trace \S+: (\d+) control transfers, (\d+) conditional branches", l)
        if m: r["n_cf"] = int(m[1]); r["n_br"] = int(m[2])
    return r
f4v = {k: isaN(f"build/f4/{k}.json") for k in ("isa_o1", "isa_co1", "isa_o64", "isa_co64", "fp_o64", "isa_x1p",
       "int_so64", "fp_so64", "priv_so64", "own_so64", "vm_so64", "int_x1ps", "fp_x1ps", "priv_x1ps", "own_x1ps", "vm_x1ps",
       "iv_isa_o1", "iv_int_so64", "iv_fp_so64", "iv_priv_so64", "iv_own_so64", "iv_vm_so64")}
socs = {k: open(f"build/f4/{k}.log").read() for k in ("soc32", "socf3", "socx1")}
f4soc = {k: [t.count("[PASS]"), t.count("[PASS]") + t.count("[FAIL]")] for k, t in socs.items()}
fpb = {v: re.search(r"total cycles=(\d+) flops=(\d+) checksum=(\w+)", open(f"build/f4/fpb_{v}.log").read()) for v in ("soft", "hard")}
fpb_old = re.search(r"total cycles=(\d+) flops=(\d+) checksum=(\w+)", open("build/fpb_f_o64_hard.log").read())
lx = lxboot("build/f4/linux_ooo.log")
mut = []
for l in open("build/f4/mut/summary.txt").read().splitlines():
    m = re.match(r"(\w+): Total ticks : (\d+) mispredicts=(\d+) valid=(\d+)", l)
    if m: mut.append(dict(name=m[1], ticks=int(m[2]), mis=int(m[3]), valid=int(m[4]) == 1))
dif = [l for l in (open("build/f4/fpdiff.log").read() + open("build/f4/fpdiff_vm.log").read()).splitlines() if l.startswith("fpdiff")]
F4 = dict(cm=f4cm, study=dict(cm=study("build/bp/coremark_study.txt"), lx=study("build/bp/linux_study.txt")), ver=f4v, soc=f4soc,
          fpb=dict(soft=int(fpb["soft"][1]), hard=int(fpb["hard"][1]), old=int(fpb_old[1]), ok=fpb["soft"][3] == fpb["hard"][3] == fpb_old[3]),
          linux=dict(cycles=lx["cycles"], old=D["f3"]["linux"]["ooo"]["cycles"], passes=lx["passes"], fails=lx["fails"], ok=lx["ok"], code=lx["code"]),
          mut=mut, diff=dif)
F4["pass"] = sum(v[0] for v in f4v.values()) + sum(v[0] for v in f4soc.values()) + len(f4cm) + F4["fpb"]["ok"] + \
             lx["passes"] + lx["ok"] + (lx["code"] == 0) + sum(m["valid"] for m in mut)
F4["n"] = sum(v[1] for v in f4v.values()) + sum(v[1] for v in f4soc.values()) + len(f4cm) + 1 + lx["passes"] + lx["fails"] + 2 + len(mut)
D["f4"] = F4

# ---------------- F4 big cores, step 2: 3 ALUs, bigger window, committed-store buffer (build/f4b)
G2cm = []
for nm, f in [("F3 Super, 32-bit", "cm_o1_ima"), ("F3 Super, 32-bit, compressed code", "cm_o1_imac"), ("F3 Super, 32-bit, with caches", "cm_co1"),
              ("F3 Super, 64-bit", "cm_o64"), ("X1 Prime, 64-bit, with caches", "cm_x1p")]:
    a, b = stat(f"build/f4/{f}.log"), stat(f"build/f4b/{f}.log"); assert a["valid"] and b["valid"], f
    G2cm.append(dict(name=nm, old=a["ticks"], new=b["ticks"], f3=[r["old"] for r in f4cm if r["name"] == nm][0], instret=b["instret"]))
g2v = {k: isaN(f"build/f4b/{k}.json") for k in f4v}
socs2 = {k: open(f"build/f4b/{k}.log").read() for k in ("soc32", "socf3", "socx1")}
g2soc = {k: [t.count("[PASS]"), t.count("[PASS]") + t.count("[FAIL]")] for k, t in socs2.items()}
fpb2 = {v: re.search(r"total cycles=(\d+) flops=(\d+) checksum=(\w+)", open(f"build/f4b/fpb_{v}.log").read()) for v in ("soft", "hard")}
lx2 = lxboot("build/f4b/linux_ooo.log")
mut2 = []
for l in open("build/f4b/mut/summary.txt").read().splitlines():
    f = [x.strip() for x in l.split("|")]
    mut2.append(dict(name=f[0], isa=f[1], cm=f[2].endswith("=1"), soc=f[3], caught=f[4] == "caught=yes"))
dif2 = [l for l in (open("build/f4b/fpdiff.log").read() + open("build/f4b/fpdiff_vm.log").read()).splitlines() if l.startswith("fpdiff")]
prof = {}
for l in open("build/f4b/prof.txt").read().splitlines():
    for k, v in re.findall(r"(\w+)=(\d+)", l): prof[l.split()[0] + "." + k] = int(v)
F4b = dict(cm=G2cm, ver=g2v, soc=g2soc, diff=dif2, mut=mut2, prof=prof,
           fpb=dict(hard=int(fpb2["hard"][1]), old=F4["fpb"]["hard"], f3=F4["fpb"]["old"], ok=fpb2["soft"][3] == fpb2["hard"][3] == fpb_old[3]),
           linux=dict(cycles=lx2["cycles"], old=F4["linux"]["cycles"], f3=F4["linux"]["old"], passes=lx2["passes"], fails=lx2["fails"], ok=lx2["ok"], code=lx2["code"]))
F4b["pass"] = sum(v[0] for v in g2v.values()) + sum(v[0] for v in g2soc.values()) + len(G2cm) + F4b["fpb"]["ok"] + \
              lx2["passes"] + lx2["ok"] + (lx2["code"] == 0) + sum(m["caught"] for m in mut2)
F4b["n"] = sum(v[1] for v in g2v.values()) + sum(v[1] for v in g2soc.values()) + len(G2cm) + 1 + lx2["passes"] + lx2["fails"] + 2 + len(mut2)
D["f4b"] = F4b

# ---------------- F4 big cores, step 3: 4-wide fetch/rename/retire, fourth ALU, stores retire in any slot (build/f4c)
G3cm = []
for nm, f in [("F3 Super, 32-bit", "cm_o1_ima"), ("F3 Super, 32-bit, compressed code", "cm_o1_imac"), ("F3 Super, 32-bit, with caches", "cm_co1"),
              ("F3 Super, 64-bit", "cm_o64"), ("X1 Prime, 64-bit, with caches", "cm_x1p")]:
    a, b = stat(f"build/f4b/{f}.log"), stat(f"build/f4c/{f}.log"); assert a["valid"] and b["valid"], f
    G3cm.append(dict(name=nm, old=a["ticks"], new=b["ticks"], s1=[r["new"] for r in f4cm if r["name"] == nm][0],
                     f3=[r["old"] for r in f4cm if r["name"] == nm][0], instret=b["instret"]))
g3v = {k: isaN(f"build/f4c/{k}.json") for k in f4v}
socs3 = {k: open(f"build/f4c/{k}.log").read() for k in ("soc32", "socf3", "socx1")}
g3soc = {k: [t.count("[PASS]"), t.count("[PASS]") + t.count("[FAIL]")] for k, t in socs3.items()}
fpb3 = {v: re.search(r"total cycles=(\d+) flops=(\d+) checksum=(\w+)", open(f"build/f4c/fpb_{v}.log").read()) for v in ("soft", "hard")}
lx3 = lxboot("build/f4c/linux_ooo.log")
mut3 = []
for l in open("build/f4c/mut/summary.txt").read().splitlines():
    f = [x.strip() for x in l.split("|")]
    mut3.append(dict(name=f[0], isa=f[1], cm=f[2].endswith("=1"), fpb=f[3].endswith("=1"), soc=f[4], caught=f[5] == "caught=yes",
                     equiv=f[0] in ("st_done_nodata", "sb_nodata", "store_nodata2")))
dif3 = [l for l in (open("build/f4c/fpdiff.log").read() + open("build/f4c/fpdiff_vm.log").read()).splitlines() if l.startswith("fpdiff")]
prof3 = {}
for l in open("build/f4c/prof.txt").read().splitlines():
    for k, v in re.findall(r"(\w+)=(\d+)", l): prof3[l.split()[0] + "." + k] = int(v)
F4c = dict(cm=G3cm, ver=g3v, soc=g3soc, diff=dif3, mut=mut3, prof=prof3,
           fpb=dict(hard=int(fpb3["hard"][1]), old=F4b["fpb"]["hard"], f3=F4["fpb"]["old"], ok=fpb3["soft"][3] == fpb3["hard"][3] == fpb_old[3]),
           linux=dict(cycles=lx3["cycles"], old=F4b["linux"]["cycles"], f3=F4["linux"]["old"], passes=lx3["passes"], fails=lx3["fails"], ok=lx3["ok"], code=lx3["code"]))
F4c["pass"] = sum(v[0] for v in g3v.values()) + sum(v[0] for v in g3soc.values()) + len(G3cm) + F4c["fpb"]["ok"] + \
              lx3["passes"] + lx3["ok"] + (lx3["code"] == 0) + sum(m["caught"] for m in mut3 if not m["equiv"])
F4c["n"] = sum(v[1] for v in g3v.values()) + sum(v[1] for v in g3soc.values()) + len(G3cm) + 1 + lx3["passes"] + lx3["fails"] + 2 + sum(not m["equiv"] for m in mut3)
D["f4c"] = F4c

# ---------------- F4 step 4: vector unit (RVV subset) on the big cores (build/f4d)
def vb(fn):
    t = open(fn).read()
    ks = [dict(name=m[0], s=int(m[1]), v=int(m[2]), ok=m[3] == "1") for m in re.findall(r"VB kernel=(\S+) scalar=(\d+) vector=(\d+) ok=(\d)", t)]
    tot = re.search(r"VB total scalar=(\d+) vector=(\d+) ok=(\d)", t)
    return dict(k=ks, s=int(tot[1]), v=int(tot[2]), ok=tot[3] == "1")
g4v = {k: isaN(f"build/f4d/{k}.json") for k in f4v}
socs4 = {k: open(f"build/f4d/{k}.log").read() for k in ("soc32", "socf3", "socx1")}
g4soc = {k: [t.count("[PASS]"), t.count("[PASS]") + t.count("[FAIL]")] for k, t in socs4.items()}
lx4 = lxboot("build/f4d/linux_ooo.log")
vdl = open("build/f4d/vdiff.log").read()
vdm = re.search(r"vdiff: (\d+) random vector programs x (\d+) cores, (\d+) mismatches", vdl)
mut4 = []
for l in open("build/f4d/mut/summary.txt").read().splitlines():
    f = [x.strip() for x in l.split("|")]
    mut4.append(dict(name=f[0], vt=f[1].split("=", 1)[1], vd=f[2].split("=", 1)[1], vb=f[3].endswith("=1"), caught=f[4] == "caught=yes"))
own = json.load(open("build/f4d/own_so64.json"))["results"]
cm4 = [dict(name=nm, ticks=stat(f"build/f4d/{f}.log")["ticks"], same=stat(f"build/f4d/{f}.log")["ticks"] == stat(f"build/f4c/{f}.log")["ticks"])
       for nm, f in [("F3 Super, 32-bit", "cm_o1_ima"), ("F3 Super, 64-bit", "cm_o64"), ("X1 Prime", "cm_x1p")]]
F4d = dict(vb=dict(so64=vb("build/f4d/vecbench_so64.log"), x1ps=vb("build/f4d/vecbench_x1ps.log")), ver=g4v, soc=g4soc,
           vdiff=[int(vdm[1]), int(vdm[2]), int(vdm[3])], vec_trap=own.get("vec_trap") == "PASS", mut=mut4, cm=cm4,
           linux=dict(cycles=lx4["cycles"], old=F4c["linux"]["cycles"], passes=lx4["passes"], fails=lx4["fails"], ok=lx4["ok"], code=lx4["code"]))
F4d["pass"] = sum(v[0] for v in g4v.values()) + sum(v[0] for v in g4soc.values()) + (vdm[3] == "0") + \
              F4d["vb"]["so64"]["ok"] + F4d["vb"]["x1ps"]["ok"] + lx4["passes"] + lx4["ok"] + (lx4["code"] == 0) + sum(m["caught"] for m in mut4)
F4d["n"] = sum(v[1] for v in g4v.values()) + sum(v[1] for v in g4soc.values()) + 1 + 2 + lx4["passes"] + lx4["fails"] + 2 + len(mut4)
D["f4d"] = F4d
# ---------------- M4: phone platform, 512 MB + 1080x2340 display (build/m4r regression, build/m4 self-test)
gm = {k: isaN(f"build/m4r/{k}.json") for k in f4v}
socm = {k: open(f"build/m4r/{k}.log").read() for k in ("soc32", "socf3", "socx1")}
gmsoc = {k: [t.count("[PASS]"), t.count("[PASS]") + t.count("[FAIL]")] for k, t in socm.items()}
lxm = lxboot("build/m4r/linux_ooo.log")
difm = all(re.search(r", 0 mismatches", open(f"build/m4r/{fn}.log").read()) for fn in ("fpdiff", "fpdiff_vm", "vdiff"))
cmm = [dict(name=f, same=stat(f"build/m4r/{f}.log")["ticks"] == stat(f"build/f4d/{f}.log")["ticks"])
       for f in ("cm_o1_ima", "cm_o1_imac", "cm_o64", "cm_co1", "cm_x1p")]
mutm = []
for l in open("build/m4r/mut/summary.txt").read().splitlines():
    f = [x.strip() for x in l.split("|")]
    mutm.append(dict(name=f[0], r=f[1].split("=", 1)[1], caught=f[3] == "caught=yes"))
st = open("build/m4/run_h1.txt").read()
reft = open("build/m4/ref.txt").read()
refd = [int(x) for x in re.findall(r"(\d+) differ from the reference", reft)]
ext = open("build/m4r/extra.txt").read()
dtl = [l for l in ext.splitlines() if l.startswith("disp_check")]               # Perf core, then Eff core
dtm = [bool(re.search(r"^ooo disp_check.*-> PASS", ext, re.M)), len(dtl) > 0 and dtl[0].endswith("PASS"),
       len(dtl) > 1 and dtl[1].endswith("PASS")]
fullok = bool(re.search(r"^full .*0 differ from the reference", ext, re.M)) and "M4 SELFTEST PASS" in open("build/m4r/selftest_full.log").read()
fw = int(re.search(r"full chip wall (\d+) s", ext)[1]); fcy = int(re.search(r"POWEROFF code=0 cycles=(\d+)", open("build/m4r/selftest_full.log").read())[1])
M4 = dict(draw=int(re.search(r"frame drawn in (\d+) cycles", st)[1]), pixels=1080 * 2340,
          under=int(re.search(r"display_underruns=(\d+)", st)[1]), ref=refd,
          self=[st.count("  ok   "), st.count("  ok   ") + st.count("  FAIL ")], full=fullok, dt=dtm,
          ver=gm, soc=gmsoc, diff=difm, cm=cmm, mut=mutm, speed=[42000, 16000],
          linux=dict(cycles=lxm["cycles"], passes=lxm["passes"], fails=lxm["fails"], ok=lxm["ok"], code=lxm["code"]))
M4["pass"] = sum(v[0] for v in gm.values()) + sum(v[0] for v in gmsoc.values()) + difm + sum(c["same"] for c in cmm) + \
             lxm["passes"] + lxm["ok"] + (lxm["code"] == 0) + sum(m["caught"] for m in mutm) + sum(r == 0 for r in refd) + \
             M4["self"][0] + ("M4 SELFTEST PASS" in st) + fullok + sum(dtm)
M4["n"] = sum(v[1] for v in gm.values()) + sum(v[1] for v in gmsoc.values()) + 1 + len(cmm) + lxm["passes"] + lxm["fails"] + 2 + \
          len(mutm) + 2 + M4["self"][1] + 1 + 1 + 3
# X1 chip: same M4 tests on one Prime core and on the whole chip (build/m4x1)
sx = open("build/m4x1/run_h1.txt").read()
refx = [int(x) for x in re.findall(r"(\d+) differ from the reference", open("build/m4x1/ref.txt").read())]
fx = open("build/m4x1/selftest_full.log").read()
dtx = bool(re.search(r"-> PASS", open("build/m4x1/dt_check.txt").read()))
fullx = "M4 SELFTEST PASS" in fx and "0 differ" in open("build/m4x1/ref_full.txt").read()
M4["x1"] = dict(self=[sx.count("  ok   "), sx.count("  ok   ") + sx.count("  FAIL ")], ref=refx, full=fullx, dt=dtx,
                draw=int(re.search(r"frame drawn in (\d+) cycles", sx)[1]))
M4["pass"] += M4["x1"]["self"][0] + ("M4 SELFTEST PASS" in sx) + sum(r == 0 for r in refx) + fullx + dtx
M4["n"] += M4["x1"]["self"][1] + 1 + 2 + 1 + 1
D["m4"] = M4
print("M4", {k: v for k, v in M4.items() if k not in ("ver",)})
# ---------------- DEEPX-style NPU, phase 1 on F3 (build/dx1)
def dxblock(O, gem_names, chip):
    g = {k: isaN(f"{O}/{k}.json") for k in f4v}
    soc = {k: open(f"{O}/{k}.log").read() for k in ("soc32", "socf3", "socx1")}
    socn = {k: [t.count("[PASS]"), t.count("[PASS]") + t.count("[FAIL]")] for k, t in soc.items()}
    lx = lxboot(f"{O}/linux_ooo.log")
    dif = all(re.search(r", 0 mismatches", open(f"{O}/{fn}.log").read()) for fn in ("fpdiff", "fpdiff_vm", "vdiff"))
    cm = [dict(name=f, ticks=stat(f"{O}/{f}.log")["ticks"], same=stat(f"{O}/{f}.log")["ticks"] == stat(f"build/f4d/{f}.log")["ticks"])
          for f in ("cm_o1_ima", "cm_o1_imac", "cm_o64", "cm_co1", "cm_x1p")]
    gems = {}
    for n in gem_names:
        p = f"{O}/gemv_{n}.json"
        if os.path.exists(p):
            j = json.load(open(p)); gems[n] = dict(ok=j["all_ok"], runs=j["runs"], cpu=j["cpu"], nchecks=len(j["checks"]),
                                                   npass=sum(j["checks"].values()))
    mut = [dict(name=l.split("|")[0].strip(), caught=l.strip().endswith("caught=yes"))
           for l in open(f"{O}/npxmut/summary.txt") if "caught=" in l]
    ext = open(f"{O}/extra.txt").read()
    B = dict(ver=g, soc=socn, diff=dif, cm=cm, gem=gems, mut=mut, chip=chip,
             linux=dict(cycles=lx["cycles"], passes=lx["passes"], fails=lx["fails"], ok=lx["ok"], code=lx["code"]))
    B["pass"] = sum(v[0] for v in g.values()) + sum(v[0] for v in socn.values()) + dif + sum(c["same"] for c in cm) + \
        lx["passes"] + lx["ok"] + (lx["code"] == 0) + sum(m["caught"] for m in mut) + sum(x["npass"] for x in gems.values())
    B["n"] = sum(v[1] for v in g.values()) + sum(v[1] for v in socn.values()) + 1 + len(cm) + lx["passes"] + lx["fails"] + 2 + \
        len(mut) + sum(x["nchecks"] for x in gems.values())
    return B, ext
import os
if os.path.exists("build/dx1/extra.txt") and "EXTRA DONE" in open("build/dx1/extra.txt").read():
    DX, ext = dxblock("build/dx1", ["super_pim", "super_nopim", "perf_pim", "f3chip_pim", "icarus"], "F3")
    disp = [bool(re.search(r"display test %s: PASS" % n, ext)) for n in ("dt", "dt_p", "dt_e", "icarus")]
    dmut = re.search(r"display mutants: (\d+)/(\d+) caught", ext)
    m4a = "M4 SELFTEST PASS" in re.search(r"M4 F3 one core:.*", ext)[0] and "2/2" in re.search(r"M4 F3 one core:.*", ext)[0]
    m4b = "M4 SELFTEST PASS" in re.search(r"M4 F3 whole chip:.*", ext)[0] and "1/1" in re.search(r"M4 F3 whole chip:.*", ext)[0]
    DX.update(disp=disp, dmut=[int(dmut[1]), int(dmut[2])], m4=[m4a, m4b])
    DX["pass"] += sum(disp) + int(dmut[1]) + m4a + m4b
    DX["n"] += 4 + int(dmut[2]) + 2
    D["dx1"] = DX
    print("DX1", DX["pass"], DX["n"])
# ---------------- DEEPX-style NPU, phase 2 on X1 (build/dx2) + F3 -> X1 comparison
if os.path.exists("build/dx2/cmp_done.txt") and "] done" in open("build/dx2/progress.txt").read():
    O = "build/dx2"; pt = open(f"{O}/progress.txt").read()
    keys = ["isa_x1p"] + [f"{k}_x1ps" for k in ("int", "fp", "priv", "own", "vm")]
    g = {k: isaN(f"{O}/{k}.json") for k in keys}
    sx = open(f"{O}/socx1.log").read(); socx = [sx.count("[PASS]"), sx.count("[PASS]") + sx.count("[FAIL]")]
    dif = all(re.search(r", 0 mismatches", open(f"{O}/{fn}.log").read()) for fn in ("fpdiff", "fpdiff_vm", "vdiff"))
    lx = lxboot(f"{O}/linux_x1.log")
    gems = {}
    for n in ("x1prime_pim", "x1prime_nopim", "x1perf_pim", "x1chip_pim"):
        j = json.load(open(f"{O}/gemv_{n}.json")); gems[n] = dict(ok=j["all_ok"], runs=j["runs"], cpu=j["cpu"], nchecks=len(j["checks"]), npass=sum(j["checks"].values()))
    mut = [dict(name=l.split("|")[0].strip(), caught=l.strip().endswith("caught=yes")) for l in open(f"{O}/npxmut/summary.txt") if "caught=" in l]
    disp = "display test X1 Prime: PASS" in pt
    m4 = bool(re.search(r"M4 X1 one Prime core: M4 SELFTEST PASS / 2/2", pt))
    cmx = stat(f"{O}/cm_x1p.log")["ticks"]
    vb = lambda t: [int(v) for v in re.search(r"VB total scalar=(\d+) vector=(\d+)", t).groups()]
    m4draw = lambda p: int(re.search(r"frame drawn in (\d+) cycles", open(p).read())[1])
    d1 = json.load(open("build/dx1/gemv_super_pim.json")); d1p = json.load(open("build/dx1/gemv_perf_pim.json"))
    d1c = json.load(open("build/dx1/gemv_f3chip_pim.json"))
    cmp = [
        ["INT8 GEMV 4096x4096, NPU over its channel (clocks)", d1["runs"]["big"]["cycles"], gems["x1prime_pim"]["runs"]["big"]["cycles"]],
        ["INT8 GEMV 4096x4096, processing in memory (clocks)", d1["runs"]["big_pim"]["cycles"], gems["x1prime_pim"]["runs"]["big_pim"]["cycles"]],
        ["Same GEMV on the whole chip, NPU (clocks)", d1c["runs"]["big"]["cycles"], gems["x1chip_pim"]["runs"]["big"]["cycles"]],
        ["Estimated GEMV power, NPU / PIM (W)", "%.2f / %.2f" % (d1["runs"]["big"]["power_W"], d1["runs"]["big_pim"]["power_W"]),
         "%.2f / %.2f" % (gems["x1prime_pim"]["runs"]["big"]["power_W"], gems["x1prime_pim"]["runs"]["big_pim"]["power_W"])],
        ["GEMV 256x1024 in software, big core (clocks)", d1["cpu"]["cpu256x1024"]["cycles"], gems["x1prime_pim"]["cpu"]["cpu256x1024"]["cycles"]],
        ["GEMV 256x1024 in software, Performance core (clocks)", d1p["cpu"]["cpu256x1024"]["cycles"], gems["x1perf_pim"]["cpu"]["cpu256x1024"]["cycles"]],
        ["CoreMark, big core (clocks)", stat(f"{O}/cmp_f3_cm.log")["ticks"], stat(f"{O}/cmp_x1_cm.log")["ticks"]],
        ["Vector benchmark, big core, scalar code (clocks)", vb(open(f"{O}/cmp_f3_vb.log").read())[0], vb(open(f"{O}/cmp_x1_vb.log").read())[0]],
        ["Vector benchmark, big core, vector code (clocks)", vb(open(f"{O}/cmp_f3_vb.log").read())[1], vb(open(f"{O}/cmp_x1_vb.log").read())[1]],
        ["Linux boot to power-off, one big core (clocks)", lxboot(f"{O}/cmp_f3_linux.log")["cycles"], lxboot(f"{O}/cmp_x1_linux.log")["cycles"]],
        ["M4 test frame drawn, one big core (clocks)", m4draw("build/dx1/m4h1.txt"), m4draw(f"{O}/m4x1h1.txt")]]
    X2 = dict(ver=g, socx=socx, diff=dif, gem=gems, mut=mut, disp=disp, m4=m4, cmp=cmp,
              linux=dict(cycles=lx["cycles"], passes=lx["passes"], fails=lx["fails"], ok=lx["ok"], code=lx["code"]),
              cm_ok="Total ticks" in open(f"{O}/cm_x1p.log").read() and "Correct operation validated" in open(f"{O}/cm_x1p.log").read())
    X2["pass"] = sum(v[0] for v in g.values()) + socx[0] + dif + lx["passes"] + lx["ok"] + (lx["code"] == 0) + \
        sum(m["caught"] for m in mut) + sum(x["npass"] for x in gems.values()) + disp + m4 + X2["cm_ok"]
    X2["n"] = sum(v[1] for v in g.values()) + socx[1] + 1 + lx["passes"] + lx["fails"] + 2 + len(mut) + \
        sum(x["nchecks"] for x in gems.values()) + 3
    D["dx2"] = X2
    print("DX2", X2["pass"], X2["n"]); [print(" ", r) for r in cmp]
# ---------------- phone upgrades: FP8 NPU, hinge sensor, PMU on F3 and X1 (build/t3)
if os.path.exists("build/t3/extra.txt") and "EXTRA DONE" in open("build/t3/extra.txt").read() and \
   "] done" in open("build/t3/progress.txt").read():
    O = "build/t3"; ext = open(f"{O}/extra.txt").read()
    T, ext3 = dxblock(O, [], "F3+X1")
    for k in ("gem", "mut"): T.pop(k)
    def gj(n):
        j = json.load(open(f"{O}/gemv_{n}.json")); return dict(ok=j["all_ok"], runs=j["runs"], cpu=j["cpu"], n=len(j["checks"]), p=sum(j["checks"].values()))
    G = {n: gj(n) for n in ("f3_super_pim", "f3_super_nopim", "f3_perf_pim", "f3_chip_pim", "x1_prime_pim", "x1_perf_pim", "x1_chip_pim", "icarus")}
    def hinge(n):
        t = open(f"{O}/hinge_{n}.log").read()
        return dict(rows=[list(map(int, r)) for r in re.findall(r"HINGE set=(\d+) read=(\d+) deg=(\d+)", t)],
                    ok="-> PASS" in open(f"{O}/hinge_{n}.txt").read(), check=open(f"{O}/hinge_{n}.txt").read().splitlines()[0])
    def pmu(n):
        t = open(f"{O}/pmu_{n}.log").read()
        return dict(ph={m[1]: int(m[2]) for m in re.finditer(r"PMU phase=(\S+) mw=(\d+)", t)},
                    cores=[list(map(int, m.groups())) for m in re.finditer(r"PMU core=(\d+) run=(\d+) wfi=(\d+) gated=(\d+) mw_run=(\d+) mw_wfi=(\d+) mw_gated=(\d+)", t)],
                    ok="-> PASS" in open(f"{O}/pmu_{n}.txt").read(), withheld=int(re.search(r"\((\d+) edges withheld\)", open(f"{O}/pmu_{n}.txt").read())[1]))
    H = {n: hinge(n) for n in ("f3_chip", "x1_chip")}; P = {n: pmu(n) for n in ("f3_chip", "x1_chip")}
    nm = re.search(r"npx mutants \(INT8 \+ FP8\): (\d+)/(\d+)", ext); tm = re.search(r"hinge \+ PMU mutants: (\d+)/(\d+)", ext)
    dm = re.search(r"display mutants: (\d+)/(\d+)", ext)
    flags = dict(disp=[bool(re.search(r"display test %s: PASS" % n, ext)) for n in ("dt", "dt_p", "dt_e", "dtx1", "icarus")],
                 m4=[bool(re.search(r"M4 %s one big core: M4 SELFTEST PASS / 2/2" % n, ext)) for n in ("f3", "x1")],
                 linx1="linux X1: 3 PASS, POWEROFF code=0" in ext,
                 pmu_iv="pmu icarus (3 cores): PASS" in ext, hinge_iv=bool(re.search(r"hinge icarus.*-> PASS", ext)))
    T.update(G=G, H=H, P=P, nmut=[int(nm[1]), int(nm[2])], tmut=[int(tm[1]), int(tm[2])], dmut=[int(dm[1]), int(dm[2])], **flags)
    T["pass"] += sum(g["p"] for g in G.values()) + sum(h["ok"] for h in H.values()) + sum(p["ok"] for p in P.values()) + \
        int(nm[1]) + int(tm[1]) + int(dm[1]) + sum(flags["disp"]) + sum(flags["m4"]) + flags["linx1"] + flags["pmu_iv"] + flags["hinge_iv"]
    T["n"] += sum(g["n"] for g in G.values()) + 2 + 2 + int(nm[2]) + int(tm[2]) + int(dm[2]) + 5 + 2 + 3
    D["t3"] = T
    print("T3", T["pass"], T["n"])
# ---------------- X1 upgrade: DX-M2-class NPU, zHBM option, thermal DVFS, liveness fixes (build/x1up, build/therm)
if os.path.exists("build/x1up/llm.json") and os.path.exists("build/x1up/npx2mut/summary.txt"):
    O = "build/x1up"; pg = open(f"{O}/progress.txt").read()
    L = json.load(open(f"{O}/llm.json")); TH = json.load(open("build/therm/therm.json"))
    def gj(n):
        j = json.load(open(f"{O}/gemv_{n}.json")); return dict(ok=j["all_ok"], runs={k: dict(cycles=v["cycles"], bounds=v.get("bounds"), power_W=v["power_W"]) for k, v in j["runs"].items()}, n=len(j["checks"]), p=sum(j["checks"].values()))
    G = {n: gj(n) for n in ("x1_prime_pim", "x1_perf_pim")}
    # official suites: the first line of each run_isa summary in progress.txt
    suites = re.findall(r"^(\S+): PASS (\d+) FAIL (\d+)", pg, re.M)
    cm = re.search(r"cm_x1p: Total ticks\s*:\s*(\d+).* (\d)$", pg, re.M)
    mut2 = re.search(r"npx2 mutants: (\d+)/(\d+) caught", pg)
    lv = [x for x in re.findall(r"fault: (\S+) off -> (.*) \| caught=(\w+)", pg) if x[0] != "sbage"]
    # store-buffer aging: the starve test does not exercise it (the bypass alone finishes it); sbspin_test does:
    # the core without aging (X1 before the upgrade, same core as F3) deadlocks, the upgraded X1 finishes
    sbo = open("build/usb4/sbspin_stx1.log").read(); sbn = open("build/usb4/sbspin_st2.log").read()
    lv.insert(0, ("sbage", "sbspin: without aging " + ("deadlock" if "done=0" in sbo else "finished") + ", with aging " + re.search(r"SBSPIN done=(\d) clocks=(\d+)", sbn)[2] + " clocks",
                  "yes" if ("done=0" in sbo and "done=1" in sbn) else "no"))
    L3 = json.load(open("build/dxm2/llm_g3.json"))
    L["configs"].update(L3["configs"])
    X = dict(G=G, llm={k: dict(gen=v["gen"], ch=v["channels"], zh=v["zhbm"], ok=v["python_ok"], bad=v["python_bad"], tb=v["timing_in_bounds"],
                               sets={s: dict(tok=r["tok_per_s"], mj=r["mJ_per_token"], w=r["power_W"], gbps=r["eff_GBps"], layer=r["layer_clocks"]) for s, r in v["sets"].items()})
                         for k, v in L["configs"].items()},
             therm={k: {kk: v.get(kk) for kk in ("first_throttle_s", "tj_max", "ts_max", "sustained_work_rel", "work_total", "npu_total", "avg_W", "level_residency", "limits_held", "energy_J")} | dict(trace=[[round(r["t_s"]), round(r["tj"], 1), round(r["ts"], 1), r["lvl"], r["mw"]] for r in v["trace"]])
                    for k, v in TH["runs"].items()},
             suites=suites, cm=int(cm[1]) if cm else None, cm_ok=bool(cm and cm[2] == "1"),
             socx1=re.search(r"socx1: SOC TESTS: PASS (\d+) FAIL (\d+)", pg).groups() if re.search(r"socx1: SOC TESTS", pg) else None,
             starve=re.search(r"starve_test: (STARVE.*?)(?: POWEROFF code=0)?$", pg, re.M)[1] if re.search(r"starve_test: STARVE", pg) else "fail",
             liveness=lv, mut2=[int(mut2[1]), int(mut2[2])] if mut2 else [0, 0],
             mutlist=[l.split(" | ") for l in open(f"{O}/npx2mut/summary.txt").read().splitlines()[1:]] if os.path.exists(f"{O}/npx2mut/summary.txt") else [],
             lines=[l.split("] ", 1)[1] for l in pg.splitlines() if l.startswith("[")])
    uj = "build/x1fin/usb4.json" if os.path.exists("build/x1fin/usb4.json") else "build/usb4/u4.json"
    if os.path.exists(uj):
        U = json.load(open(uj))
        X["usb4"] = dict(ok=U["all_ok"], n=len(U["checks"]), p=sum(U["checks"].values()),
                         runs=[{k: o.get(k) for k in ("name", "asym", "cycles", "tx_gbps_when_link_bound", "rx_gbps_when_link_bound", "pcie_tx_data_gbps", "pcie_rx_data_gbps", "cpu_slowdown")} for o in U["runs"]],
                         radio=[dict(name=o["name"], cycles=o["cycles"], cpu_slowdown=o.get("cpu_slowdown"), streams={k: dict(ok=v["ok"], under=v["underruns"], gbps=v["peak_gbps"], bytes=v["bytes"]) for k, v in o["streams"].items()}) for o in U["radio"]])
        ivt = open("build/usb4/iv_check.txt").read() if os.path.exists("build/usb4/iv_check.txt") else ""
        X["usb4"]["icarus"] = ivt.strip().splitlines()[-1] if ivt.strip() else "not run"
    if os.path.exists("build/x1fin/progress.txt"):
        fp = open("build/x1fin/progress.txt").read()
        X["fin"] = [l.split("] ", 1)[1] for l in fp.splitlines() if l.startswith("[") and not l.endswith("done")]
        X["spmut"] = re.findall(r"fault (\S+) \| caught=(\w+)", fp)
    D["x1up"] = X
    print("X1UP", len(X["lines"]))
# ---------------- liveness fixes in both chips (build/fix)
if os.path.exists("build/fix/extra.txt") and "EXTRA DONE" in open("build/fix/extra.txt").read() and \
   "] done" in open("build/fix/progress.txt").read():
    ex = open("build/fix/extra.txt").read(); pg = open("build/fix/progress.txt").read()
    suites = re.findall(r"^(\S+): PASS (\d+) FAIL (\d+)", ex + "\n" + pg, re.M)
    cmn = {m[1]: int(m[2]) for m in re.finditer(r"^\[[^]]+\] (cm_\S+): Total ticks\s*:\s*(\d+)", pg, re.M)}
    cmo = {m[1]: int(m[2]) for m in re.finditer(r"^\[[^]]+\] (cm_\S+): Total ticks\s*:\s*(\d+)", open("build/t3/progress.txt").read(), re.M)}
    lv = re.findall(r"^\[[^]]+\] (x_st\w+): (STARVE.*?) \| (SBSPIN.*)$", ex, re.M)
    D["fix"] = dict(suites=suites, p=sum(int(s[1]) for s in suites), n=sum(int(s[1]) + int(s[2]) for s in suites),
                    cm=[[k, cmo.get(k), v] for k, v in cmn.items()], live=lv,
                    linux=re.search(r"linux: (.*)", pg)[1] if re.search(r"linux: (.*)", pg) else "missing",
                    soc=re.findall(r"(soc\w+): SOC TESTS: PASS (\d+) FAIL (\d+)", pg),
                    lines=[l.split("] ", 1)[1] for l in ex.splitlines() if l.startswith("[") and ": " in l.split("] ", 1)[1]])
    print("FIX", D["fix"]["p"], D["fix"]["n"])
# ---------------- 2026-12-01: the 12 speed / power improvements (build/pw2)
if os.path.exists("build/pw2/progress.txt") and "ALL DONE" in open("build/pw2/progress.txt").read():
    O = "build/pw2"; pg = open(f"{O}/progress.txt").read(); f4 = open(f"{O}/f4/progress.txt").read()
    J = lambda f: json.load(open(f"{O}/{f}")) if os.path.exists(f"{O}/{f}") else None
    suites = re.findall(r"^(\S+): PASS (\d+) FAIL (\d+)", pg + "\n" + f4, re.M)
    def poff(f):
        m = re.search(r"POWEROFF code=(\d+) cycles=(\d+)", open(f).read()) if os.path.exists(f) else None
        return [int(m[1]), int(m[2])] if m else None
    # write-back + prefetch vs write-through, same builds otherwise
    wb = {}
    for b_ in ("p_f3wb", "p_f3wt", "p_f3pf", "p_x1wb", "p_x1wt"):
        v = open(f"{O}/vb_{b_}.log").read(); c = open(f"{O}/cm_{b_}.log").read()
        m = re.search(r"VB total scalar=(\d+) vector=(\d+) ok=(\d)", v); t = re.search(r"Total ticks\s*:\s*(\d+)", c)
        st = re.search(r"CACHE hart=0 .*dhit=(\d+) dmiss=(\d+)(?: dwb=(\d+) dpf=(\d+) dpfhit=(\d+) dlocal=(\d+))?", v)
        wb[b_] = dict(scalar=int(m[1]), vector=int(m[2]), vok=m[3] == "1", cm=int(t[1]) if t else None, cmok="Correct operation validated" in c,
                      cache=[int(x) if x else 0 for x in st.groups()] if st else None)
    socwb = poff(f"{O}/f4/socf3.log"); socwt = poff(f"{O}/socf3_wt.log")
    lx = {b_: poff(f"{O}/linux_{b_}.log") for b_ in ("p_lxwb", "p_lxwt", "p_lxx1")}
    lxpass = {b_: open(f"{O}/linux_{b_}.log").read().count("PASS") if os.path.exists(f"{O}/linux_{b_}.log") else 0 for b_ in lx}
    def pmu(n):
        t = open(f"{O}/pmu_{n}.log").read(); w = re.search(r"wake_from_off_cyc=(\d+) pg_wake=(\d+)", t)
        return dict(ph={m[1]: int(m[2]) for m in re.finditer(r"PMU phase=(\S+) mw=(\d+)", t)}, wake=int(w[1]) if w else None,
                    ok="-> PASS" in re.search(r"pmu %s: (.*)" % n, pg)[1])
    U = J("usb4.json"); P = J("prompt.json"); PC = J("prompt_chip.json"); L = J("llm.json"); G = J("gemv.json"); TH = J("therm2/therm.json") or J("therm/therm.json")
    Lold = json.load(open("build/dxm2/llm.json")); Lold["configs"].update(json.load(open("build/dxm2/llm_g3.json"))["configs"])
    THo = json.load(open("build/therm/therm.json"))
    Gold = json.load(open("build/x1fin/gemv.json")) if os.path.exists("build/x1fin/gemv.json") else None
    mutl = [l.split(" | ") for l in open(f"{O}/l1mut/summary.txt").read().splitlines() if " | " in l and not l.startswith("clean")]
    mutn = [l.split(" | ") for l in open(f"{O}/npx3mut/summary.txt").read().splitlines() if " | " in l and not l.startswith("clean")]
    thsum = lambda T: {k: {kk: v.get(kk) for kk in ("first_throttle_s", "tj_max", "ts_max", "sustained_work_rel", "sustained_npu_rel", "work_total", "npu_total", "avg_W", "level_residency", "limits_held", "energy_J", "level_changes")} for k, v in T["runs"].items()}
    X = dict(suites=suites, wb=wb, socwb=socwb, socwt=socwt, socold=poff("build/fix/socf3.log"), lx=lx, lxpass=lxpass, lxx1old=poff("build/x1up/linux.log"),
             pmu={n: pmu(n) for n in ("f3", "x1")}, pmuold={n: {m[1]: int(m[2]) for m in re.finditer(r"PMU phase=(\S+) mw=(\d+)", open(f"build/fix/pmu_{n}.log").read())} for n in ("f3", "x1")},
             usb4=dict(ok=U["all_ok"], n=len(U["checks"]), p=sum(U["checks"].values()), cl=U.get("cl"), saving=U.get("cl_saving"),
                       runs=[{k: o.get(k) for k in ("name", "cycles", "tx_gbps_when_link_bound", "rx_gbps_when_link_bound", "pcie_tx_data_gbps")} for o in U["runs"]]) if U else None,
             prompt=dict(ok=P["all_ok"], n=len(P["checks"]), p=sum(P["checks"].values()), calls=P["calls"], prefill=P.get("prefill"), speed=P.get("batch_speedup_q_i8"),
                         attn=P["attn"], cpu=P.get("attn_cpu"), sr=P.get("sr"), dvfs=P.get("npu_dvfs")) if P else None,
             chip=dict(ok=PC["all_ok"], n=len(PC["checks"]), p=sum(PC["checks"].values()), attn=PC["attn"]) if PC else None,
             llm={k: dict(ok=v["python_ok"], bad=v["python_bad"], sets={s: dict(tok=r["tok_per_s"], mj=r["mJ_per_token"], w=r["power_W"], layer=r["layer_clocks"]) for s, r in v["sets"].items()}) for k, v in L["configs"].items()} if L else None,
             llmold={k: {s: dict(tok=r["tok_per_s"], mj=r["mJ_per_token"], layer=r["layer_clocks"]) for s, r in v["sets"].items()} for k, v in Lold["configs"].items()},
             gemv=dict(ok=G["all_ok"], n=len(G["checks"]), p=sum(G["checks"].values()), pim={k: [v["cycles"], (Gold["runs"].get(k, {}).get("cycles") if Gold else None)] for k, v in G["runs"].items() if k.endswith("_pim")}) if G else None,
             therm=thsum(TH) if TH else None, thermold=thsum(THo),
             trace={k: [[round(r["t_s"]), round(r["tj"], 1), round(r["ts"], 1), r["lvl"], r["mw"]] for r in v["trace"]] for k, v in TH["runs"].items() if k in ("phone", "cpu_first")} if TH else None,
             tracold=[[round(r["t_s"]), round(r["tj"], 1), round(r["ts"], 1), r["lvl"], r["mw"]] for r in THo["runs"]["phone"]["trace"]],
             mutl=mutl, mutn=mutn, lines=[l.split("] ", 1)[1] for l in (pg + "\n" + f4).splitlines() if l.startswith("[") and ": " in l.split("] ", 1)[1]])
    # checks counted in the page total: every official-suite program, the system-test programs, the checkers' checks,
    # every planted fault caught
    soc12 = re.search(r"soc tests, 12-core X1: SOC TESTS: PASS (\d+) FAIL (\d+)", pg)
    socs = re.findall(r"(soc\w+): SOC TESTS: PASS (\d+) FAIL (\d+)", f4)
    flags = ["SMC TEST PASS" in re.search(r"smc X1 chip: (.*)", pg)[1], "SMC TEST PASS" in re.search(r"smc F3 chip: (.*)", pg)[1],
             X["pmu"]["f3"]["ok"], X["pmu"]["x1"]["ok"], "hinge f3: PASS" in pg, "hinge x1: PASS" in pg,
             all(v and v[0] == 0 for v in lx.values()), "M4 f3: M4 SELFTEST PASS / 2/2" in pg, "M4 x1: M4 SELFTEST PASS / 2/2" in pg,
             len(re.findall(r"p_st\w+: STARVE loaded_before_stop=1 .* \| SBSPIN done=1", pg)) == 3,
             "linux: 3 PASS, POWEROFF code=0" in f4, all(x["vok"] and x["cmok"] for x in wb.values()), "socf3 write-through: SOC TESTS: PASS 36 FAIL 0" in pg]
    X["flags"] = flags
    X["pass"] = sum(int(s_[1]) for s_ in suites) + (int(soc12[1]) if soc12 else 0) + sum(int(s_[1]) for s_ in socs) + \
        sum(x["p"] for x in (X["usb4"], X["prompt"], X["chip"], X["gemv"]) if x) + sum(m[-1].strip() == "caught=yes" for m in mutl + mutn) + sum(flags)
    X["n"] = sum(int(s_[1]) + int(s_[2]) for s_ in suites) + (int(soc12[1]) + int(soc12[2]) if soc12 else 0) + sum(int(s_[1]) + int(s_[2]) for s_ in socs) + \
        sum(x["n"] for x in (X["usb4"], X["prompt"], X["chip"], X["gemv"]) if x) + len(mutl) + len(mutn) + len(flags)
    D["pw"] = X
    print("PW", X["pass"], X["n"])
json.dump(D, open("build/pagedata.json", "w"), separators=(",", ":"))
print(json.dumps({k: D["f3"][k] for k in ("pnr", "cores", "sta", "vt", "nodes")}, indent=1)[:4000])
