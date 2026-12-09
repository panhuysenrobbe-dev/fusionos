#!/bin/bash
# Planted faults in the phone-display path (display controller, display memory, 512 MB decode, console).
# Each must be caught by disp_test (+ tools/disp_check.py) on the 64x48 test display build.
cd "$(dirname "$0")/.."
O=${OUT:-build/m4r}/mut; mkdir -p $O; [ -n "$ONLY" ] || rm -f $O/summary.txt
VFLAGS="--binary --timing -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN -O3 --x-assign fast --x-initial fast --top-module tb"
DT="-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=134217728 -DNX=1 -DNP=0 -DNE=0 -DFX_FB_DW=4096 -DFX_DISP_W=64 -DFX_DISP_H=48 -DFX_DISP_VT=50 -DFX_DISP_LCLK=128"
run() { n=$1; f=$2; a=$3; b=$4
  [ -n "$ONLY" ] && [ "$ONLY" != "$n" ] && return
  D=/tmp/fxmm_$n; rm -rf $D; mkdir -p $D; cp -r rtl sim $D/
  python3 - "$D/rtl/$f" "$a" "$b" <<'P'
import sys; p, a, b = sys.argv[1:]; s = open(p).read(); assert s.count(a) == 1, (a, s.count(a)); open(p, "w").write(s.replace(a, b))
P
  verilator $VFLAGS $DT -Mdir $D/v -o sim $D/sim/tb.v $D/rtl/*.v -j 2 > /dev/null 2>&1
  timeout 600 $D/v/sim +hex=build/disp_test.hex +max=3000000 +frames > $O/$n.log 2>&1
  r=$(python3 tools/disp_check.py $O/$n.log 2>&1 | tail -1 | grep -o "PASS$\|FAIL$"); r=${r:-FAIL}
  caught=no; [ "$r" = PASS ] || caught=yes
  echo "$n | disp_test=$r | $(grep -o 'POWEROFF code=[0-9]*\|RESULT TIMEOUT' $O/$n.log | head -1) | caught=$caught" | tee -a $O/summary.txt
  rm -rf $D; }
run row_skip     fx_disp.v "else row <= row + stride;" "else row <= row + stride + 32'd8;"
run tear_flip    fx_disp.v "assign m_addr  = row + {17'd0, fx, 3'b000};" "assign m_addr  = row - cbase + base + {17'd0, fx, 3'b000};"
run late_flip    fx_disp.v "if (nline == 0) begin cbase <= base; row <= base;" "if (nline == 0) begin cbase <= base; row <= cbase;"
run pair_swap    fx_disp.v "px_data <= m_rdata;" "px_data <= {m_rdata[31:0], m_rdata[63:32]};"
run short_line   fx_disp.v "if (fx == W / 2 - 1) fetch <= 1'b0;" "if (fx == W / 2 - 2) fetch <= 1'b0;"
run frame_early  fx_disp.v "if (line == H - 1) begin frames <= frames + 1;" "if (line == H / 2) begin frames <= frames + 1;"
run fb_nostrobe  fx_fabric.v "fwe = 1'b1; fwa = m_addr[32*mm+3 +: FAW]; fwd = new_d[mm];" "fwe = 1'b1; fwa = m_addr[32*mm+3 +: FAW]; fwd = m_wdata[64*mm +: 64];"
run fb_index     fx_fabric.v "assign fb_rd[64*gm +: 64] = fbm[m_addr[32*gm+3 +: FAW]];" "assign fb_rd[64*gm +: 64] = fbm[m_addr[32*gm+4 +: FAW]];"
run ram_256mb    fx_fabric.v "tgt[m]  = (m_addr[32*m+29 +: 3] == 3'b100)" "tgt[m]  = (m_addr[32*m+28 +: 4] == 4'h8)"
run no_dma_snoop fx_soc.v "assign wev[q] = m_req[q] && m_ready[q] &&" "assign wev[q] = (q < NH) && m_req[q] && m_ready[q] &&"
run byte_poweroff fx_soc.v "8'h04: if (io_wstrb == 4'hF) begin poweroff <= 1;" "8'h04: if (io_wstrb != 4'h0) begin poweroff <= 1;"
run no_lsr       fx_soc.v "8'h04: io_rdata = 32'h0000_6000;" "8'h04: io_rdata = 32'h0000_0000;"
