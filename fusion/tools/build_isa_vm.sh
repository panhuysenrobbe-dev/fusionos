#!/bin/bash
# Official tests in the virtual-memory environment (riscv-tests env/v): user code runs in U mode under Sv39
# paging, with a small S-mode kernel demand-paging it (page faults, A/D bits in software) -> build/isavm
set -e
RT=${RT:-/home/claude/ext/riscv-tests}; OUT=build/isavm; mkdir -p $OUT; CC=riscv64-unknown-elf-gcc
build() { name=$1-v-$2$4
  $CC -march=$3 -mabi=lp64 -static -mcmodel=medany -fvisibility=hidden -nostdlib -nostartfiles -std=gnu99 -O2 \
      -DENTROPY=0x$(echo $name | md5sum | cut -c 1-7) -Isw/vmshim -I$RT/env/v -I$RT/isa/macros/scalar -T$RT/env/v/link.ld \
      $RT/env/v/entry.S $RT/env/v/*.c $RT/isa/$1/$2.S -o $OUT/$name.elf
  riscv64-unknown-elf-objcopy -O binary $OUT/$name.elf $OUT/$name.bin
  python3 tools/bin2hex.py $OUT/$name.bin $OUT/$name.hex
  riscv64-unknown-elf-nm $OUT/$name.elf | awk '$3=="tohost"{print $1}' > $OUT/$name.tohost; }
list() { make -s -f - print <<MK
include $RT/isa/$1/Makefrag
print: ; @echo \$(${1}_sc_tests)
MK
}
for s in rv64ui rv64um rv64ua rv64uf rv64ud; do for t in $(list $s); do build $s $t rv64gc_zicsr_zifencei ""; done; done
for t in $(list rv64uc); do build rv64uc $t rv64gc_zicsr_zifencei ""; done
ls $OUT/*.hex | wc -l
