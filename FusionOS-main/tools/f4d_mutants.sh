#!/bin/bash
# Planted faults in the vector unit (F4 step 4). Each must be caught by Fusion's directed vector test (vec_trap),
# 30 random programs compared against QEMU (vdiff) or the vector benchmark's self-check.
cd "$(dirname "$0")/.."
O=build/f4d/mut; mkdir -p $O; [ -n "$ONLY" ] || rm -f $O/summary.txt
VFLAGS="--binary --timing -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN -O3 --x-assign fast --x-initial fast --top-module tb"
run() { n=$1; f=$2; a=$3; b=$4
  [ -n "$ONLY" ] && [ "$ONLY" != "$n" ] && return
  D=/tmp/fxm4_$n; rm -rf $D; mkdir -p $D; cp -r rtl sim $D/
  python3 - "$D/rtl/$f" "$a" "$b" <<'P'
import sys; p, a, b = sys.argv[1:]; s = open(p).read(); assert s.count(a) == 1, (a, s.count(a)); open(p, "w").write(s.replace(a, b))
P
  verilator $VFLAGS -DFX_RV64 -DFX_FPU -DFX_OOO -DFX_SMODE -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=262144 -Mdir $D/v1 -o sim $D/sim/tb.v $D/rtl/*.v -j 2 > /dev/null 2>&1
  own=$(ISA=build/isaown python3 tools/run_isa.py $D/v1/sim m_$n $O/$n.json 2>/dev/null | head -1)
  vt=$(python3 -c "import json; print(json.load(open('$O/$n.json'))['results'].get('vec_trap', 'none'))" 2>/dev/null)
  vd=$(timeout 3000 python3 tools/vdiff.py 30 5 $D/v1/sim 2>/dev/null | grep -o "[0-9]* mismatches")
  timeout 600 $D/v1/sim +hex=build/vecbench.hex +max=20000000 > $O/${n}_vb.log 2>&1
  vb=$(grep -c "VB total.* ok=1" $O/${n}_vb.log)
  caught=no; [ "$vt" = PASS ] || caught=yes; [ "${vd:-x}" = "0 mismatches" ] || caught=yes; [ "$vb" = 1 ] || caught=yes
  echo "$n | vec_trap=$vt | vdiff=${vd:-none} | vecbench_ok=$vb | caught=$caught" | tee -a $O/summary.txt
  rm -rf $D; }
run merge_pol   fx_vec.v "else Rn = setel(Rn, k[5:0], vsew, (vm || M[e]) ? b : a);" "else Rn = setel(Rn, k[5:0], vsew, (vm || !M[e]) ? b : a);"
run mask_ignored fx_vec.v "act = (e < vl) && (e >= vstart) && (vm || M[e]);" "act = (e < vl) && (e >= vstart);"
run tail_written fx_vec.v "act = (e < vl) && (e >= vstart) && (vm || M[e]);" "act = (e >= vstart) && (vm || M[e]);"
run vl_no_min   fx_vec.v "vl <= (avl > vmx) ? vmx : avl[8:0];" "vl <= avl[8:0];"
run store_mask  fx_vec.v "                if (vm || M[e]) begin
                    if (is_st)" "                if (1'b1) begin
                    if (is_st)"
run fault_vstart fx_vec.v "vstart <= (((ua > mfirst) ? ua : mfirst) - X1) >> esew;" "vstart <= 8'd0;"
run red_vl0     fx_vec.v "if (vl != 9'd0 && vstart == 8'd0) vr[vd] <= setel(vr[vd], 6'd0, vsew, accn);" "vr[vd] <= setel(vr[vd], 6'd0, vsew, accn);"
run mulh_unsigned fx_vec.v "6'b100111: res = ps >>> ((s == 2'd0) ? 8 : (s == 2'd1) ? 16 : (s == 2'd2) ? 32 : 64);   // vmulh" "6'b100111: res = pu >> ((s == 2'd0) ? 8 : (s == 2'd1) ? 16 : (s == 2'd2) ? 32 : 64);   // vmulh"
run no_sb_drain fx_ooo.v "!rb_done[cA_v] && !v_busy && sb_empty && !flush &&" "!rb_done[cA_v] && !v_busy && !flush &&"
run no_barrier  fx_ooo.v "lq_done[lq_tail] <= 1'b0; lq_av[lq_tail] <= 1'b0; lq_fp[lq_tail] <= 1'b0; lq_fps[lq_tail] <= 1'b0;
                end else if (!fcompA && !vecA)" "lq_done[lq_tail] <= 1'b0; lq_av[lq_tail] <= 1'b1; lq_addr[lq_tail] <= 32'h8000_0000; lq_fp[lq_tail] <= 1'b0; lq_fps[lq_tail] <= 1'b0;
                end else if (!fcompA && !vecA)"
run vs_ignored  fx_ooo.v ".vs_on(vs != 2'd0)," ".vs_on(1'b1),"
