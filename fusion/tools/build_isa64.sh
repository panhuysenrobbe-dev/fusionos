#!/bin/bash
# Build the official riscv-tests (physical-memory env):
#   rv32ui/um/ua as plain 32-bit code (march rv32ima)
#   rv32ui/um/ua again with compressed instructions (march rv32imac, suffix -c)
#   rv32uc (the official compressed-instruction test)
set -e
RT=${RT:-/home/claude/ext/riscv-tests}
OUT=${OUT:-build/isa64}
mkdir -p $OUT
CC=riscv64-unknown-elf-gcc
build() {  # suite test march suffix
  name=$1-p-$2$4
  $CC -march=$3 -mabi=lp64 -static -mcmodel=medany -fvisibility=hidden \
      -nostdlib -nostartfiles -I$RT/env/p -I$RT/isa/macros/scalar -T$RT/env/p/link.ld \
      $RT/isa/$1/$2.S -o $OUT/$name.elf
  riscv64-unknown-elf-objcopy -O binary $OUT/$name.elf $OUT/$name.bin
  python3 tools/bin2hex.py $OUT/$name.bin $OUT/$name.hex
  riscv64-unknown-elf-nm $OUT/$name.elf | awk '$3=="tohost"{print $1}' > $OUT/$name.tohost
}
list() { make -s -f - print <<MK
include $RT/isa/$1/Makefrag
print: ; @echo \$(${1}_sc_tests)
MK
}
for suite in rv64ui rv64um rv64ua; do
  for t in $(list $suite); do
    build $suite $t rv64ima_zicsr_zifencei ""
    build $suite $t rv64imac_zicsr_zifencei "-c"
  done
done
for t in $(list rv64uc); do build rv64uc $t rv64imac_zicsr_zifencei ""; done
ls $OUT/*.hex | wc -l
