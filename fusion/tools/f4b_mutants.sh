#!/bin/bash
# Planted faults in F4 step 2 (third ALU, bigger window, committed-store buffer). Each must be caught by
# the official 64-bit suite, CoreMark's self-check or the 10-core system test (spinlocks, atomics, DMA).
cd "$(dirname "$0")/.."
O=build/f4b/mut; mkdir -p $O; [ -n "$ONLY" ] || rm -f $O/summary.txt
VFLAGS="--binary --timing -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN -O3 --x-assign fast --x-initial fast --top-module tb"
run() { n=$1; a=$2; b=$3
  [ -n "$ONLY" ] && [ "$ONLY" != "$n" ] && return
  D=/tmp/fxm2_$n; rm -rf $D; mkdir -p $D; cp -r rtl sim $D/
  python3 - "$D/rtl/fx_ooo.v" "$a" "$b" <<'P'
import sys; p, a, b = sys.argv[1:]; s = open(p).read(); assert s.count(a) == 1, (a, s.count(a)); open(p, "w").write(s.replace(a, b))
P
  verilator $VFLAGS -DFX_RV64 -DFX_OOO -DNX=1 -DNP=0 -DNE=0 -Mdir $D/v1 -o sim $D/sim/tb.v $D/rtl/*.v -j 2 > /dev/null 2>&1
  verilator $VFLAGS -DFX_OOO -DFX_CACHE -DNX=2 -DNP=4 -DNE=4 -Mdir $D/v2 -o sim $D/sim/tb.v $D/rtl/*.v -j 2 > /dev/null 2>&1
  isa=$(ISA=build/isa64 python3 tools/run_isa.py $D/v1/sim m_$n $O/$n.json 2>/dev/null | head -1)
  $D/v1/sim +hex=build/coremark_rv64imac_i80.hex +max=100000000 > $O/${n}_cm.log 2>&1
  timeout 600 $D/v2/sim +hex=build/soc_test.hex +max=60000000 > $O/${n}_soc.log 2>&1
  cm=$(grep -c "Correct operation validated" $O/${n}_cm.log); soc=$(grep -o "SOC TESTS: PASS [0-9]* FAIL [0-9]*" $O/${n}_soc.log)
  caught=no; echo "$isa" | grep -q "FAIL 0" || caught=yes; [ "$cm" = 1 ] || caught=yes; echo "$soc" | grep -q "FAIL 0" || caught=yes
  echo "$n | $isa | coremark_valid=$cm | ${soc:-soc: no result} | caught=$caught" | tee -a $O/summary.txt
  rm -rf $D; }
run no_sb_hit    "!((SBN > 0) && sb_hitf(lq_addr[i], sb_vm, sb_aall));" "1'b1;"
run head_no_sb   "sb_hitf(l_addr + szb(l_f3) - 32'd1, sb_vm, sb_aall));" "1'b0) && 1'b0;"
run ser_no_drain "wire machine_empty = (rob_cnt == 0) && (lq_cnt == 0) && sb_empty;" "wire machine_empty = (rob_cnt == 0) && (lq_cnt == 0);"
run sb_order     "d_addr = sb_a[sb_head]; d_wdata = sb_d[sb_head]; d_wstrb = sb_s[sb_head];" "d_addr = sb_a[sb_tail - 1'b1]; d_wdata = sb_d[sb_tail - 1'b1]; d_wstrb = sb_s[sb_tail - 1'b1];"
run no_bypass_p2 "        (x_v[2] && x_wb[2] && x_pd[2] == (p)) ? xres2 : prf[p])" "        prf[p])"
run pipe2_no_wb  "            if (x_v[2] && x_wb[2]) prf[x_pd[2]] <= xres2;" ""
run free_init    "            free <= {{(NPR-32){1'b1}}, 32'h0}; rdy <= {NPR{1'b1}};" "            free <= {{(NPR-31){1'b1}}, 31'h0}; rdy <= {NPR{1'b1}};"
# (free_init alone is repaired at the first flush, which rebuilds the free list; this one breaks the rebuild itself)
run flush_free   "                free <= ~live_n; rdy <= {NPR{1'b1}};" "                free <= ~live_n | {{(NPR-32){1'b0}}, 32'h0000_0400}; rdy <= {NPR{1'b1}};"
