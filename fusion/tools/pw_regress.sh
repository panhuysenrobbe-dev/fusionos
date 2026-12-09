#!/bin/bash
# 2026-12-01 "do all those" — final regression of both chips after the 12 speed / power improvements:
#   write-back L1 data caches + next-line prefetcher (both chips), core power gating (both chips), X1: 8-level smooth
#   thermal control, two DVFS domains, NPU DRAM self-refresh, USB4 CL states, NPU batch (prompt) mode, attention
#   on the NPU, PIM group overlap, 2 efficiency cores (4 Prime + 6 Performance + 2 Efficiency).
# Stream 1: tools/f4_regress.sh (every out-of-order build, official suites, CoreMark, system tests, differential,
# vector, Linux, Icarus). Stream 2 (this script, in parallel): everything else. Results: build/pw2/.
cd "$(dirname "$0")/.."
O=build/pw2; mkdir -p $O; : > $O/progress.txt
log() { echo "[$(date +%H:%M:%S)] $*" | tee -a $O/progress.txt; }
B() { ./tools/vb.sh $1 "$2" > /dev/null || { log "BUILD FAILED $1"; }; }
I() { ISA=build/$1 python3 tools/run_isa.py "$2" $3 $O/$3.json | head -1 | tee -a $O/progress.txt; }
X1="$(cat build/x1_defines.txt)"
XS="-DFX_X1 -DFX_DXM2 -DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE"

log "stream 1: full out-of-order regression (tools/f4_regress.sh -> $O/f4) started in the background"
( OUT=$O/f4 bash tools/f4_regress.sh > $O/f4_stdout.txt 2>&1; log "STREAM 1 DONE" ) &

log "builds"
B p_thx1 "$X1 -DFX_FPU -DFX_SMODE -DFX_DXM2 -DPIM_SIM"                                  # whole X1, 12 cores
B p_chf3 "-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=134217728 -DPIM_SIM"  # whole F3
B p_npx  "$XS -DFX_RAM_WORDS=134217728 -DNX=1 -DNP=0 -DNE=0 -DPIM_SIM"
B p_zhb  "$XS -DFX_RAM_WORDS=262144 -DNX=1 -DNP=0 -DNE=0 -DPIM_SIM -DZHBM"
B p_u4   "$XS -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=8388608"

log "X1: 4 Prime + 6 Performance + 2 Efficiency"
build/vl/p_thx1/sim +hex=build/soc_test_x1f.hex +max=80000000 > $O/socx1_12.log 2>&1
log "soc tests, 12-core X1: $(grep -o 'SOC TESTS.*' $O/socx1_12.log) $(grep -o 'POWEROFF.*' $O/socx1_12.log) harts=$(grep -c '^CACHE hart' $O/socx1_12.log)"
build/vl/p_thx1/sim +hex=build/smc_test.hex +max=5000000 > $O/smc_x1.log 2>&1; log "smc X1 chip: $(grep -o 'SMC TEST [A-Z]*' $O/smc_x1.log)"
build/vl/p_chf3/sim +hex=build/smc_test.hex +max=5000000 > $O/smc_f3.log 2>&1; log "smc F3 chip: $(grep -o 'SMC TEST [A-Z]*' $O/smc_f3.log)"

log "power: PMU (clock + power gating), both chips"
for c in f3:p_chf3 x1:p_thx1; do n=${c%%:*}; b=${c#*:}
  build/vl/$b/sim +hex=build/pmu_test.hex +max=6000000 > $O/pmu_$n.log 2>&1; log "pmu $n: $(python3 tools/pmu_check.py $O/pmu_$n.log | sed 's/.*clock edges/clock edges/')"
  build/vl/$b/sim +hex=build/hinge_test.hex +max=20000000 +i2c > $O/hinge_$n.log 2>&1; log "hinge $n: $(python3 tools/hinge_check.py $O/hinge_$n.log | grep -o 'PASS$\|FAIL$')"; done

log "USB4 + radios + link power states (X1)"
timeout 9000 build/vl/p_u4/sim +hex=build/usb4_test.hex +max=80000000 > $O/usb4.log 2>&1
python3 tools/usb4_check.py $O/usb4.log $O/usb4.json > $O/usb4.txt 2>&1; log "usb4: $(tail -1 $O/usb4.txt) | $(grep 'saving' $O/usb4.txt)"

log "NPU: batch / attention / self-refresh / NPU DVFS (X1)"
timeout 9000 build/vl/p_npx/sim +hex=build/prompt_bench.hex +npxfill=12345 +max=900000000 > $O/prompt.log 2>&1
timeout 3000 python3 tools/prompt_ref.py $O/prompt.log 12345 $O/prompt.json > $O/prompt.txt 2>&1; log "prompt bench: $(tail -1 $O/prompt.txt)"
timeout 9000 build/vl/p_thx1/sim +hex=build/prompt_attn.hex +npxfill=12345 +max=200000000 > $O/prompt_chip.log 2>&1
timeout 3000 python3 tools/prompt_ref.py $O/prompt_chip.log 12345 $O/prompt_chip.json > $O/prompt_chip.txt 2>&1; log "attention, whole X1 (4 Prime cores): $(tail -1 $O/prompt_chip.txt)"
timeout 3000 build/vl/p_npx/sim +hex=build/gemv_g2.hex +npxhex=build/gemv/npx.hex +max=120000000 > $O/gemv.log 2>&1
GEMV_NEED_BIG=1 python3 tools/gemv_report.py $O/gemv.log build/gemv/expected.json $O/gemv.json gen3 > $O/gemv.txt 2>&1; log "gemv gen 3: $(tail -1 $O/gemv.txt | grep -o 'ALL OK\|FAIL')"
for c in dxm3:p_npx zhbm3:p_zhb; do timeout 12000 build/vl/${c#*:}/sim +hex=build/llm_bench.hex +npxfill=12345 +max=900000000 > $O/llm_${c%%:*}.log 2>&1; done
python3 tools/llm_report.py $O/llm.json 12345 dxm3=$O/llm_dxm3.log zhbm3=$O/llm_zhbm3.log > $O/llm.txt 2>&1; log "llm decode: $(tail -1 $O/llm.txt)"

log "thermal (X1, 12 cores): 8-level smooth control, both policies"
OUT=$O/therm SIM=build/vl/p_thx1/sim bash tools/therm_runs.sh > /dev/null 2>&1
timeout 9000 build/vl/p_thx1/sim +hex=build/therm_cpufirst.hex +npxfill=7 +max=20000000 > $O/therm/cpufirst.log 2>&1
python3 tools/therm_report.py $O/therm/therm.json phone=$O/therm/phone.log micro=$O/therm/micro.log fold=$O/therm/fold.log \
  fold_micro=$O/therm/fold_micro.log a13_fold_micro=$O/therm/all3.log no_throttle=$O/therm/nothrot.log cpu_first=$O/therm/cpufirst.log > $O/therm/therm.txt 2>&1
log "therm: $(tail -1 $O/therm/therm.txt)"

log "write-back + prefetch vs write-through (cached cores, same builds otherwise)"
B p_f3wb "-DFX_RV64 -DFX_FPU -DFX_OOO -DFX_CACHE -DFX_SMODE -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=262144"
B p_f3wt "-DFX_RV64 -DFX_FPU -DFX_OOO -DFX_CACHE -DFX_SMODE -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=262144 -DFX_WT -DFX_NOPF"
B p_f3pf "-DFX_RV64 -DFX_FPU -DFX_OOO -DFX_CACHE -DFX_SMODE -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=262144 -DFX_NOPF"
B p_x1wb "$XS -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=262144"
B p_x1wt "$XS -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=262144 -DFX_WT -DFX_NOPF"
for b in p_f3wb p_f3wt p_f3pf p_x1wb p_x1wt; do
  build/vl/$b/sim +hex=build/vecbench.hex +max=50000000 > $O/vb_$b.log 2>&1
  build/vl/$b/sim +hex=build/coremark_rv64imac_i80.hex +max=200000000 > $O/cm_$b.log 2>&1
  log "$b: $(grep 'VB total' $O/vb_$b.log) | coremark $(grep -h 'Total ticks' $O/cm_$b.log) $(grep -c 'Correct operation validated' $O/cm_$b.log) | $(grep '^CACHE' $O/vb_$b.log | head -1)"; done
B p_socwt "-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE -DFX_WT -DFX_NOPF"
build/vl/p_socwt/sim +hex=build/soc_test64f.hex +max=60000000 > $O/socf3_wt.log 2>&1; log "socf3 write-through: $(grep -o 'SOC TESTS.*' $O/socf3_wt.log) $(grep -o 'POWEROFF.*' $O/socf3_wt.log)"
B p_lxwb "-DFX_RV64 -DFX_FPU -DFX_SMODE -DFX_OOO -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=16777216 -DFX_CACHE"
B p_lxwt "-DFX_RV64 -DFX_FPU -DFX_SMODE -DFX_OOO -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=16777216 -DFX_CACHE -DFX_WT -DFX_NOPF"
B p_lxx1 "$XS -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=16777216"
for b in p_lxwb p_lxwt p_lxx1; do stdbuf -oL timeout 9000 build/vl/$b/sim +hex=build/linux/boot.hex +max=2000000000 > $O/linux_$b.log 2>&1
  log "linux $b: $(grep -c PASS $O/linux_$b.log) PASS, $(grep POWEROFF $O/linux_$b.log) $(grep -c 'L1D ERROR' $O/linux_$b.log) L1D errors"; done

log "liveness (3-core builds) and in-order cached cores"
B p_stf3 "-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_RAM_WORDS=262144 -DNX=3 -DNP=0 -DNE=0"
B p_stx1 "-DFX_X1 -DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_RAM_WORDS=262144 -DNX=3 -DNP=0 -DNE=0"
B p_stpe "-DFX_RV64 -DFX_CACHE -DFX_RAM_WORDS=262144 -DNX=0 -DNP=3 -DNE=0"
for b in p_stf3 p_stx1 p_stpe; do
  timeout 900 build/vl/$b/sim +hex=build/starve_test.hex +max=600000 > $O/starve_$b.log 2>&1
  timeout 900 build/vl/$b/sim +hex=build/sbspin_test.hex +max=400000 > $O/sbspin_$b.log 2>&1
  log "$b: $(grep -o 'STARVE.*' $O/starve_$b.log || echo 'starve: deadlock') | $(grep -o 'SBSPIN.*' $O/sbspin_$b.log || echo 'sbspin: deadlock')"; done
B p_pc "-DFX_RV64 -DFX_CACHE -DFX_FPU -DFX_SMODE -DNX=0 -DNP=1 -DNE=0 -DFX_RAM_WORDS=262144"
B p_ec "-DFX_RV64 -DFX_CACHE -DFX_FPU -DFX_SMODE -DNX=0 -DNP=0 -DNE=1 -DFX_RAM_WORDS=262144"
for b in p_pc p_ec; do for s in isa64:int isafp:fp isapriv:priv isavm:vm; do I ${s%%:*} build/vl/$b/sim ${s##*:}_$b; done; done

log "planted faults: write-back L1 (whole F3 chip) and the NPU additions"
OUT=$O bash tools/l1wb_mutants.sh > /dev/null 2>&1; log "L1 mutants: $(grep -c 'caught=yes' $O/l1mut/summary.txt) caught / $(grep -vc 'clean\|DONE' $O/l1mut/summary.txt)"
OUT=$O bash tools/npx3_mutants.sh > /dev/null 2>&1; log "NPU mutants: $(grep -c 'caught=yes' $O/npx3mut/summary.txt) caught / $(grep -vc 'clean\|DONE' $O/npx3mut/summary.txt)"

log "M4 boot path (one big core per chip)"
bash tools/build_m4.sh h1 > /dev/null 2>&1; bash tools/build_m4.sh x1h1 > /dev/null 2>&1
for c in "f3:" "x1:--x1"; do n=${c%%:*}; a=${c#*:}
  bash tools/run_os.sh build/m4_selftest.elf $a --panel --out $O/m4_$n > $O/m4_$n.txt 2>&1
  python3 tools/m4_ref.py $O/m4_$n/frame.hex $O/m4_$n/panel.hex > $O/m4_$n.ref 2>&1; rm -f $O/m4_$n/*.hex
  log "M4 $n: $(grep -o 'M4 SELFTEST PASS\|M4 SELFTEST FAIL' $O/m4_$n.txt) / $(grep -c '0 differ' $O/m4_$n.ref)/2 frames pixel-exact"; done
log "STREAM 2 DONE"
wait
log "ALL DONE"
