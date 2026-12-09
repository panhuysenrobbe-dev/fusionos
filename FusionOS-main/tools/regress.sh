#!/bin/bash
# Full regression: official suite on 3 core classes x 2 simulators + 10-core SoC test
cd /home/claude/fusion
set -e
for c in "1 0 0" "0 1 0" "0 0 1" "2 4 4"; do ./tools/vbuild.sh $c; done
python3 tools/run_isa.py "build/vl/x1p0e0/sim" "Super core (Verilator)" build/isa_x.json
python3 tools/run_isa.py "build/vl/x0p1e0/sim" "Performance core (Verilator)" build/isa_p.json
python3 tools/run_isa.py "build/vl/x0p0e1/sim" "Efficiency core (Verilator)" build/isa_e.json
build/vl/x2p4e4/sim +hex=build/soc_test.hex +max=60000000 +vram=build/fb.hex > build/soc_run.log 2>&1 || true
grep "SOC TESTS" build/soc_run.log
./tools/iv_isa.sh
python3 tools/collect.py
