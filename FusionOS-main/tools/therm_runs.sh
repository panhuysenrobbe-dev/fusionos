#!/bin/bash
# X1 thermal stress runs (all cores + NPU flat out, 10 minutes of phone time) for each cooling / process option.
cd "$(dirname "$0")/.."
O=${OUT:-build/therm}; mkdir -p $O
S=${SIM:-build/vl/thx1/sim}
r() { stdbuf -oL timeout 9000 $S +hex=build/$2.hex +npxfill=7 +max=20000000 $3 > $O/$1.log 2>&1; }
r phone therm_test "" & r micro therm_test "+cooling=micro" & wait
r fold therm_test "+fold" & r fold_micro therm_test "+fold +cooling=micro" & wait
r all3 therm_test "+fold +cooling=micro +a13" & r nothrot therm_nothrot "" & wait
python3 tools/therm_report.py $O/therm.json phone=$O/phone.log micro=$O/micro.log fold=$O/fold.log \
  fold_micro=$O/fold_micro.log a13_fold_micro=$O/all3.log no_throttle=$O/nothrot.log > $O/therm.txt 2>&1
echo "THERM RUNS DONE" >> $O/therm.txt
