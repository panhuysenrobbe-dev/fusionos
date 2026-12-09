#!/bin/bash
# F4 big cores: full regression of every out-of-order configuration (OUT=build/f4 for step 1, build/f4b for step 2).
# Results go to build/f4/. The F3 numbers (4K gshare) stay in build/ as the baseline; -DFX_GSHARE rebuilds them.
cd "$(dirname "$0")/.."
O=${OUT:-build/f4}; mkdir -p $O
X1="$(cat build/x1_defines.txt)"
log() { echo "[$(date +%H:%M:%S)] $*" | tee -a $O/progress.txt; }
B() { ./tools/vb.sh $1 "$2" > /dev/null || { log "BUILD FAILED $1"; exit 1; }; }
log "builds"
B t_o1    "-DFX_OOO -DNX=1 -DNP=0 -DNE=0"
B t_co1   "-DFX_CACHE -DFX_OOO -DNX=1 -DNP=0 -DNE=0"
B t_o64   "-DFX_RV64 -DFX_OOO -DNX=1 -DNP=0 -DNE=0"
B t_co64  "-DFX_CACHE -DFX_RV64 -DFX_OOO -DNX=1 -DNP=0 -DNE=0"
B t_fo64  "-DFX_RV64 -DFX_FPU -DFX_OOO -DNX=1 -DNP=0 -DNE=0"
B t_so64  "-DFX_RV64 -DFX_FPU -DFX_OOO -DFX_SMODE -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=262144"
B t_x1p   "-DFX_X1 -DFX_RV64 -DFX_CACHE -DFX_RAM_WORDS=262144 -DFX_OOO -DNX=1 -DNP=0 -DNE=0"
B t_x1ps  "-DFX_X1 -DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=262144"
B t_soc32 "-DFX_OOO -DFX_CACHE -DNX=2 -DNP=4 -DNE=4"
B t_socf3 "-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE"
B t_socx1 "$X1 -DFX_FPU -DFX_SMODE"
B lxo64   "-DFX_RV64 -DFX_FPU -DFX_SMODE -DFX_OOO -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=16777216"
iverilog -g2012 -DFX_OOO -DNX=1 -DNP=0 -DNE=0 -o build/iv_t_o1.vvp sim/tb.v rtl/*.v 2>&1 | grep -i error
iverilog -g2012 -DFX_RV64 -DFX_FPU -DFX_OOO -DFX_SMODE -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=262144 -o build/iv_t_so64.vvp sim/tb.v rtl/*.v 2>&1 | grep -i error
log "official suites"
I() { ISA=build/$1 python3 tools/run_isa.py "$2" $3 $O/$3.json | head -1 | tee -a $O/progress.txt; }
I isa   build/vl/t_o1/sim   isa_o1
I isa   build/vl/t_co1/sim  isa_co1
I isa64 build/vl/t_o64/sim  isa_o64
I isa64 build/vl/t_co64/sim isa_co64
I isafp build/vl/t_fo64/sim fp_o64
I isa64 build/vl/t_x1p/sim  isa_x1p
for s in isa64:int isafp:fp isapriv:priv isaown:own isavm:vm; do
  I ${s%%:*} build/vl/t_so64/sim ${s##*:}_so64
  I ${s%%:*} build/vl/t_x1ps/sim ${s##*:}_x1ps
done
log "benchmarks"
C() { build/vl/$1/sim +hex=build/$2.hex +max=200000000 > $O/$3.log 2>&1; log "$3: $(grep -h 'Total ticks' $O/$3.log) $(grep -ho 'mispredicts=[0-9]*' $O/$3.log | head -1) $(grep -c 'Correct operation validated' $O/$3.log)"; }
C t_o1  coremark_rv32ima_i80  cm_o1_ima
C t_o1  coremark_rv32imac_i80 cm_o1_imac
C t_o64 coremark_rv64imac_i80 cm_o64
C t_co1 coremark_rv32ima_i80  cm_co1
C t_x1p coremark_rv64imac_i80 cm_x1p
for v in soft hard; do build/vl/t_fo64/sim +hex=build/fpbench_$v.hex +max=300000000 > $O/fpb_$v.log; done
log "fpbench: $(grep total $O/fpb_hard.log)"
log "system tests"
build/vl/t_soc32/sim +hex=build/soc_test.hex +max=60000000 > $O/soc32.log 2>&1;  log "soc32: $(grep 'SOC TESTS' $O/soc32.log)"
build/vl/t_socf3/sim +hex=build/soc_test64f.hex +max=60000000 > $O/socf3.log 2>&1; log "socf3: $(grep 'SOC TESTS' $O/socf3.log)"
build/vl/t_socx1/sim +hex=build/soc_test_x1f.hex +max=80000000 > $O/socx1.log 2>&1; log "socx1: $(grep 'SOC TESTS' $O/socx1.log)"
log "random differential"
python3 tools/fpdiff.py ${FPDIFF_N:-1000} 4 build/vl/f_x64/sim build/vl/t_fo64/sim build/vl/t_x1ps/sim 2>&1 | tail -3 | tee $O/fpdiff.log | tee -a $O/progress.txt
python3 tools/fpdiff.py --vm ${FPDIFF_VM_N:-300} 5 build/vl/s_x64/sim build/vl/t_so64/sim build/vl/t_x1ps/sim 2>&1 | tail -3 | tee $O/fpdiff_vm.log | tee -a $O/progress.txt
log "vector unit"
build/vl/t_so64/sim +hex=build/vecbench.hex +max=50000000 > $O/vecbench_so64.log 2>&1; log "vecbench F3 Super: $(grep 'VB total' $O/vecbench_so64.log)"
build/vl/t_x1ps/sim +hex=build/vecbench.hex +max=50000000 > $O/vecbench_x1ps.log 2>&1; log "vecbench X1 Prime: $(grep 'VB total' $O/vecbench_x1ps.log)"
python3 tools/vdiff.py ${VDIFF_N:-500} 11 build/vl/t_so64/sim build/vl/t_x1ps/sim 2>&1 | tail -4 | tee $O/vdiff.log | tee -a $O/progress.txt
log "Linux"
stdbuf -oL build/vl/lxo64/sim +hex=build/linux/boot.hex +max=2000000000 > $O/linux_ooo.log 2>&1; log "linux: $(grep -c PASS $O/linux_ooo.log) PASS, $(grep POWEROFF $O/linux_ooo.log)"
log "Icarus"
I isa     "vvp -n build/iv_t_o1.vvp"   iv_isa_o1
for s in isa64:int isafp:fp isapriv:priv isaown:own isavm:vm; do I ${s%%:*} "vvp -n build/iv_t_so64.vvp" iv_${s##*:}_so64; done
log "done"
