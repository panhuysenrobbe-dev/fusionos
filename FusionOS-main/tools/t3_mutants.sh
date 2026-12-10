#!/bin/bash
# Planted faults in the hinge path (I2C controller + angle conversion) and the power management (PMU, clock gate,
# WFI in both core types). Hinge faults: hinge_test on one big core + tools/hinge_check.py (exact angles, decoded bus
# traffic, Fm+ timing). PMU faults: pmu_test on the whole F3 chip + tools/pmu_check.py (phase power vs model, clock
# edges == clocked cycles).
cd "$(dirname "$0")/.."
O=${OUT:-build/t3}/mut; mkdir -p $O; [ -n "$ONLY" ] || rm -f $O/summary.txt
VFLAGS="--binary --timing -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN -O3 --x-assign fast --x-initial fast --top-module tb"
ONE="-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=262144 -DNX=1 -DNP=0 -DNE=0"
CHIP="-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE"
run() { n=$1; kind=$2; f=$3; a=$4; b=$5
  [ -n "$ONLY" ] && [ "$ONLY" != "$n" ] && return
  D=/tmp/fxt3_$n; rm -rf $D; mkdir -p $D; cp -r rtl sim $D/
  python3 - "$D/rtl/$f" "$a" "$b" <<'P'
import sys; p, a, b = sys.argv[1:]; s = open(p).read(); assert s.count(a) == 1, (a, s.count(a)); open(p, "w").write(s.replace(a, b))
P
  if [ $kind = hinge ]; then
    verilator $VFLAGS $ONE -Mdir $D/v -o sim $D/sim/tb.v $D/rtl/*.v -j 2 > /dev/null 2>&1
    timeout 900 $D/v/sim +hex=build/hinge_test.hex +max=20000000 +i2c > $O/$n.log 2>&1
    python3 tools/hinge_check.py $O/$n.log > $O/$n.txt 2>&1
  else
    verilator $VFLAGS $CHIP -Mdir $D/v -o sim $D/sim/tb.v $D/rtl/*.v -j 2 > /dev/null 2>&1
    timeout 900 $D/v/sim +hex=build/pmu_test.hex +max=5000000 > $O/$n.log 2>&1
    python3 tools/pmu_check.py $O/$n.log > $O/$n.txt 2>&1
  fi
  r=$?; caught=no; [ $r -ne 0 ] && caught=yes
  echo "$n | $kind | $(tail -1 $O/$n.txt | grep -o 'PASS$\|FAIL$\|Error.*' | head -1) | caught=$caught" | tee -a $O/summary.txt
  rm -rf $D; }
run i2c_lsb_first   hinge fx_i2c.v "sda_o = (bi < 8) ? !od[oi][7 - bi] : 1'b0;" "sda_o = (bi < 8) ? !od[oi][bi] : 1'b0;"
run i2c_ignore_nack hinge fx_i2c.v "if (ot[oi] == OW && bi == 8 && sda_i)" "if (1'b0)"
run i2c_early_nack  hinge fx_i2c.v "ORA, ORN: begin scl_o = (st == 0); sda_o = (bi < 8) ? 1'b0 : (ot[oi] == ORA); end" "ORA, ORN: begin scl_o = (st == 0); sda_o = (bi < 8) ? 1'b0 : (ot[oi] == ORN); end"
run i2c_fast_clock  hinge fx_i2c.v "if (!(scl_o == 1'b0 && !scl_i)) tmr <= tmr + 1;" "if (!(scl_o == 1'b0 && !scl_i)) tmr <= tmr + 2;"
run hinge_truncate  hinge fx_i2c.v "32'd36000 + 32'd2048) >> 12;" "32'd36000) >> 12;"
run hinge_no_clamp  hinge fx_i2c.v "(d >= 12'd3072) ? 32'd0 : 32'd18000" "32'd18000"
run hinge_no_zero   hinge fx_i2c.v "d = dir ? zero - {rb[11:8], rb[7:0]} : {rb[11:8], rb[7:0]} - zero;" "d = {rb[11:8], rb[7:0]};"
run pmu_never_gate  pmu fx_pmu.v "gated[h] <= 1'b1; events <= events + 1;" "events <= events + 1;"
run pmu_no_wake     pmu fx_pmu.v "if (wake[h] || !gen[h]) gated[h] <= 1'b0;" "if (!gen[h]) gated[h] <= 1'b0;"
run pmu_wrong_power pmu fx_pmu.v "gated[h] ? 2 : wfi[h] ? 1 : 0" "wfi[h] ? 1 : 0"
run pmu_gate_busy   pmu fx_pmu.v "quiet[h] <= (busy[h] || !wfi[h])" "quiet[h] <= (!wfi[h])"
run clock_gate_glitch pmu fx_soc.v "assign gclk[cgi] = clk & en_l;" "assign gclk[cgi] = clk & cen[cgi];"
run ooo_wfi_no_wait pmu fx_ooo.v "&& !(wfi_head && pend == 12'd0);" ";"
run ino_wfi_no_wait pmu fx_core.v "assign wfi_hold = deA_v && deA_wfi && !priv_ill && (pend == 12'd0);" "assign wfi_hold = 1'b0;"
