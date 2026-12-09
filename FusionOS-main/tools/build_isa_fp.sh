#!/bin/bash
# Official floating-point tests (rv64uf, rv64ud), plain and compressed -> build/isafp
set -e
RT=${RT:-/home/claude/ext/riscv-tests}; OUT=build/isafp; mkdir -p $OUT; CC=riscv64-unknown-elf-gcc
build() { name=$1-p-$2$4
  $CC -march=$3 -mabi=lp64 -static -mcmodel=medany -fvisibility=hidden -nostdlib -nostartfiles \
      -I$RT/env/p -I$RT/isa/macros/scalar -T$RT/env/p/link.ld $RT/isa/$1/$2.S -o $OUT/$name.elf
  riscv64-unknown-elf-objcopy -O binary $OUT/$name.elf $OUT/$name.bin
  python3 tools/bin2hex.py $OUT/$name.bin $OUT/$name.hex
  riscv64-unknown-elf-nm $OUT/$name.elf | awk '$3=="tohost"{print $1}' > $OUT/$name.tohost; }
list() { make -s -f - print <<MK
include $RT/isa/$1/Makefrag
print: ; @echo \$(${1}_sc_tests)
MK
}
for s in rv64uf rv64ud; do for t in $(list $s); do
  build $s $t rv64imafd_zicsr_zifencei ""; build $s $t rv64imafdc_zicsr_zifencei "-c"; done; done
ls $OUT/*.hex | wc -l
