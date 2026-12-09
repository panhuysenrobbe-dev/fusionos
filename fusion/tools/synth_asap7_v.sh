#!/bin/bash
# synth_asap7.sh NAME TOP "chparam" "files" -> map onto ASAP7 7nm standard cells (RVT, TT corner)
# Reports real cell area (um^2) and ABC's cell-delay critical path (ps, excludes wires).
NAME=$1; TOP=$2; CHP=$3; FILES=${4:-rtl/$TOP.v}; LIB=/tmp/asap7/merged.lib
yosys -l build/synth/$NAME.asap7.log -p "
  read_verilog -DSYNTHESIS $FILES
  ${CHP:+chparam $CHP $TOP}
  synth -top $TOP -flatten
  dfflibmap -liberty $LIB
  abc -D 250 -liberty $LIB -script +strash;&get,-n;&nf,-p,-D,250;&put;buffer,-p;upsize;dnsize;stime,-p
  opt_clean
  tee -o build/synth/$NAME.asap7.stat stat -liberty $LIB
  write_verilog -noattr -norename build/synth/$NAME.asap7.v
" > /dev/null 2>&1
grep -E "Chip area" build/synth/$NAME.asap7.stat
grep -E "Number of cells" build/synth/$NAME.asap7.stat | tail -1
grep -E "ABC: .*(Delay =|Area =)" build/synth/$NAME.asap7.log | tail -1
