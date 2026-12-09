cd /home/claude/fusion
while pgrep -f m4_mutants.sh > /dev/null; do sleep 10; done
O=build/m4r; DS="-DFX_FB_DW=4096 -DFX_DISP_W=64 -DFX_DISP_H=48 -DFX_DISP_VT=50 -DFX_DISP_LCLK=128"
for c in "dt_p:-DNX=0 -DNP=1 -DNE=0" "dt_e:-DNX=0 -DNP=0 -DNE=1"; do n=${c%%:*}; d=${c#*:}
  ./tools/vb.sh $n "-DFX_RV64 -DFX_CACHE -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=134217728 $d $DS" > /dev/null
  build/vl/$n/sim +hex=build/disp_test.hex +max=3000000 +frames > $O/$n.log 2>&1
  python3 tools/disp_check.py $O/$n.log | tee -a $O/extra.txt; done
build/vl/dt/sim +hex=build/disp_test.hex +max=3000000 +frames > $O/dt_o.log 2>&1; python3 tools/disp_check.py $O/dt_o.log | sed 's/^/ooo /' | tee -a $O/extra.txt
iverilog -g2012 -DFX_RV64 -DFX_FPU -DFX_OOO -DFX_CACHE -DFX_SMODE -DNX=1 -DNP=0 -DNE=0 -DFX_RAM_WORDS=262144 -o build/iv_dt.vvp sim/tb.v rtl/*.v 2>&1 | grep -i error
vvp -n build/iv_dt.vvp +hex=build/disp_test.hex +max=3000000 +frames > $O/dt_iv.log 2>&1; python3 tools/disp_check.py $O/dt_iv.log | sed 's/^/icarus /' | tee -a $O/extra.txt
bash tools/build_m4.sh full > $O/build_full.txt 2>&1
T0=$(date +%s); stdbuf -oL build/vl/m4/sim +hex=build/m4_selftest.hex +max=60000000 +fb=$O/full_frame.hex > $O/selftest_full.log 2>&1
echo "full chip wall $(( $(date +%s) - T0 )) s" >> $O/extra.txt
python3 tools/m4_ref.py $O/full_frame.hex | sed 's/^/full /' | tee -a $O/extra.txt
echo EXTRA DONE >> $O/extra.txt
