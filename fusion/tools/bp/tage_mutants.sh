#!/bin/bash
# Planted faults in the new branch predictor. A predictor can only cost speed, never correctness:
# every mutant must still pass CoreMark's self-check, and each one shows up as extra mispredictions.
cd "$(dirname "$0")/../.."
O=build/f4/mut; mkdir -p $O
run() { n=$1; f=$2; a=$3; b=$4
  D=/tmp/fxmut_$n; rm -rf $D; mkdir -p $D; cp -r rtl sim $D/
  python3 - "$D/rtl/$f" "$a" "$b" <<'P'
import sys; p, a, b = sys.argv[1:]; s = open(p).read(); assert s.count(a) == 1, (p, a, s.count(a)); open(p, "w").write(s.replace(a, b))
P
  verilator --binary --timing -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN -O3 --x-assign fast --x-initial fast \
    -DFX_RV64 -DFX_OOO -DNX=1 -DNP=0 -DNE=0 --top-module tb -Mdir $D/vl -o sim $D/sim/tb.v $D/rtl/*.v -j 2 > /dev/null 2>&1
  $D/vl/sim +hex=build/coremark_rv64imac_i80.hex +max=200000000 > $O/$n.log 2>&1
  echo "$n: $(grep -h 'Total ticks' $O/$n.log | tr -s ' ') $(grep -ho 'mispredicts=[0-9]*' $O/$n.log | head -1) valid=$(grep -c 'Correct operation validated' $O/$n.log)" | tee -a $O/summary.txt
  rm -rf $D; }
rm -f $O/summary.txt
run no_training  fx_ooo.v  ".u_v(tq_cnt != 0)" ".u_v(1'b0)"
run no_recovery  fx_ooo.v  "ghr <= er_ghr; ras_top <= er_ras;" "ras_top <= er_ras;"
run no_itc       fx_ooo.v  "else if (BPRED && jalr_x && itc_v[px[6:1]])" "else if (1'b0 && jalr_x && itc_v[px[6:1]])"
run slot_hist    fx_ooo.v  ".l_h({hv2, hv1, hv0})" ".l_h({hv0, hv0, hv0})"
run no_usealt    fx_tage.v "pred[q] = (wk[q] && pu0[q] && !use_alt[3]) ? altp[q] : provp[q];" "pred[q] = provp[q];"
run no_alloc     fx_tage.v "wire do_alloc = u_v && mis && (!hit || P < NT - 1);" "wire do_alloc = 1'b0;"
