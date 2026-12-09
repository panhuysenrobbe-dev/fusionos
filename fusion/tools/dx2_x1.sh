#!/bin/bash
# Phase 2: the same DEEPX-style NPU block on X1. Verilator regression of every X1 configuration + the NPU, M4 and
# display checks on X1, and the F3 -> X1 performance comparison.
cd "$(dirname "$0")/.."
O=${OUT:-build/dx2}; mkdir -p $O; : > $O/progress.txt
X1="$(cat build/x1_defines.txt)"
XS="-DFX_X1 -DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE"
log() { echo "[$(date +%H:%M:%S)] $*" | tee -a $O/progress.txt; }
B() { ./tools/vb.sh $1 "$2" > /dev/null || { log "BUILD FAILED $1"; exit 1; }; }
I() { ISA=build/$1 python3 tools/run_isa.py "$2" $3 $O/$3.json | head -1 | tee -a $O/progress.txt; }
gem() { timeout 6000 build/vl/$2/sim +hex=build/gemv_test.hex +npxhex=build/gemv/npx.hex +max=80000000 > $O/gemv_$1.log 2>&1
  GEMV_NEED_BIG=1 python3 tools/gemv_report.py $O/gemv_$1.log build/gemv/expected.json $O/gemv_$1.json "$1" > $O/gemv_$1.txt 2>&1
  log "gemv $1: $(tail -1 $O/gemv_$1.txt | grep -o 'ALL OK\|FAIL')"; }
log "builds"
B t_x1p   "-DFX_X1 -DFX_RV64 -DFX_CACHE -DFX_RAM_WORDS=262144 -DFX_OOO -DNX=1 -DNP=0 -DNE=0"
B t_x1ps  "$XS -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=262144"
B t_socx1 "$X1 -DFX_FPU -DFX_SMODE"
B npxx1   "$XS -DFX_RAM_WORDS=134217728 -DNX=1 -DNP=0 -DNE=0 -DPIM_SIM"
B npxx1np "$XS -DFX_RAM_WORDS=134217728 -DNX=1 -DNP=0 -DNE=0"
B npxx1pf "-DFX_X1 -DFX_RV64 -DFX_CACHE -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=134217728 -DNX=0 -DNP=1 -DNE=0 -DPIM_SIM"
B lxx1    "$XS -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=16777216"
log "official suites (X1)"
I isa64 build/vl/t_x1p/sim isa_x1p
for s in isa64:int isafp:fp isapriv:priv isaown:own isavm:vm; do I ${s%%:*} build/vl/t_x1ps/sim ${s##*:}_x1ps; done
log "benchmarks and system tests (X1)"
build/vl/t_x1p/sim +hex=build/coremark_rv64imac_i80.hex +max=200000000 > $O/cm_x1p.log 2>&1; log "cm_x1p: $(grep -h 'Total ticks' $O/cm_x1p.log) $(grep -c 'Correct operation validated' $O/cm_x1p.log)"
build/vl/t_socx1/sim +hex=build/soc_test_x1f.hex +max=80000000 > $O/socx1.log 2>&1; log "socx1: $(grep 'SOC TESTS' $O/socx1.log)"
build/vl/t_x1ps/sim +hex=build/vecbench.hex +max=50000000 > $O/vecbench_x1ps.log 2>&1; log "vecbench X1 Prime: $(grep 'VB total' $O/vecbench_x1ps.log)"
log "random differential (reference, F3 Super, X1 Prime)"
python3 tools/fpdiff.py ${FPDIFF_N:-1000} 4 build/vl/f_x64/sim build/vl/t_fo64/sim build/vl/t_x1ps/sim 2>&1 | tail -3 | tee $O/fpdiff.log | tee -a $O/progress.txt
python3 tools/fpdiff.py --vm ${FPDIFF_VM_N:-300} 5 build/vl/s_x64/sim build/vl/t_so64/sim build/vl/t_x1ps/sim 2>&1 | tail -3 | tee $O/fpdiff_vm.log | tee -a $O/progress.txt
python3 tools/vdiff.py ${VDIFF_N:-500} 11 build/vl/t_so64/sim build/vl/t_x1ps/sim 2>&1 | tail -4 | tee $O/vdiff.log | tee -a $O/progress.txt
log "NPU on X1"
gem x1prime_pim npxx1
gem x1prime_nopim npxx1np
gem x1perf_pim npxx1pf
OUT=$O NPXCFG="$XS -DFX_RAM_WORDS=262144 -DNX=1 -DNP=0 -DNE=0 -DPIM_SIM" bash tools/npx_mutants.sh > /dev/null 2>&1
log "npx mutants (X1 Prime): $(grep -c 'caught=yes' $O/npxmut/summary.txt)/$(grep -c 'caught=' $O/npxmut/summary.txt) caught; $(head -1 $O/npxmut/summary.txt)"
log "display and M4 boot path (X1)"
DS="-DFX_FB_DW=4096 -DFX_DISP_W=64 -DFX_DISP_H=48 -DFX_DISP_VT=50 -DFX_DISP_LCLK=128"
B dtx1 "$XS -DFX_RAM_WORDS=134217728 -DNX=1 -DNP=0 -DNE=0 $DS"
build/vl/dtx1/sim +hex=build/disp_test.hex +max=3000000 +frames > $O/dtx1.log 2>&1
log "display test X1 Prime: $(python3 tools/disp_check.py $O/dtx1.log | grep -o 'PASS$\|FAIL$')"
bash tools/build_m4.sh x1h1 > $O/build_m4.txt 2>&1
bash tools/run_os.sh build/m4_selftest.elf --x1 --panel --out $O/m4x1h1 > $O/m4x1h1.txt 2>&1
python3 tools/m4_ref.py $O/m4x1h1/frame.hex $O/m4x1h1/panel.hex > $O/m4x1h1_ref.txt 2>&1; rm -f $O/m4x1h1/*.hex
log "M4 X1 one Prime core: $(grep -o 'M4 SELFTEST PASS\|M4 SELFTEST FAIL' $O/m4x1h1.txt) / $(grep -c '0 differ' $O/m4x1h1_ref.txt)/2 frames pixel-exact"
log "Linux on an X1 Prime core"
stdbuf -oL build/vl/lxx1/sim +hex=build/linux/boot.hex +max=2000000000 > $O/linux_x1.log 2>&1; log "linux X1: $(grep -c PASS $O/linux_x1.log) PASS, $(grep POWEROFF $O/linux_x1.log)"
log "whole X1 chip (4 Prime + 6 Performance) GEMV"
B npxx1soc "$X1 -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=134217728 -DPIM_SIM"
gem x1chip_pim npxx1soc
log "done"
