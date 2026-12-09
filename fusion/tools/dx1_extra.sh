#!/bin/bash
# Phase 1 (DEEPX NPU on F3): everything besides tools/f4_regress.sh — GEMV runs, NPU faults, M4 boot path, display.
cd "$(dirname "$0")/.."
O=${OUT:-build/dx1}; mkdir -p $O; L=$O/extra.txt; : > $L
log() { echo "[$(date +%H:%M:%S)] $*" | tee -a $L; }
F3="-DFX_RV64 -DFX_CACHE -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=134217728"
gem() { # name sim-dir
  timeout 3000 build/vl/$2/sim +hex=build/gemv_test.hex +npxhex=build/gemv/npx.hex +max=60000000 > $O/gemv_$1.log 2>&1
  GEMV_NEED_BIG=1 python3 tools/gemv_report.py $O/gemv_$1.log build/gemv/expected.json $O/gemv_$1.json "$1" > $O/gemv_$1.txt 2>&1
  log "gemv $1: $(tail -1 $O/gemv_$1.txt | grep -o 'ALL OK\|FAIL')"; }
log "start"
./tools/vb.sh npx   "$F3 -DFX_OOO -DNX=1 -DNP=0 -DNE=0 -DPIM_SIM" > /dev/null; gem super_pim npx
./tools/vb.sh npxnp "$F3 -DFX_OOO -DNX=1 -DNP=0 -DNE=0" > /dev/null;            gem super_nopim npxnp
./tools/vb.sh npxp  "$F3 -DNX=0 -DNP=1 -DNE=0 -DPIM_SIM" > /dev/null;           gem perf_pim npxp
bash tools/npx_mutants.sh > /dev/null 2>&1; log "npx mutants: $(grep -c 'caught=yes' $O/npxmut/summary.txt)/$(grep -c 'caught=' $O/npxmut/summary.txt) caught; $(head -1 $O/npxmut/summary.txt)"
# display path (fabric changed): directed test on 3 core types + planted faults
DS="-DFX_FB_DW=4096 -DFX_DISP_W=64 -DFX_DISP_H=48 -DFX_DISP_VT=50 -DFX_DISP_LCLK=128"
for c in "dt:-DFX_OOO -DNX=1 -DNP=0 -DNE=0" "dt_p:-DNX=0 -DNP=1 -DNE=0" "dt_e:-DNX=0 -DNP=0 -DNE=1"; do n=${c%%:*}
  ./tools/vb.sh $n "$F3 ${c#*:} $DS" > /dev/null
  build/vl/$n/sim +hex=build/disp_test.hex +max=3000000 +frames > $O/$n.log 2>&1
  log "display test $n: $(python3 tools/disp_check.py $O/$n.log | grep -o 'PASS$\|FAIL$')"; done
sed -i "s|^O=build/m4r/mut|O=$O/mut|" tools/m4_mutants.sh
bash tools/m4_mutants.sh > /dev/null 2>&1; log "display mutants: $(grep -c 'caught=yes' $O/mut/summary.txt)/$(grep -c 'caught=' $O/mut/summary.txt) caught"
sed -i "s|^O=$O/mut|O=\${OUT:-build/m4r}/mut|" tools/m4_mutants.sh
# M4 boot path on F3 (one Super core with panel capture, then the whole chip)
bash tools/build_m4.sh both > $O/build_m4.txt 2>&1
bash tools/run_os.sh build/m4_selftest.elf --panel --out $O/m4h1 > $O/m4h1.txt 2>&1
python3 tools/m4_ref.py $O/m4h1/frame.hex $O/m4h1/panel.hex > $O/m4h1_ref.txt 2>&1
log "M4 F3 one core: $(grep -o 'M4 SELFTEST PASS\|M4 SELFTEST FAIL' $O/m4h1.txt) / $(grep -c '0 differ' $O/m4h1_ref.txt)/2 frames pixel-exact"
stdbuf -oL build/vl/m4/sim +hex=build/m4_selftest.hex +max=60000000 +fb=$O/m4full_frame.hex > $O/m4full.log 2>&1
python3 tools/m4_ref.py $O/m4full_frame.hex > $O/m4full_ref.txt 2>&1
log "M4 F3 whole chip: $(grep -o 'M4 SELFTEST PASS\|M4 SELFTEST FAIL' $O/m4full.log) / $(grep -c '0 differ' $O/m4full_ref.txt)/1 frame pixel-exact"
rm -f $O/m4h1/*.hex $O/m4full_frame.hex
# GEMV on the whole F3 chip (2 Super + 4 Perf + 4 Eff), PIM on
./tools/vb.sh npxsoc "-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=134217728 -DPIM_SIM" > /dev/null; gem f3chip_pim npxsoc
# second simulator: Icarus, small GEMV cases (normal + PIM) on an Efficiency core (Icarus runs ~600 clocks/s)
iverilog -g2012 -DFX_RV64 -DFX_FPU -DFX_SMODE -DNX=0 -DNP=0 -DNE=1 -DFX_RAM_WORDS=262144 -DPIM_SIM -o build/iv_npx.vvp sim/tb.v rtl/*.v
timeout 3000 vvp -n build/iv_npx.vvp +hex=build/gemv_quick.hex +max=3000000 > $O/gemv_icarus.log 2>&1
python3 tools/gemv_report.py $O/gemv_icarus.log build/gemv/expected.json $O/gemv_icarus.json icarus > $O/gemv_icarus.txt 2>&1
log "gemv icarus (quick cases): $(tail -1 $O/gemv_icarus.txt | grep -o 'ALL OK\|FAIL')"
iverilog -g2012 -DFX_RV64 -DFX_FPU -DFX_SMODE -DNX=0 -DNP=0 -DNE=1 -DFX_RAM_WORDS=262144 -o build/iv_dte.vvp sim/tb.v rtl/*.v
timeout 3000 vvp -n build/iv_dte.vvp +hex=build/disp_test.hex +max=3000000 +frames > $O/dt_icarus.log 2>&1
log "display test icarus: $(python3 tools/disp_check.py $O/dt_icarus.log | grep -o 'PASS$\|FAIL$')"
log "EXTRA DONE"
