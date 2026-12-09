#!/bin/bash
# Fusion's own directed tests (sw/tests/*.S) -> build/isaown
set -e; OUT=build/isaown; mkdir -p $OUT; RT=${RT:-/home/claude/ext/riscv-tests}
for f in sw/tests/*.S; do n=$(basename $f .S)
  riscv64-unknown-elf-gcc -march=rv64gcv_zicsr_zifencei -mabi=lp64 -nostdlib -nostartfiles -mcmodel=medany -Wl,--no-warn-rwx-segments \
     -T$RT/env/p/link.ld $f -o $OUT/$n.elf
  riscv64-unknown-elf-objcopy -O binary $OUT/$n.elf $OUT/$n.bin; python3 tools/bin2hex.py $OUT/$n.bin $OUT/$n.hex
  riscv64-unknown-elf-nm $OUT/$n.elf | awk '$3=="tohost"{print $1}' > $OUT/$n.tohost
done; ls $OUT/*.hex | wc -l
