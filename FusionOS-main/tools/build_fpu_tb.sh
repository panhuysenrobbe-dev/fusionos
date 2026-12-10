#!/bin/bash
# standalone FPU testbench: build/vl/fpu/tb_fpu VECTORS
cd "$(dirname "$0")/.."; rm -rf build/vl/fpu
verilator --cc --exe --build -O3 -Wno-fatal -Wno-lint -Wno-style --top-module fx_fpu -Mdir build/vl/fpu -o tb_fpu \
  $PWD/rtl/fx_fpu.v $PWD/sim/tb_fpu.cpp -j 4 2>&1 | grep -E "%Error|error:"; test -x build/vl/fpu/tb_fpu && echo built
