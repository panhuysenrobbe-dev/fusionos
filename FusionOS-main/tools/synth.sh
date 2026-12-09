#!/bin/bash
# synth.sh NAME TOP "chparam args" -> build/synth/NAME.{log,stat}
# Logic -> generic gates (AND/NAND/OR/NOR/XOR/XNOR/MUX/NOT + flip-flops).
# Large memories stay as SRAM macros ($mem) and are counted in bits.
NAME=$1; TOP=$2; CHP=$3; FILES=${4:-rtl/$TOP.v}
yosys -l build/synth/$NAME.log -p "
  read_verilog -DSYNTHESIS $FILES
  ${CHP:+chparam $CHP $TOP}
  hierarchy -top $TOP
  proc; flatten; opt -full; wreduce; alumacc; opt
  memory -nomap; opt
  memory_libmap -lib +/ice40/brams.txt -no-auto-distributed 2>/dev/null; 
  techmap; opt -fast
  tee -o build/synth/$NAME.ltp ltp -noff
  abc -g AND,NAND,OR,NOR,XOR,XNOR,MUX
  opt_clean
  tee -o build/synth/$NAME.stat stat
" > /dev/null 2>&1
grep -E "Number of cells|\\\$_|\\\$mem" build/synth/$NAME.stat | head -20
grep -i "longest" build/synth/$NAME.ltp | tail -1
grep -E "^\s+[0-9]+: \\\\" build/synth/$NAME.ltp | sed -n "1p;\$p" | tr -s " "
