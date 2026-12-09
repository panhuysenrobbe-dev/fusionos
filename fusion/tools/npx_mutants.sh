#!/bin/bash
# Planted faults in the DEEPX-style NPU subsystem (GEMV engine, LPDDR5X channel model, PIM, crossbar port).
# Each must be caught by gemv_test (small cases, normal + PIM) + tools/gemv_report.py, which checks results against
# the CPU's own GEMV, normal == PIM, analytic timing bounds, and the exact cycle counts of the reviewed design.
cd "$(dirname "$0")/.."
O=${OUT:-build/dx1}/npxmut; mkdir -p $O; [ -n "$ONLY" ] || rm -f $O/summary.txt
VFLAGS="--binary --timing -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN -O3 --x-assign fast --x-initial fast --top-module tb"
CFG=${NPXCFG:-"-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=262144 -DNX=1 -DNP=0 -DNE=0 -DPIM_SIM"}
runone() { D=$1; L=$2
  verilator $VFLAGS $CFG -Mdir $D/v -o sim $D/sim/tb.v $D/rtl/*.v -j 2 > /dev/null 2>&1
  timeout 900 $D/v/sim +hex=build/gemv_test.hex +max=20000000 > $L 2>&1; }
if [ ! -f $O/baseline.json ]; then                       # clean run of the same build: exact cycle baseline
  D=/tmp/fxnm_clean; rm -rf $D; mkdir -p $D; cp -r rtl sim $D/; runone $D $O/clean.log; rm -rf $D
  python3 -c "
import re,json; t=open('$O/clean.log').read()
json.dump({m[1]:int(m[2]) for m in re.finditer(r'GEMV name=(\S+) cycles=(\d+)',t)}, open('$O/baseline.json','w'), indent=1)"
  GEMV_BASELINE=$O/baseline.json python3 tools/gemv_report.py $O/clean.log build/gemv/expected.json $O/clean.json > $O/clean.txt 2>&1 \
    && echo "clean | ok" | tee $O/summary.txt || { echo "clean run FAILED"; cat $O/clean.txt; exit 1; }
fi
run() { n=$1; f=$2; a=$3; b=$4
  [ -n "$ONLY" ] && [ "$ONLY" != "$n" ] && return
  D=/tmp/fxnm_$n; rm -rf $D; mkdir -p $D; cp -r rtl sim $D/
  python3 - "$D/rtl/$f" "$a" "$b" <<'P'
import sys; p, a, b = sys.argv[1:]; s = open(p).read(); assert s.count(a) == 1, (a, s.count(a)); open(p, "w").write(s.replace(a, b))
P
  runone $D $O/$n.log
  GEMV_BASELINE=$O/baseline.json python3 tools/gemv_report.py $O/$n.log build/gemv/expected.json $O/$n.json > $O/$n.txt 2>&1
  r=$?; caught=no; [ $r -ne 0 ] && caught=yes
  why=$(python3 -c "import json;d=json.load(open('$O/$n.json'));print(','.join(k for k,v in d['checks'].items() if not v))" 2>/dev/null)
  echo "$n | failed checks: ${why:-none} | caught=$caught" | tee -a $O/summary.txt
  rm -rf $D; }
run mac_unsigned   fx_npx.v "s = s + \$signed(w[8*(z%8) +: 8]) * \$signed(xb[xoff + z]);" "s = s + \$signed({1'b0, w[8*(z%8) +: 8]}) * \$signed(xb[xoff + z]);"
run x_offset       fx_npx.v "acc[ri] = acc[ri] + dot32(pa[RL-1], rj * 32);" "acc[ri] = acc[ri] + dot32(pa[RL-1], rj * 32 + 1);"
run no_bias        fx_npx.v "x = acc[row] + (r_fl[10] ? bb[row] : 32'sd0);" "x = acc[row];"
run no_rounding    fx_npx.v "if (r_fl[4:0] != 0) x = (x + (32'sd1 <<< (r_fl[4:0] - 1))) >>> r_fl[4:0];" "if (r_fl[4:0] != 0) x = x >>> r_fl[4:0];"
run sat_wrong      fx_npx.v "sat8 = (x > 127) ? 8'd127 : (x < -128) ? 8'h80 : x[7:0];" "sat8 = x[7:0];"
run pim_segment    fx_npx.v "ch = grp * 16 + k; rowi = ch / ppr; seg = ch % ppr;" "ch = grp * 16 + k; rowi = ch / ppr; seg = 0;"
run pim_last_group fx_npx.v "if (grp == ngrp) begin ph = 5; oi = 0; end" "if (grp == ngrp - 1 && ngrp > 1) begin ph = 5; oi = 0; end"
run cpu_port_write fx_npx.v "if (xp_we) mem[xp_addr[3 +: MAW]] = xp_wdata;" "if (xp_we && !xp_addr[3]) mem[xp_addr[3 +: MAW]] = xp_wdata;"
run row_hit_any    fx_npx.v "hit = bopen[bk] && brow[bk] == rw;" "hit = bopen[bk];"
run no_refresh     fx_npx.v "if (!in_ref && now >= next_ref && !(ph == 4 && gwait)) begin" "if (1'b0) begin"
run no_prefetch    fx_npx.v "if (!actd && rv) begin" "if (1'b0) begin"
run no_tfaw        fx_npx.v "gend = mx + tRP + ((q - 1) / 4) * tFAW + tRCD + 64 * tCCD + RL + 2;" "gend = mx + tRP + tRCD + 64 * tCCD + RL + 2;"
run no_trcd        fx_npx.v "brdy[bk] = now + (bopen[bk] ? tRP : 0) + tRCD;" "brdy[bk] = now + (bopen[bk] ? tRP : 0);"
# FP8 E4M3
run fp8_exponent   fx_npx.v "({28'd0, 1'b1, v[2:0]} << (v[6:3] - 4'd1))" "({28'd0, 1'b1, v[2:0]} << v[6:3])"
run fp8_no_subnorm fx_npx.v "(v[6:3] == 4'd0) ? {29'd0, v[2:0]}" "(v[6:3] == 4'd0) ? 32'd0"
run fp8_no_nan     fx_npx.v "if (wb8[6:0] == 7'h7F || xb8[6:0] == 7'h7F) nan = 1'b1;" "nan = nan;"
run fp8_sign       fx_npx.v "dec8 = v[7] ? -\$signed(mag) : \$signed(mag);" "dec8 = \$signed(mag);"
run fp8_relu       fx_npx.v "fp8out = anan[row] ? 8'h7F : f8((r_fl[9] && acc[row] < 0) ? 64'sd0 : acc[row], r_fl[4:0]);" "fp8out = anan[row] ? 8'h7F : f8(acc[row], r_fl[4:0]);"
run fp32_truncate  fx_npx.v "half = 64'd1 << (p - 24);
                    if (rem > half || (rem == half && m[0])) m = m + 1;" "half = 64'd1 << (p - 24);"
run fp8_subnorm_out fx_npx.v "mag = m[6:0];" "mag = 7'd0;"
