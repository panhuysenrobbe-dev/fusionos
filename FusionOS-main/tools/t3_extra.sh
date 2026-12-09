#!/bin/bash
# Phone upgrades (FP8 NPU, hinge sensor, PMU) on F3 and X1: everything besides tools/f4_regress.sh.
cd "$(dirname "$0")/.."
O=${OUT:-build/t3}; mkdir -p $O; L=$O/extra.txt; : > $L
log() { echo "[$(date +%H:%M:%S)] $*" | tee -a $L; }
B() { ./tools/vb.sh $1 "$2" > /dev/null || log "BUILD FAILED $1"; }
F3="-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE"
X1D="$(cat build/x1_defines.txt | sed 's/-DFX_RAM_WORDS=[0-9]*//')"
XS="-DFX_X1 -DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE"
BIG="-DFX_RAM_WORDS=134217728"
gem() { timeout ${3:-7000} build/vl/$2/sim +hex=build/gemv_test.hex +npxhex=build/gemv/npx.hex +max=80000000 > $O/gemv_$1.log 2>&1
  GEMV_NEED_BIG=1 python3 tools/gemv_report.py $O/gemv_$1.log build/gemv/expected.json $O/gemv_$1.json "$1" > $O/gemv_$1.txt 2>&1
  log "gemv $1: $(tail -1 $O/gemv_$1.txt | grep -o 'ALL OK\|FAIL') ($(python3 -c "import json;d=json.load(open('$O/gemv_$1.json'));print(sum(d['checks'].values()),'/',len(d['checks']))" 2>/dev/null))"; }
pmu() { timeout 3000 build/vl/$2/sim +hex=build/pmu_test.hex +max=6000000 > $O/pmu_$1.log 2>&1
  python3 tools/pmu_check.py $O/pmu_$1.log > $O/pmu_$1.txt 2>&1; log "pmu $1: $(cat $O/pmu_$1.txt)"; }
hinge() { timeout 7000 build/vl/$2/sim +hex=build/hinge_test.hex +max=20000000 +i2c > $O/hinge_$1.log 2>&1
  python3 tools/hinge_check.py $O/hinge_$1.log > $O/hinge_$1.txt 2>&1; log "hinge $1: $(head -1 $O/hinge_$1.txt)"; }
log "start"
# ---------------- F3
B npx      "$F3 $BIG -DNX=1 -DNP=0 -DNE=0 -DPIM_SIM";            gem f3_super_pim npx
B npxnp    "$F3 $BIG -DNX=1 -DNP=0 -DNE=0";                      gem f3_super_nopim npxnp
B npxp     "-DFX_RV64 -DFX_CACHE -DFX_FPU -DFX_SMODE $BIG -DNX=0 -DNP=1 -DNE=0 -DPIM_SIM"; gem f3_perf_pim npxp
B chipf3   "$F3 $BIG -DPIM_SIM"
pmu f3_chip chipf3; hinge f3_chip chipf3; gem f3_chip_pim chipf3
# ---------------- X1
B npxx1    "$XS $BIG -DNX=1 -DNP=0 -DNE=0 -DPIM_SIM";            gem x1_prime_pim npxx1
B npxx1pf  "-DFX_X1 -DFX_RV64 -DFX_CACHE -DFX_FPU -DFX_SMODE $BIG -DNX=0 -DNP=1 -DNE=0 -DPIM_SIM"; gem x1_perf_pim npxx1pf
B chipx1   "$X1D -DFX_FPU -DFX_SMODE $BIG -DPIM_SIM"
pmu x1_chip chipx1; hinge x1_chip chipx1; gem x1_chip_pim chipx1 12000
# ---------------- planted faults
OUT=$O bash tools/npx_mutants.sh > /dev/null 2>&1
log "npx mutants (INT8 + FP8): $(grep -c 'caught=yes' $O/npxmut/summary.txt)/$(grep -c 'caught=' $O/npxmut/summary.txt) caught; $(head -1 $O/npxmut/summary.txt)"
OUT=$O bash tools/t3_mutants.sh > /dev/null 2>&1
log "hinge + PMU mutants: $(grep -c 'caught=yes' $O/mut/summary.txt)/$(grep -c 'caught=' $O/mut/summary.txt) caught"
# ---------------- display path and M4 boot path, both chips
DS="-DFX_FB_DW=4096 -DFX_DISP_W=64 -DFX_DISP_H=48 -DFX_DISP_VT=50 -DFX_DISP_LCLK=128"
for c in "dt:$F3 -DNX=1 -DNP=0 -DNE=0" "dt_p:-DFX_RV64 -DFX_CACHE -DFX_FPU -DFX_SMODE -DNX=0 -DNP=1 -DNE=0" \
         "dt_e:-DFX_RV64 -DFX_CACHE -DFX_FPU -DFX_SMODE -DNX=0 -DNP=0 -DNE=1" "dtx1:$XS -DNX=1 -DNP=0 -DNE=0"; do n=${c%%:*}
  B $n "${c#*:} $BIG $DS"
  build/vl/$n/sim +hex=build/disp_test.hex +max=3000000 +frames > $O/$n.log 2>&1
  log "display test $n: $(python3 tools/disp_check.py $O/$n.log | grep -o 'PASS$\|FAIL$')"; done
sed -i "s|^O=build/m4r/mut|O=\${OUT:-build/m4r}/mut|" tools/m4_mutants.sh
OUT=$O/dm bash tools/m4_mutants.sh > /dev/null 2>&1; log "display mutants: $(grep -c 'caught=yes' $O/dm/mut/summary.txt)/$(grep -c 'caught=' $O/dm/mut/summary.txt) caught"
bash tools/build_m4.sh h1 > /dev/null 2>&1; bash tools/build_m4.sh x1h1 > /dev/null 2>&1
for c in "f3:" "x1:--x1"; do n=${c%%:*}; a=${c#*:}
  bash tools/run_os.sh build/m4_selftest.elf $a --panel --out $O/m4_$n > $O/m4_$n.txt 2>&1
  python3 tools/m4_ref.py $O/m4_$n/frame.hex $O/m4_$n/panel.hex > $O/m4_$n.ref 2>&1; rm -f $O/m4_$n/*.hex
  log "M4 $n one big core: $(grep -o 'M4 SELFTEST PASS\|M4 SELFTEST FAIL' $O/m4_$n.txt) / $(grep -c '0 differ' $O/m4_$n.ref)/2 frames pixel-exact"; done
B lxx1 "$XS -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=16777216"
stdbuf -oL build/vl/lxx1/sim +hex=build/linux/boot.hex +max=2000000000 > $O/linux_x1.log 2>&1; log "linux X1: $(grep -c PASS $O/linux_x1.log) PASS, $(grep POWEROFF $O/linux_x1.log)"
# ---------------- second simulator (Icarus)
iverilog -g2012 -DFX_RV64 -DFX_FPU -DFX_SMODE -DNX=0 -DNP=0 -DNE=1 -DFX_RAM_WORDS=262144 -DPIM_SIM -o build/iv_e1.vvp sim/tb.v rtl/*.v
iverilog -g2012 -DFX_RV64 -DFX_FPU -DFX_SMODE -DNX=0 -DNP=1 -DNE=2 -DFX_RAM_WORDS=262144 -o build/iv_pmu.vvp sim/tb.v rtl/*.v
timeout 7000 vvp -n build/iv_e1.vvp +hex=build/gemv_quick.hex +max=3000000 > $O/gemv_icarus.log 2>&1
python3 tools/gemv_report.py $O/gemv_icarus.log build/gemv/expected.json $O/gemv_icarus.json icarus > $O/gemv_icarus.txt 2>&1
log "gemv icarus (quick, INT8 + FP8): $(tail -1 $O/gemv_icarus.txt | grep -o 'ALL OK\|FAIL')"
timeout 7000 vvp -n build/iv_pmu.vvp +hex=build/pmu_test.hex +max=3000000 > $O/pmu_icarus.log 2>&1
python3 tools/pmu_check.py $O/pmu_icarus.log > $O/pmu_icarus.txt 2>&1; log "pmu icarus (3 cores): $(cat $O/pmu_icarus.txt | grep -o 'PASS$\|FAIL$')"
timeout 9000 vvp -n build/iv_e1.vvp +hex=build/hinge_quick.hex +max=10000000 +i2c > $O/hinge_icarus.log 2>&1
log "hinge icarus (quick): $(python3 tools/hinge_check.py $O/hinge_icarus.log | head -1)"
timeout 7000 vvp -n build/iv_e1.vvp +hex=build/disp_test.hex +max=3000000 +frames > $O/dt_icarus.log 2>&1
log "display test icarus: $(python3 tools/disp_check.py $O/dt_icarus.log | grep -o 'PASS$\|FAIL$')"
log "EXTRA DONE"
