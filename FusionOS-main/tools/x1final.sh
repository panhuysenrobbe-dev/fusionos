#!/bin/bash
# Final X1 checks after the NPU generation-3 change, USB4 / Thunderbolt 5 and the wireless hub (build/x1fin/).
cd "$(dirname "$0")/.."
O=${OUT:-build/x1fin}; mkdir -p $O; : > $O/progress.txt
X1="$(cat build/x1_defines.txt) -DFX_DXM2"
XS="-DFX_X1 -DFX_DXM2 -DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE"
log() { echo "[$(date +%H:%M:%S)] $*" | tee -a $O/progress.txt; }
B() { ./tools/vb.sh $1 "$2" > /dev/null || { log "BUILD FAILED $1"; exit 1; }; }
B f_npx  "$XS -DFX_RAM_WORDS=134217728 -DNX=1 -DNP=0 -DNE=0 -DPIM_SIM"
B f_u4   "$XS -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=8388608"
B f_chip "$X1 -DFX_FPU -DFX_SMODE -DPIM_SIM"
timeout 9000 build/vl/f_npx/sim +hex=build/gemv_g2.hex +npxhex=build/gemv/npx.hex +max=120000000 > $O/gemv.log 2>&1
GEMV_NEED_BIG=1 python3 tools/gemv_report.py $O/gemv.log build/gemv/expected.json $O/gemv.json gen3 > $O/gemv.txt 2>&1
log "gemv gen 3 (INT8, FP8, W4A8, 2:4 sparse, normal + PIM, big cases vs numpy): $(tail -1 $O/gemv.txt | grep -o 'ALL OK\|FAIL') ($(python3 -c "import json;d=json.load(open('$O/gemv.json'));c=d['checks'];print(sum(c.values()),'/',len(c))"))"
timeout 9000 build/vl/f_u4/sim +hex=build/usb4_test.hex +max=80000000 > $O/usb4.log 2>&1
python3 tools/usb4_check.py $O/usb4.log $O/usb4.json > $O/usb4.txt 2>&1; log "usb4 + radios: $(tail -1 $O/usb4.txt)"
build/vl/f_chip/sim +hex=build/soc_test_x1f.hex +max=80000000 > $O/soc.log 2>&1; log "socx1 (whole upgraded chip): $(grep 'SOC TESTS' $O/soc.log)"
build/vl/f_chip/sim +hex=build/pmu_test.hex +max=6000000 > $O/pmu.log 2>&1; log "pmu x1 chip: $(python3 tools/pmu_check.py $O/pmu.log | grep -o 'PASS$\|FAIL$')"
# planted faults in the sparse path (each must fail the quick generation-3 test)
for m in "sp_value_sign|\$signed({{60{vb[3]}}, vb[3:0]})|\$signed({60'd0, vb[3:0]})" \
         "sp_position|pb = bu[8 * (3 * (e / 2) + 2) + 4 * (e % 2) +: 4];|pb = bu[8 * (3 * (e / 2) + 2) +: 4];" \
         "sp_pim_xoff|dotb(a, w4s ? inr_ / 32 * 80 : w4 ? inr_ * 2 : inr_)|dotb(a, w4s ? inr_ / 32 * 64 : w4 ? inr_ * 2 : inr_)"; do
  IFS='|' read -r n a b <<< "$m"
  D=/tmp/fxsp_$n; rm -rf $D; mkdir -p $D; cp -r rtl sim $D/
  python3 -c "import sys;p,a,b=sys.argv[1:];s=open(p).read();assert s.count(a)==1,(a,s.count(a));open(p,'w').write(s.replace(a,b))" $D/rtl/fx_npx2.v "$a" "$b" || { log "fault $n: patch failed"; continue; }
  verilator --binary --timing -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN -O3 --x-assign fast --x-initial fast --top-module tb \
    $XS -DFX_RAM_WORDS=262144 -DNX=1 -DNP=0 -DNE=0 -DPIM_SIM -Mdir $D/v -o sim $D/sim/tb.v $D/rtl/*.v -j 2 > /dev/null 2>&1
  timeout 900 $D/v/sim +hex=build/gemv_g2q.hex +max=20000000 > $O/mut_$n.log 2>&1
  c=no; grep -q "GEMV TEST PASS" $O/mut_$n.log || c=yes; log "fault $n | caught=$c"; rm -rf $D; done
log "Icarus: generation-3 quick GEMV"
iverilog -g2012 $XS -DNX=0 -DNP=0 -DNE=1 -DFX_RAM_WORDS=262144 -DFX_NPX_MW=262144 -DPIM_SIM -o build/iv_x1fin.vvp sim/tb.v rtl/*.v 2>&1 | grep -i error
timeout 9000 vvp -n build/iv_x1fin.vvp +hex=build/gemv_g2q.hex +max=3000000 > $O/gemv_icarus.log 2>&1
python3 tools/gemv_report.py $O/gemv_icarus.log build/gemv/expected.json $O/gemv_icarus.json icarus > $O/gemv_icarus.txt 2>&1
log "gemv icarus (gen 3 quick): $(tail -1 $O/gemv_icarus.txt | grep -o 'ALL OK\|FAIL')"
log "done"
