#!/bin/bash
# Cross-check the official suite with Icarus Verilog (second, independent simulator)
cd /home/claude/fusion
for c in "1 0 0 Super" "0 1 0 Performance" "0 0 1 Efficiency"; do
  set -- $c
  iverilog -g2012 -DNX=$1 -DNP=$2 -DNE=$3 -o build/iv_$4.vvp sim/tb.v rtl/*.v 2>&1 | grep -i error
  python3 tools/run_isa.py "vvp -n build/iv_$4.vvp" "$4 core (Icarus)" build/isa_iv_$4.json
done
