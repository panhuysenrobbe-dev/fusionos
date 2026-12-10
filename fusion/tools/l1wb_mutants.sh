#!/bin/bash
# Planted faults in the write-back L1 data cache, the instruction caches' dirty-line wait and the prefetcher
# (2026-12-01). Each must be caught on the whole F3 chip (10 cores) by soc_test64f (36 multi-core system tests,
# CPU-checked) or smc_test (code written through the data cache reaching the instruction cache, one core and
# cross-core; dirty data read by another core), or by the L1D's own dirty-line-invalidated assertion, or hang.
cd "$(dirname "$0")/.."
O=${OUT:-build/pw2}/l1mut; mkdir -p $O; [ -n "$ONLY" ] || : > $O/summary.txt
VFLAGS="--binary --timing -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN -O3 --x-assign fast --x-initial fast --top-module tb"
CFG="-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE"
run() { n=$1; f=$2; a=$3; b=$4
  [ -n "$ONLY" ] && [ "$ONLY" != "$n" ] && return
  D=/tmp/fxl1_$n; rm -rf $D; mkdir -p $D; cp -r rtl sim $D/
  if [ "$n" != "clean" ]; then
    python3 - "$D/rtl/$f" "$a" "$b" <<'P'
import sys; p, a, b = sys.argv[1:]; s = open(p).read(); assert s.count(a) == 1, (a, s.count(a)); open(p, "w").write(s.replace(a, b))
P
    [ $? -ne 0 ] && { echo "$n | PATCH FAILED" | tee -a $O/summary.txt; rm -rf $D; return; }
  fi
  verilator $VFLAGS $CFG -Mdir $D/v -o sim $D/sim/tb.v $D/rtl/*.v -j 2 > /dev/null 2>&1
  timeout 1500 $D/v/sim +hex=build/soc_test64f.hex +max=60000000 > $O/$n.soc 2>&1
  timeout 600 $D/v/sim +hex=build/smc_test.hex +max=5000000 > $O/$n.smc 2>&1
  s1=$(grep -o 'SOC TESTS: PASS [0-9]* FAIL [0-9]*' $O/$n.soc || echo "soc: no result"); s2=$(grep -o 'SMC TEST [A-Z]*' $O/$n.smc || echo "smc: no result")
  e=$(cat $O/$n.soc $O/$n.smc | grep -c 'L1D ERROR')
  ok=no; echo "$s1" | grep -q "PASS 36 FAIL 0" && echo "$s2" | grep -q PASS && [ "$e" = 0 ] && ok=yes
  caught=yes; [ $ok = yes ] && caught=no; [ "$n" = clean ] && caught="(clean: all pass = $ok)"
  echo "$n | $s1 | $s2 | dirty-invalidated asserts: $e | caught=$caught" | tee -a $O/summary.txt
  rm -rf $D; }
run clean x x x
run no_probe        fx_l1d.v "dq[j] = vld[qx] && dty[qx] && tg[qx] == q_addr[32*j+31 -: TB];" "dq[j] = 1'b0;"
run no_ifetch_probe fx_l1d.v "di[j] = vld[qx] && dty[qx] && tg[qx] == qi_line[27*j+26 -: TB];" "di[j] = 1'b0;"
run l1i_no_wait     fx_l1i.v "if (!blk) begin st <= S_FILL; fk <= 2'd0; end" "begin st <= S_FILL; fk <= 2'd0; end"
run wb_wrong_word   fx_l1d.v "m_wdata = dat[{fe_idx, fe_k}];" "m_wdata = dat[{fe_idx, 2'd0}];"
run local_store_lost fx_l1d.v "                for (b = 0; b < 8; b = b + 1) if (c_wstrb[b]) dat[{idx, wo}][8*b +: 8] <= c_wdata[8*b +: 8];
                st_local" "                st_local"
run victim_no_wb    fx_l1d.v "if (st != S_IDLE && vld[midx] && dty[midx]) begin fs_v = 1'b1; fs_i = midx; end" "if (1'b0) begin fs_v = 1'b1; fs_i = midx; end"
run dirty_on_display fx_l1d.v "wire          mram = WB != 0 && c_addr[31:29] == 3'b100;" "wire          mram = WB != 0 && ram;"
run pf_overwrites   fx_l1d.v "wire side  = (st == S_IDLE) || (pfm && idx != midx);" "wire side  = (st == S_IDLE) || pfm;"
echo "DONE" >> $O/summary.txt
