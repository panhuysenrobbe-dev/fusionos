#!/bin/bash
# vbuild_ooo.sh NX NP NE  -> build/vl/o${NX}p${NP}e${NE}/sim   (super cores = out-of-order)
NX=$1; NP=$2; NE=$3; D=build/vl/o${NX}p${NP}e${NE}
verilator --binary --timing -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN -O3 \
  --x-assign fast --x-initial fast -DFX_OOO -DNX=$NX -DNP=$NP -DNE=$NE --top-module tb -Mdir $D -o sim \
  sim/tb.v rtl/*.v -j 2 2>&1 | grep -E "%Error" ; test -x $D/sim && echo "built $D/sim"
