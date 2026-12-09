#!/bin/bash
# Liveness fixes in both chips (store-buffer aging in fx_ooo, fill-cancel bypass in fx_l1d): full regression of every
# out-of-order build (tools/f4_regress.sh), the in-order cached cores, both whole chips, and before/after numbers
# against build/t3 (the regression just before the fix). Results: build/fix/.
cd "$(dirname "$0")/.."
O=build/fix; mkdir -p $O; : > $O/extra.txt
log() { echo "[$(date +%H:%M:%S)] $*" | tee -a $O/extra.txt; }
B() { ./tools/vb.sh $1 "$2" > /dev/null || { log "BUILD FAILED $1"; exit 1; }; }
I() { ISA=build/$1 python3 tools/run_isa.py "$2" $3 $O/$3.json | head -1 | tee -a $O/extra.txt; }
X1="$(cat build/x1_defines.txt)"
log "liveness tests, 3-core builds"
B x_stf3 "-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_RAM_WORDS=262144 -DNX=3 -DNP=0 -DNE=0"
B x_stx1 "-DFX_X1 -DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_RAM_WORDS=262144 -DNX=3 -DNP=0 -DNE=0"
B x_stpe "-DFX_RV64 -DFX_CACHE -DFX_RAM_WORDS=262144 -DNX=0 -DNP=3 -DNE=0"
for b in x_stf3 x_stx1 x_stpe; do
  timeout 900 build/vl/$b/sim +hex=build/starve_test.hex +max=600000 > $O/starve_$b.log 2>&1
  timeout 900 build/vl/$b/sim +hex=build/sbspin_test.hex +max=400000 > $O/sbspin_$b.log 2>&1
  log "$b: $(grep -o 'STARVE.*' $O/starve_$b.log || echo 'starve: deadlock') | $(grep -o 'SBSPIN.*' $O/sbspin_$b.log || echo 'sbspin: deadlock')"; done
log "in-order cached cores (they use the same L1 data cache)"
B x_pc "-DFX_RV64 -DFX_CACHE -DFX_FPU -DFX_SMODE -DNX=0 -DNP=1 -DNE=0 -DFX_RAM_WORDS=262144"
B x_ec "-DFX_RV64 -DFX_CACHE -DFX_FPU -DFX_SMODE -DNX=0 -DNP=0 -DNE=1 -DFX_RAM_WORDS=262144"
for b in x_pc x_ec; do for s in isa64:int isafp:fp isapriv:priv isavm:vm; do I ${s%%:*} build/vl/$b/sim ${s##*:}_$b; done; done
log "whole chips: PMU (with the WFI-traffic check), hinge, NPU"
B x_chf3 "-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=134217728 -DPIM_SIM"
B x_chx1 "$X1 -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=134217728 -DPIM_SIM"
for c in f3:x_chf3 x1:x_chx1; do n=${c%%:*}; b=${c#*:}
  build/vl/$b/sim +hex=build/pmu_test.hex +max=6000000 > $O/pmu_$n.log 2>&1; log "pmu $n: $(python3 tools/pmu_check.py $O/pmu_$n.log | sed 's/.*clock edges/clock edges/')"
  build/vl/$b/sim +hex=build/hinge_test.hex +max=20000000 +i2c > $O/hinge_$n.log 2>&1; log "hinge $n: $(python3 tools/hinge_check.py $O/hinge_$n.log | grep -o 'PASS$\|FAIL$')"; done
timeout 9000 build/vl/x_chf3/sim +hex=build/gemv_test.hex +npxhex=build/gemv/npx.hex +max=80000000 > $O/gemv_f3.log 2>&1
GEMV_NEED_BIG=1 python3 tools/gemv_report.py $O/gemv_f3.log build/gemv/expected.json $O/gemv_f3.json f3 > $O/gemv_f3.txt 2>&1
log "gemv F3 chip: $(tail -1 $O/gemv_f3.txt | grep -o 'ALL OK\|FAIL')"
timeout 9000 build/vl/x_chx1/sim +hex=build/gemv_g2.hex +npxhex=build/gemv/npx.hex +max=120000000 > $O/gemv_x1.log 2>&1
GEMV_NEED_BIG=1 python3 tools/gemv_report.py $O/gemv_x1.log build/gemv/expected.json $O/gemv_x1.json x1 > $O/gemv_x1.txt 2>&1
log "gemv X1 chip (gen 3): $(tail -1 $O/gemv_x1.txt | grep -o 'ALL OK\|FAIL')"
log "M4 boot path, one big core"
bash tools/build_m4.sh h1 > /dev/null 2>&1; bash tools/build_m4.sh x1h1 > /dev/null 2>&1
for c in "f3:" "x1:--x1"; do n=${c%%:*}; a=${c#*:}
  bash tools/run_os.sh build/m4_selftest.elf $a --panel --out $O/m4_$n > $O/m4_$n.txt 2>&1
  python3 tools/m4_ref.py $O/m4_$n/frame.hex $O/m4_$n/panel.hex > $O/m4_$n.ref 2>&1; rm -f $O/m4_$n/*.hex
  log "M4 $n: $(grep -o 'M4 SELFTEST PASS\|M4 SELFTEST FAIL' $O/m4_$n.txt) / $(grep -c '0 differ' $O/m4_$n.ref)/2 frames pixel-exact"; done
log "USB4 + radios (X1)"
B x_u4 "-DFX_X1 -DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=8388608"
timeout 9000 build/vl/x_u4/sim +hex=build/usb4_test.hex +max=80000000 > $O/usb4.log 2>&1
python3 tools/usb4_check.py $O/usb4.log $O/usb4.json > $O/usb4.txt 2>&1; log "usb4 + radios: $(tail -1 $O/usb4.txt)"
log "full out-of-order regression"
OUT=$O bash tools/f4_regress.sh > /dev/null 2>&1
log "EXTRA DONE"
