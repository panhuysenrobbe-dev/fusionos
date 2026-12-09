#!/bin/bash
# X1 upgrade (DX-M2-class NPU, thermal DVFS, store-buffer aging + fill-cancel bypass) — full X1 regression, plus proof
# that F3 is unchanged (exact numbers of the T3 regression). Results: build/x1up/.
cd "$(dirname "$0")/.."
O=${OUT:-build/x1up}; mkdir -p $O; : > $O/progress.txt
X1="$(cat build/x1_defines.txt) -DFX_DXM2"   # -DFX_DXM2: the X1 upgrade (made the default at the end)
XS="-DFX_X1 -DFX_DXM2 -DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE"
log() { echo "[$(date +%H:%M:%S)] $*" | tee -a $O/progress.txt; }
B() { ./tools/vb.sh $1 "$2" > /dev/null || { log "BUILD FAILED $1"; exit 1; }; }
I() { ISA=build/$1 python3 tools/run_isa.py "$2" $3 $O/$3.json | head -1 | tee -a $O/progress.txt; }
log "builds (X1 = upgraded by default now; -DFX_X1_LEGACY = the X1 before)"
B u_x1p   "-DFX_X1 -DFX_DXM2 -DFX_RV64 -DFX_CACHE -DFX_RAM_WORDS=262144 -DFX_OOO -DNX=1 -DNP=0 -DNE=0"
B u_x1ps  "$XS -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=262144"
B u_socx1 "$X1 -DFX_FPU -DFX_SMODE -DPIM_SIM"
B u_npx   "$XS -DFX_RAM_WORDS=134217728 -DNX=1 -DNP=0 -DNE=0 -DPIM_SIM"
B u_npxpf "-DFX_X1 -DFX_DXM2 -DFX_RV64 -DFX_CACHE -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=134217728 -DNX=0 -DNP=1 -DNE=0 -DPIM_SIM"
B u_zhb   "$XS -DFX_RAM_WORDS=262144 -DNX=1 -DNP=0 -DNE=0 -DPIM_SIM -DZHBM"
B u_st    "-DFX_X1 -DFX_DXM2 -DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_RAM_WORDS=262144 -DNX=3 -DNP=0 -DNE=0"
B u_lx    "$XS -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=16777216"
log "official suites (X1 Prime, upgraded core)"
I isa64 build/vl/u_x1p/sim isa_x1p
for s in isa64:int isafp:fp isapriv:priv isaown:own isavm:vm; do I ${s%%:*} build/vl/u_x1ps/sim ${s##*:}_x1ps; done
log "benchmarks and system tests"
build/vl/u_x1p/sim +hex=build/coremark_rv64imac_i80.hex +max=200000000 > $O/cm_x1p.log 2>&1; log "cm_x1p: $(grep -h 'Total ticks' $O/cm_x1p.log) $(grep -c 'Correct operation validated' $O/cm_x1p.log)"
build/vl/u_socx1/sim +hex=build/soc_test_x1f.hex +max=80000000 > $O/socx1.log 2>&1; log "socx1: $(grep 'SOC TESTS' $O/socx1.log)"
build/vl/u_x1ps/sim +hex=build/vecbench.hex +max=50000000 > $O/vecbench.log 2>&1; log "vecbench X1 Prime: $(grep 'VB total' $O/vecbench.log)"
python3 tools/fpdiff.py ${FPDIFF_N:-500} 4 build/vl/f_x64/sim build/vl/t_fo64/sim build/vl/u_x1ps/sim 2>&1 | tail -3 | tee $O/fpdiff.log | tee -a $O/progress.txt
python3 tools/vdiff.py ${VDIFF_N:-300} 11 build/vl/t_so64/sim build/vl/u_x1ps/sim 2>&1 | tail -4 | tee $O/vdiff.log | tee -a $O/progress.txt
log "liveness fixes"
timeout 900 build/vl/u_st/sim +hex=build/starve_test.hex +max=600000 > $O/starve.log 2>&1; log "starve_test: $(grep STARVE $O/starve.log) $(grep -o 'POWEROFF code=0' $O/starve.log)"
for m in "sbage:rtl/fx_soc.v:, .SBAGE(16):, .SBAGE(0)" "kbyp:rtl/fx_soc.v:localparam KB = 1;:localparam KB = 0;"; do
  n=${m%%:*}; r=${m#*:}; f=${r%%:*}; r=${r#*:}; a=${r%%:*}; b=${r#*:}
  D=/tmp/fxlv_$n; rm -rf $D; mkdir -p $D; cp -r rtl sim $D/
  python3 -c "import sys;p,a,b=sys.argv[1:];s=open(p).read();assert s.count(a)==1;open(p,'w').write(s.replace(a,b))" $D/$f "$a" "$b"
  verilator --binary --timing -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN -O3 --x-assign fast --x-initial fast --top-module tb \
    -DFX_X1 -DFX_DXM2 -DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_RAM_WORDS=262144 -DNX=3 -DNP=0 -DNE=0 -Mdir $D/v -o sim $D/sim/tb.v $D/rtl/*.v -j 2 > /dev/null 2>&1
  timeout 900 $D/v/sim +hex=build/starve_test.hex +max=600000 > $O/starve_$n.log 2>&1
  c=no; grep -q "loaded_before_stop=1" $O/starve_$n.log || c=yes
  log "fault: $n off -> $(grep -o 'STARVE.*' $O/starve_$n.log || echo 'deadlock (timeout)') | caught=$c"; rm -rf $D; done
log "Linux on the upgraded X1 Prime"
stdbuf -oL build/vl/u_lx/sim +hex=build/linux/boot.hex +max=2000000000 > $O/linux.log 2>&1; log "linux X1: $(grep -c PASS $O/linux.log) PASS, $(grep POWEROFF $O/linux.log)"
log "NPU generation 2"
gem() { timeout 9000 build/vl/$2/sim +hex=build/gemv_g2.hex +npxhex=build/gemv/npx.hex +max=120000000 > $O/gemv_$1.log 2>&1
  GEMV_NEED_BIG=1 python3 tools/gemv_report.py $O/gemv_$1.log build/gemv/expected.json $O/gemv_$1.json "$1" > $O/gemv_$1.txt 2>&1
  log "gemv $1: $(tail -1 $O/gemv_$1.txt | grep -o 'ALL OK\|FAIL') ($(python3 -c "import json;d=json.load(open('$O/gemv_$1.json'));c=d['checks'];print(sum(c.values()),'/',len(c))"))"; }
gem x1_prime_pim u_npx; gem x1_perf_pim u_npxpf
for c in dxm2:u_npx zhbm:u_zhb; do timeout 9000 build/vl/${c#*:}/sim +hex=build/llm_bench.hex +npxfill=12345 +max=900000000 > $O/llm_${c%%:*}.log 2>&1; done
python3 tools/llm_report.py $O/llm.json 12345 dxm1=build/dxm2/llm_g1.log dxm2=$O/llm_dxm2.log zhbm=$O/llm_zhbm.log > $O/llm.txt 2>&1
log "LLM token benchmark: $(tail -1 $O/llm.txt); $(grep python $O/llm.txt | tr '\n' ' ')"
log "whole X1 chip (upgraded): PMU, hinge, GEMV"
build/vl/u_socx1/sim +hex=build/pmu_test.hex +max=6000000 > $O/pmu.log 2>&1; python3 tools/pmu_check.py $O/pmu.log > $O/pmu.txt 2>&1; log "pmu x1 chip: $(tail -1 $O/pmu.txt)"
build/vl/u_socx1/sim +hex=build/hinge_test.hex +max=20000000 +i2c > $O/hinge.log 2>&1; log "hinge x1 chip: $(python3 tools/hinge_check.py $O/hinge.log | head -1)"
OUT=$O bash tools/npx2_mutants.sh > /dev/null 2>&1
log "npx2 mutants: $(grep -c 'caught=yes' $O/npx2mut/summary.txt)/$(grep -c 'caught=' $O/npx2mut/summary.txt) caught; $(head -1 $O/npx2mut/summary.txt)"
log "Icarus (second simulator): X1 generation-2 NPU, quick"
iverilog -g2012 -DFX_X1 -DFX_DXM2 -DFX_RV64 -DFX_FPU -DFX_SMODE -DNX=0 -DNP=0 -DNE=1 -DFX_RAM_WORDS=262144 -DFX_NPX_MW=262144 -DPIM_SIM -o build/iv_x1up.vvp sim/tb.v rtl/*.v 2>&1 | grep -i error
timeout 9000 vvp -n build/iv_x1up.vvp +hex=build/gemv_g2q.hex +max=3000000 > $O/gemv_icarus.log 2>&1
python3 tools/gemv_report.py $O/gemv_icarus.log build/gemv/expected.json $O/gemv_icarus.json icarus > $O/gemv_icarus.txt 2>&1
log "gemv icarus (gen 2, quick): $(tail -1 $O/gemv_icarus.txt | grep -o 'ALL OK\|FAIL')"
log "M4 boot path on the upgraded X1 (after the T3 regression has used build/vl/m4x1h1)"
until grep -q "EXTRA DONE" build/t3/extra.txt; do sleep 60; done
M4X1=-DFX_DXM2 bash tools/build_m4.sh x1h1 > /dev/null 2>&1
bash tools/run_os.sh build/m4_selftest.elf --x1 --panel --out $O/m4 > $O/m4.txt 2>&1
python3 tools/m4_ref.py $O/m4/frame.hex $O/m4/panel.hex > $O/m4.ref 2>&1; rm -f $O/m4/*.hex
log "M4 x1: $(grep -o 'M4 SELFTEST PASS\|M4 SELFTEST FAIL' $O/m4.txt) / $(grep -c '0 differ' $O/m4.ref)/2 frames pixel-exact"
log "F3 unchanged (same numbers as build/t3)"
B u_f3s "-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=134217728 -DNX=1 -DNP=0 -DNE=0 -DPIM_SIM"
B u_f3c "-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE"
build/vl/u_f3c/sim +hex=build/pmu_test.hex +max=6000000 > $O/f3_pmu.log 2>&1; log "F3 pmu: $(python3 tools/pmu_check.py $O/f3_pmu.log | tail -1)"
build/vl/u_f3c/sim +hex=build/soc_test64f.hex +max=80000000 > $O/f3_soc.log 2>&1; log "F3 soc: $(grep 'SOC TESTS' $O/f3_soc.log)"
timeout 9000 build/vl/u_f3s/sim +hex=build/gemv_test.hex +npxhex=build/gemv/npx.hex +max=80000000 > $O/f3_gemv.log 2>&1
python3 - $O/f3_gemv.log build/t3/gemv_f3_super_pim.log <<'P' | tee -a $O/progress.txt
import re,sys
g=lambda f:{m[1]:m[2] for m in re.finditer(r"GEMV name=(\S+) (cycles=\d+.*)",open(f).read())}
a,b=g(sys.argv[1]),g(sys.argv[2]); print(f"F3 gemv vs T3: {sum(a.get(k)==v for k,v in b.items())}/{len(b)} runs identical (cycles, counters, hashes)")
P
B u_stf3 "-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_RAM_WORDS=262144 -DNX=3 -DNP=0 -DNE=0"
timeout 900 build/vl/u_stf3/sim +hex=build/starve_test.hex +max=600000 > $O/starve_f3.log 2>&1
log "F3 (not changed, for the record) starve_test: $(grep -o 'STARVE.*' $O/starve_f3.log || echo 'deadlock (timeout): the store-buffer issue is present on F3 too')"
log "done"
