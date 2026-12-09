#!/bin/bash
# Planted faults in the X1's second-generation NPU (rtl/fx_npx2.v: 8 channels, W4A8, LPDDR5X-PIM). Each must be caught
# by the quick gemv test on generation 2 (build/gemv_g2q.hex: INT8, FP8 with a NaN, W4A8 with bias, PIM with any
# layout, normal + PIM; the CPU checks every result) + tools/gemv_report.py (normal == PIM, generation-2 timing
# bounds, exact cycle counts of the reviewed design).
cd "$(dirname "$0")/.."
O=${OUT:-build/x1up}/npx2mut; mkdir -p $O; [ -n "$ONLY" ] || rm -f $O/summary.txt
VFLAGS="--binary --timing -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN -O3 --x-assign fast --x-initial fast --top-module tb"
CFG="-DFX_X1 -DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=262144 -DNX=1 -DNP=0 -DNE=0 -DPIM_SIM -DFX_DXM2"
runone() { D=$1; L=$2
  verilator $VFLAGS $CFG -Mdir $D/v -o sim $D/sim/tb.v $D/rtl/*.v -j 2 > /dev/null 2>&1
  timeout 900 $D/v/sim +hex=build/gemv_g2q.hex +max=20000000 > $L 2>&1; }
if [ ! -f $O/baseline.json ]; then
  D=/tmp/fxn2_clean; rm -rf $D; mkdir -p $D; cp -r rtl sim $D/; runone $D $O/clean.log; rm -rf $D
  python3 -c "
import re,json; t=open('$O/clean.log').read()
json.dump({m[1]:int(m[2]) for m in re.finditer(r'GEMV name=(\S+) cycles=(\d+)',t)}, open('$O/baseline.json','w'), indent=1)"
  GEMV_BASELINE=$O/baseline.json python3 tools/gemv_report.py $O/clean.log build/gemv/expected.json $O/clean.json > $O/clean.txt 2>&1 \
    && echo "clean | ok" | tee $O/summary.txt || { echo "clean run FAILED"; cat $O/clean.txt; exit 1; }
fi
run() { n=$1; f=$2; a=$3; b=$4
  [ -n "$ONLY" ] && [ "$ONLY" != "$n" ] && return
  D=/tmp/fxn2_$n; rm -rf $D; mkdir -p $D; cp -r rtl sim $D/
  python3 - "$D/rtl/$f" "$a" "$b" <<'P'
import sys; p, a, b = sys.argv[1:]; s = open(p).read(); assert s.count(a) == 1, (a, s.count(a)); open(p, "w").write(s.replace(a, b))
P
  runone $D $O/$n.log
  GEMV_BASELINE=$O/baseline.json python3 tools/gemv_report.py $O/$n.log build/gemv/expected.json $O/$n.json > $O/$n.txt 2>&1
  r=$?; caught=no; [ $r -ne 0 ] && caught=yes
  why=$(python3 -c "import json;d=json.load(open('$O/$n.json'));print(','.join(k for k,v in d['checks'].items() if not v))" 2>/dev/null)
  echo "$n | failed checks: ${why:-none} | caught=$caught" | tee -a $O/summary.txt
  rm -rf $D; }
run w4_nibble_order fx_npx2.v "nib = e[0] ? wb8[7:4] : wb8[3:0];" "nib = e[0] ? wb8[3:0] : wb8[7:4];"
run w4_unsigned     fx_npx2.v "\$signed({{60{nib[3]}}, nib})" "\$signed({60'd0, nib})"
run w4_x_offset     fx_npx2.v "dres = dotb(pa[s], pj[s] * (w4 ? 64 : 32));" "dres = dotb(pa[s], pj[s] * 32);"
run w4_n_check      fx_npx2.v "(w4 ? r_n[5:0] != 0 : r_n[4:0] != 0)" "r_n[4:0] != 0"
run pim_w4_x_offset fx_npx2.v "dres = dotb(a, w4 ? inr_ * 2 : inr_);" "dres = dotb(a, inr_);"
run pim_row_stride  fx_npx2.v "rowi = off / r_ws; inr_ = off % r_ws;" "rowi = off / r_ws; inr_ = off % rowb;"
run pim_last_pages  fx_npx2.v "if (gbc[c] == nx && gpg[c] >= npg && !gw[c]) cnt = cnt + 1;" "if (gbc[c] == nx && gpg[c] + 1 >= npg && !gw[c]) cnt = cnt + 1;"
run pim_nan_drop    fx_npx2.v "                                                    if (dres[64]) anan[rowi] = 1'b1;
                                                    c_pbytes" "                                                    c_pbytes"
run no_backpressure fx_npx2.v "if (qn[c] < QD) begin" "if (1'b1) begin"
run y_order         fx_npx2.v "v[32*e +: 32] = r_fl[11] ? fp32out(o * 8 + e) : post(o * 8 + e);" "v[32*e +: 32] = r_fl[11] ? fp32out(o * 8 + e) : post(o * 8 + (7 - e));"
run channel_map     fx_npx2.v "c = (a >> 5) & (NCH - 1);" "c = (a >> 6) & (NCH - 1);"
run no_rate_limit   fx_npx2.v "if (hit && now >= brdy[bi] && cred[ch] >= CCOST) begin" "if (hit && now >= brdy[bi]) begin"
run no_refresh      fx_npx2.v "if (!inr[c] && now >= nref[c] && !gw[c]) begin" "if (1'b0) begin"
run pim_no_tfaw     fx_npx2.v "gend[c] = mx + tRP + ((qq - 1) / 4) * tFAW + tRCD + PIMC + RL + 2 + ob;" "gend[c] = mx + tRP + tRCD + PIMC + RL + 2 + ob;"
