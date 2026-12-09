#!/bin/bash
# Planted faults in the X1 NPU after the 2026-12-01 work (rtl/fx_npx2.v: batch mode, PIM group overlap, self-refresh,
# NPU clock enable; plus the generation-2/3 faults of npx2_mutants.sh, their strings updated to today's code).
# Each must be caught by the quick GEMV test (build/gemv_g2q.hex + tools/gemv_report.py: results, normal == PIM,
# timing bounds, exact cycle counts of the clean design) or the quick batch / attention / self-refresh / NPU-DVFS
# test (build/prompt_quick.hex + tools/prompt_ref.py against Python).
cd "$(dirname "$0")/.."
O=${OUT:-build/pw2}/npx3mut; mkdir -p $O; [ -n "$ONLY" ] || rm -f $O/summary.txt
VFLAGS="--binary --timing -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN -O3 --x-assign fast --x-initial fast --top-module tb"
CFG="-DFX_X1 -DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=4194304 -DNX=1 -DNP=0 -DNE=0 -DPIM_SIM -DFX_DXM2"
runone() { D=$1; L=$2
  verilator $VFLAGS $CFG -Mdir $D/v -o sim $D/sim/tb.v $D/rtl/*.v -j 2 > /dev/null 2>&1
  timeout 900 $D/v/sim +hex=build/gemv_g2q.hex +max=20000000 > $L.gemv 2>&1
  timeout 1200 $D/v/sim +hex=build/prompt_quick.hex +npxfill=12345 +max=60000000 > $L.prompt 2>&1; }
if [ ! -f $O/baseline.json ]; then
  D=/tmp/fxn3_clean; rm -rf $D; mkdir -p $D; cp -r rtl sim $D/; runone $D $O/clean; rm -rf $D
  python3 -c "
import re,json; t=open('$O/clean.gemv').read()
json.dump({m[1]:int(m[2]) for m in re.finditer(r'GEMV name=(\S+) cycles=(\d+)',t)}, open('$O/baseline.json','w'), indent=1)"
  GEMV_BASELINE=$O/baseline.json python3 tools/gemv_report.py $O/clean.gemv build/gemv/expected.json $O/clean.json > $O/clean.txt 2>&1 &&
  python3 tools/prompt_ref.py $O/clean.prompt 12345 $O/clean_p.json > $O/clean_p.txt 2>&1 \
    && echo "clean | ok" | tee $O/summary.txt || { echo "clean run FAILED"; cat $O/clean.txt $O/clean_p.txt; exit 1; }
fi
run() { n=$1; f=$2; a=$3; b=$4
  [ -n "$ONLY" ] && [ "$ONLY" != "$n" ] && return
  D=/tmp/fxn3_$n; rm -rf $D; mkdir -p $D; cp -r rtl sim $D/
  python3 - "$D/rtl/$f" "$a" "$b" <<'P'
import sys; p, a, b = sys.argv[1:]; s = open(p).read(); assert s.count(a) == 1, (a, s.count(a)); open(p, "w").write(s.replace(a, b))
P
  [ $? -ne 0 ] && { echo "$n | PATCH FAILED" | tee -a $O/summary.txt; rm -rf $D; return; }
  runone $D $O/$n
  GEMV_BASELINE=$O/baseline.json python3 tools/gemv_report.py $O/$n.gemv build/gemv/expected.json $O/$n.json > $O/$n.txt 2>&1; r1=$?
  timeout 900 python3 tools/prompt_ref.py $O/$n.prompt 12345 $O/${n}_p.json > $O/${n}_p.txt 2>&1; r2=$?
  caught=no; [ $r1 -ne 0 -o $r2 -ne 0 ] && caught=yes
  why=$(python3 -c "
import json
w=[]
for f in ('$O/$n.json','$O/${n}_p.json'):
    try: d=json.load(open(f)); w+= [k for k,v in d['checks'].items() if not v]
    except Exception as e: w.append('no-result:'+f.split('/')[-1])
print(','.join(w[:6]))" 2>/dev/null)
  echo "$n | failed checks: ${why:-none} | caught=$caught" | tee -a $O/summary.txt
  rm -rf $D; }
# ---- generation 2/3 faults (strings of today's code). Those marked # passed 14/14 + 3/3 on 2026-11-30 and do not
# touch code changed today; the four kept do
#run w4_nibble_order fx_npx2.v "nib = e[0] ? wb8[7:4] : wb8[3:0];" "nib = e[0] ? wb8[3:0] : wb8[7:4];"
#run w4_unsigned     fx_npx2.v "\$signed({{60{nib[3]}}, nib})" "\$signed({60'd0, nib})"
run w4_x_offset     fx_npx2.v "pj[s] * (w4s ? 80 : w4 ? 64 : 32)" "pj[s] * (w4s ? 80 : w4 ? 32 : 32)"
#run w4_n_check      fx_npx2.v "((w4 && !r_fl[13]) ? r_n[5:0] != 0 : r_n[4:0] != 0)" "r_n[4:0] != 0"
run pim_w4_x_offset fx_npx2.v "w4 ? inr_ * 2 : inr_);" "w4 ? inr_ : inr_);"
#run pim_row_stride  fx_npx2.v "rowi = off / r_ws; inr_ = off % r_ws;" "rowi = off / r_ws; inr_ = off % rowb;"
#run pim_last_pages  fx_npx2.v "if (gbc[c] == nx && gpg[c] >= npg && !gw[c]) cnt = cnt + 1;" "if (gbc[c] == nx && gpg[c] + 1 >= npg && !gw[c]) cnt = cnt + 1;"
run pim_nan_drop    fx_npx2.v "                                                    if (dres[64]) anan[rowi] = 1'b1;
                                                    c_pbytes" "                                                    c_pbytes"
#run no_backpressure fx_npx2.v "if (qn[c] < QD) begin" "if (1'b1) begin"
#run y_order         fx_npx2.v "v[32*e +: 32] = r_fl[11] ? fp32out(o * 8 + e) : post(o * 8 + e);" "v[32*e +: 32] = r_fl[11] ? fp32out(o * 8 + e) : post(o * 8 + (7 - e));"
#run channel_map     fx_npx2.v "c = (a >> 5) & (NCH - 1);" "c = (a >> 6) & (NCH - 1);"
#run no_rate_limit   fx_npx2.v "if (hit && now >= brdy[bi] && cred[ch] >= CCOST) begin" "if (hit && now >= brdy[bi]) begin"
run no_refresh      fx_npx2.v "else if (!inr[c] && now >= nref[c] && !gw[c]) begin" "else if (1'b0) begin"
#run sparse_pos      fx_npx2.v "pb = bu[8 * (3 * (e / 2) + 2) + 4 * (e % 2) +: 4];" "pb = bu[8 * (3 * (e / 2) + 2) +: 4];"
# ---- 2026-12-01 additions
run batch_same_x    fx_npx2.v "dres = dotb(pa[s], z * r_n, " "dres = dotb(pa[s], 0, "
run batch_acc_index fx_npx2.v "acc[z * r_m + pi[s]] = acc[z * r_m + pi[s]] + \$signed(dres[63:0]);" "acc[pi[s]] = acc[pi[s]] + \$signed(dres[63:0]);"
run batch_x_count   fx_npx2.v "nx = nbt * r_n / 32;" "nx = r_n / 32;"
run batch_y_count   fx_npx2.v "nout = nbt * (r_fl[8] ? r_m / 32 : r_m / 8);" "nout = (r_fl[8] ? r_m / 32 : r_m / 8);"
run pim_ovl_no_faw  fx_npx2.v "if (fawn[c] >= 4 && ta < fw[c*4+3] + tFAW) ta = fw[c*4+3] + tFAW;" ""
run pim_ovl_no_trp  fx_npx2.v "ta = ((bpre[bi] > now) ? bpre[bi] : now) + (bopen[bi] ? tRP : 0);" "ta = ((bpre[bi] > now) ? bpre[bi] : now);"
run pim_ovl_early   fx_npx2.v "brdy[bi] = tx; bpre[bi] = tx + PIMC;" "brdy[bi] = tx; bpre[bi] = tx;"
run sr_never        fx_npx2.v "if (!srm && !run && sr_idle != 0 && idle >= sr_idle) begin" "if (1'b0) begin"
run sr_no_txsr      fx_npx2.v "for (c = 0; c < NCH; c = c + 1) begin inr[c] = 1; rend[c] = now + tXSR; nref[c] = now + tXSR + tREFI; end
                        end
                        nbt" "for (c = 0; c < NCH; c = c + 1) begin inr[c] = 0; nref[c] = now + tREFI; end
                        end
                        nbt"
run sr_not_to_pmu   fx_npx2.v "assign sr = srm;" "assign sr = 1'b0;"
run npu_ce_ignored  fx_npx2.v "if (run && ce) case (ph)" "if (run) case (ph)"
run pmu_ce_full     fx_pmu.v  "assign npu_ce = THERM ? (nsum >= 256) : 1'b1;" "assign npu_ce = 1'b1;"
echo "DONE" >> $O/summary.txt
