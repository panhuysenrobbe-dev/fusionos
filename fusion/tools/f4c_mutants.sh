#!/bin/bash
# Planted faults in F4 step 3 (4-wide fetch/rename/retire, fourth ALU, stores retiring in any slot, early store
# completion). Each must be caught by the official 64-bit suite, CoreMark, the FP benchmark checksum or the 10-core test.
cd "$(dirname "$0")/.."
O=build/f4c/mut; mkdir -p $O; [ -n "$ONLY" ] || rm -f $O/summary.txt
VFLAGS="--binary --timing -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN -O3 --x-assign fast --x-initial fast --top-module tb"
run() { n=$1; a=$2; b=$3; a2=$4; b2=$5
  [ -n "$ONLY" ] && [ "$ONLY" != "$n" ] && return
  D=/tmp/fxm3_$n; rm -rf $D; mkdir -p $D; cp -r rtl sim $D/
  python3 - "$D/rtl/fx_ooo.v" "$a" "$b" "$a2" "$b2" <<'P'
import sys; p, a, b, a2, b2 = sys.argv[1:]; s = open(p).read(); assert s.count(a) == 1, (a, s.count(a)); s = s.replace(a, b)
if a2: assert s.count(a2) == 1, (a2, s.count(a2)); s = s.replace(a2, b2)
open(p, "w").write(s)
P
  verilator $VFLAGS -DFX_RV64 -DFX_FPU -DFX_OOO -DNX=1 -DNP=0 -DNE=0 -Mdir $D/v1 -o sim $D/sim/tb.v $D/rtl/*.v -j 2 > /dev/null 2>&1
  verilator $VFLAGS -DFX_OOO -DFX_CACHE -DNX=2 -DNP=4 -DNE=4 -Mdir $D/v2 -o sim $D/sim/tb.v $D/rtl/*.v -j 2 > /dev/null 2>&1
  isa=$(ISA=build/isa64 python3 tools/run_isa.py $D/v1/sim m_$n $O/$n.json 2>/dev/null | head -1)
  $D/v1/sim +hex=build/coremark_rv64imac_i80.hex +max=40000000 > $O/${n}_cm.log 2>&1
  $D/v1/sim +hex=build/fpbench_hard.hex +max=5000000 > $O/${n}_fpb.log 2>&1
  fpb=$(grep -c "checksum=1e6b2b008f053a79" $O/${n}_fpb.log)
  timeout 600 $D/v2/sim +hex=build/soc_test.hex +max=60000000 > $O/${n}_soc.log 2>&1
  cm=$(grep -c "Correct operation validated" $O/${n}_cm.log); soc=$(grep -o "SOC TESTS: PASS [0-9]* FAIL [0-9]*" $O/${n}_soc.log)
  caught=no; echo "$isa" | grep -q "FAIL 0" || caught=yes; [ "$cm" = 1 ] || caught=yes; [ "$fpb" = 1 ] || caught=yes; echo "$soc" | grep -q "FAIL 0" || caught=yes
  echo "$n | $isa | coremark_valid=$cm | fpbench_ok=$fpb | ${soc:-soc: no result} | caught=$caught" | tee -a $O/summary.txt
  rm -rf $D; }
run laneD_bypass "    wire [PB-1:0] ps1D = (needC && rs1D == rdC) ? pdC : (needB && rs1D == rdB)" "    wire [PB-1:0] ps1D = (1'b0 && rs1D == rdC) ? pdC : (needB && rs1D == rdB)"
run slot3_pc     "    wire [PW-1:0] pc3 = pc_f + {28'd0, h3, 1'b0};" "    wire [PW-1:0] pc3 = pc_f + {28'd0, h3, 1'b0} + 2'd2;"
run cmD_notdone  "    wire cmD = WIDE && cmC && !misC && rob_cnt >= 4 && rb_done[cD]" "    wire cmD = WIDE && cmC && !misC && rob_cnt >= 4"
run fp_store_late "    wire        sb_canL = WIDE && sb_can && !(HASF && lq_fps[lq_head]);" "    wire        sb_canL = WIDE && sb_can;"
run st_done_nodata "if (lv[i] && lq_st[i] && lq_av[i] && !lq_exc[i] && (!lq_u2[i] || rdy[lq_ps2[i]])) rb_done[lq_rob[i]] <= 1;" "if (lv[i] && lq_st[i] && lq_av[i] && !lq_exc[i]) rb_done[lq_rob[i]] <= 1;"
run no_bypass_p3 "        (x_v[3] && x_wb[3] && x_pd[3] == (p)) ? xres3 : prf[p])" "        prf[p])"
run free4_dup    "    wire [NPR-1:0] frz = fry & ~fr3;" "    wire [NPR-1:0] frz = fry;"
# st_done_nodata and sb_nodata are each equivalent on their own: the "ready to retire" mark and the store-buffer entry
# both check that the store's data is ready, so either check covers for the other. Removing both is caught:
run sb_nodata    "    wire        sb_can  = l_ready && l_st" "    wire        sb_can  = lq_v && l_st"
run store_nodata2 "    wire        sb_can  = l_ready && l_st" "    wire        sb_can  = lq_v && l_st" "if (lv[i] && lq_st[i] && lq_av[i] && !lq_exc[i] && (!lq_u2[i] || rdy[lq_ps2[i]])) rb_done[lq_rob[i]] <= 1;" "if (lv[i] && lq_st[i] && lq_av[i] && !lq_exc[i]) rb_done[lq_rob[i]] <= 1;"
