#!/bin/bash
# Full floating-point regression: builds, official suites, benchmark, system tests, differential random tests.
cd "$(dirname "$0")/.."
set -e
X1="$(cat build/x1_defines.txt)"
./tools/vb.sh f_x64 "-DFX_RV64 -DFX_FPU -DNX=1 -DNP=0 -DNE=0" >/dev/null
./tools/vb.sh f_p64 "-DFX_RV64 -DFX_FPU -DNX=0 -DNP=1 -DNE=0" >/dev/null
./tools/vb.sh f_e64 "-DFX_RV64 -DFX_FPU -DNX=0 -DNP=0 -DNE=1" >/dev/null
./tools/vb.sh f_o64 "-DFX_RV64 -DFX_FPU -DFX_OOO -DNX=1 -DNP=0 -DNE=0" >/dev/null
./tools/vb.sh x1fp_prime "-DFX_X1 -DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DNX=1 -DNP=0 -DNE=0" >/dev/null
./tools/vb.sh x1fp_perf "-DFX_X1 -DFX_RV64 -DFX_CACHE -DFX_FPU -DNX=0 -DNP=1 -DNE=0" >/dev/null
./tools/vb.sh f3fp "-DFX_RV64 -DFX_OOO -DFX_FPU" >/dev/null
./tools/vb.sh x1fp "$X1 -DFX_FPU" >/dev/null
iverilog -g2012 -DFX_RV64 -DFX_FPU -DNX=1 -DNP=0 -DNE=0 -o build/iv_fx64.vvp sim/tb.v rtl/*.v 2>/dev/null
iverilog -g2012 -DFX_RV64 -DFX_FPU -DFX_OOO -DNX=1 -DNP=0 -DNE=0 -o build/iv_fo64.vvp sim/tb.v rtl/*.v 2>/dev/null
for p in "f_x64 fp_vl_x64" "f_p64 fp_vl_f_p64" "f_e64 fp_vl_f_e64" "f_o64 fp_vl_o64" "x1fp_prime fp_vl_x1fp_prime" "x1fp_perf fp_vl_x1fp_perf"; do
  set -- $p; ISA=build/isafp python3 tools/run_isa.py build/vl/$1/sim $1 build/$2.json | head -1
  ISA=build/isa64 python3 tools/run_isa.py build/vl/$1/sim $1_int build/fp_int_vl_$1.json | head -1
done
ISA=build/isafp python3 tools/run_isa.py "vvp -n build/iv_fx64.vvp" iv_fx64 build/fp_iv_x64.json | head -1
ISA=build/isafp python3 tools/run_isa.py "vvp -n build/iv_fo64.vvp" iv_fo64 build/fp_iv_o64.json | head -1
for b in f_x64 f_p64 f_e64 f_o64; do for v in soft hard; do build/vl/$b/sim +hex=build/fpbench_$v.hex +max=300000000 > build/fpb_${b}_$v.log; done
  echo "fpbench $b: $(grep total build/fpb_${b}_hard.log)"; done
build/vl/f3fp/sim +hex=build/soc_test64f.hex +max=40000000 > build/soc_run_f3fp.log 2>&1
build/vl/x1fp/sim +hex=build/soc_test_x1f.hex +max=80000000 > build/soc_run_x1fp.log 2>&1
grep "SOC TESTS" build/soc_run_f3fp.log build/soc_run_x1fp.log
python3 tools/fpdiff.py ${FPDIFF_N:-2000} 2 build/vl/f_x64/sim build/vl/f_o64/sim build/vl/f_e64/sim build/vl/x1fp_prime/sim 2>&1 | tail -3 | tee build/fpdiff.log
