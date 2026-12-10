#!/bin/bash
# Build the Fusion phone-platform simulators for the fusionOS M4 test (Verilator 5).
#   F3 chip:
#     build/vl/m4h1/sim    hart 0 only (one F3 Super out-of-order core): ~40k clocks/s, use this for OS bring-up
#     build/vl/m4/sim      the whole F3 chip (2 Super + 4 Performance + 4 Efficiency): ~16k clocks/s
#   X1 chip (flagship):
#     build/vl/m4x1h1/sim  hart 0 only (one X1 Prime out-of-order core, bigger caches)
#     build/vl/m4x1/sim    the whole X1 chip (4 Prime + 6 Performance, 16x16 NPU, 320x240 GPU raster)
# Both: RV64GC(+V subset) with M/S/U, Sv39, PMP, L1 caches, 512 MB RAM at 0x8000_0000,
# 1080x2340 ARGB8888 display at 0x4000_0000 scanned out at 60 Hz.
set -e
cd $(dirname $0)/..
CHIP="-DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=134217728"
X1="-DFX_X1 -DFX_NPU_PE=16 -DFX_GPU_W=320 -DFX_GPU_H=240 ${M4X1:-}"
build() {
  rm -rf build/vl/$1
  verilator --binary --timing -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN -O3 --x-assign fast --x-initial fast \
    $CHIP $2 --top-module tb -Mdir build/vl/$1 -o sim sim/tb.v rtl/*.v -j 2
  echo "built build/vl/$1/sim"
}
case "${1:-h1}" in
  h1)   build m4h1 "-DNX=1 -DNP=0 -DNE=0" ;;
  full) build m4 "" ;;
  both) build m4h1 "-DNX=1 -DNP=0 -DNE=0"; build m4 "" ;;
  x1h1) build m4x1h1 "$X1 -DNX=1 -DNP=0 -DNE=0" ;;
  x1)   build m4x1 "$X1 -DNX=4 -DNP=6 -DNE=2" ;;
  x1both) build m4x1h1 "$X1 -DNX=1 -DNP=0 -DNE=0"; build m4x1 "$X1 -DNX=4 -DNP=6 -DNE=2" ;;
  *) echo "usage: $0 [h1|full|both|x1h1|x1|x1both]"; exit 1 ;;
esac
