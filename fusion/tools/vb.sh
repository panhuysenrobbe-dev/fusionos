#!/bin/bash
# vb.sh NAME "-DFOO -DNX=1 ..."  -> build/vl/NAME/sim
D=build/vl/$1; rm -rf $D
verilator --binary --timing -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN -O3 --x-assign fast --x-initial fast \
  $2 --top-module tb -Mdir $D -o sim sim/tb.v rtl/*.v -j 2 2>&1 | grep -E "%Error"; test -x $D/sim && echo "built $D/sim"
