CROSS  = riscv64-unknown-elf-
CFLAGS = -march=rv32imac_zicsr -mabi=ilp32 -O2 -ffreestanding -fno-builtin -nostdlib -Wall -Wno-unused-function
../build/soc_test.hex: start.S soc_test.c link.ld
	$(CROSS)gcc $(CFLAGS) -T link.ld start.S soc_test.c -o ../build/soc_test.elf
	$(CROSS)objcopy -O binary ../build/soc_test.elf ../build/soc_test.bin
	python3 ../tools/bin2hex.py ../build/soc_test.bin ../build/soc_test.hex
	@$(CROSS)size ../build/soc_test.elf

# RV64 with hardware floating point (F3-FP and X1 chips)
../build/soc_test64f.hex: start.S soc_test.c link.ld
	$(CROSS)gcc -march=rv64imafdc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -Wno-unused-function -T link.ld start.S soc_test.c -o ../build/soc_test64f.elf
	$(CROSS)objcopy -O binary ../build/soc_test64f.elf ../build/soc_test64f.bin
	python3 ../tools/bin2hex.py ../build/soc_test64f.bin ../build/soc_test64f.hex
../build/soc_test_x1f.hex: start.S soc_test.c link_x1.ld
	$(CROSS)gcc -march=rv64imafdc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -Wno-unused-function -DFB_W=320 -DFB_H=240 -T link_x1.ld start.S soc_test.c -o ../build/soc_test_x1f.elf
	$(CROSS)objcopy -O binary ../build/soc_test_x1f.elf ../build/soc_test_x1f.bin
	python3 ../tools/bin2hex.py ../build/soc_test_x1f.bin ../build/soc_test_x1f.hex

# FP benchmark: soft-float vs hard-float (same source, must give the same checksum)
FPB = -O2 -ffreestanding -fno-builtin -nostdlib -mcmodel=medany -ffp-contract=off -Wall -T link.ld start.S fpbench.c -lgcc
../build/fpbench_soft.hex: start.S fpbench.c link.ld
	$(CROSS)gcc -march=rv64imac_zicsr -mabi=lp64 $(FPB) -o ../build/fpbench_soft.elf
	$(CROSS)objcopy -O binary ../build/fpbench_soft.elf ../build/fpbench_soft.bin
	python3 ../tools/bin2hex.py ../build/fpbench_soft.bin ../build/fpbench_soft.hex
../build/fpbench_hard.hex: start.S fpbench.c link.ld
	$(CROSS)gcc -march=rv64imafdc_zicsr -mabi=lp64d $(FPB) -o ../build/fpbench_hard.elf
	$(CROSS)objcopy -O binary ../build/fpbench_hard.elf ../build/fpbench_hard.bin
	python3 ../tools/bin2hex.py ../build/fpbench_hard.bin ../build/fpbench_hard.hex

# Vector benchmark: scalar C vs hand-written RVV loops (Fusion big cores with the vector unit)
../build/vecbench.hex: start.S vecbench.c link.ld
	$(CROSS)gcc -march=rv64gcv_zicsr -mabi=lp64d -mcmodel=medany -O2 -fno-tree-vectorize -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S vecbench.c -o ../build/vecbench.elf
	$(CROSS)objcopy -O binary ../build/vecbench.elf ../build/vecbench.bin
	python3 ../tools/bin2hex.py ../build/vecbench.bin ../build/vecbench.hex

# M4 platform self-test (stand-in for the fusionOS M4 binary): 512 MB RAM, 1080x2340 display at 0x4000_0000
../build/m4_selftest.hex: start.S m4_selftest.c link.ld
	$(CROSS)gcc -march=rv64gc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S m4_selftest.c -o ../build/m4_selftest.elf
	$(CROSS)objcopy -O binary ../build/m4_selftest.elf ../build/m4_selftest.bin
	python3 ../tools/bin2hex.py ../build/m4_selftest.bin ../build/m4_selftest.hex
../build/disp_test.hex: start.S disp_test.c link.ld
	$(CROSS)gcc -march=rv64gc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S disp_test.c -o ../build/disp_test.elf
	$(CROSS)objcopy -O binary ../build/disp_test.elf ../build/disp_test.bin
	python3 ../tools/bin2hex.py ../build/disp_test.bin ../build/disp_test.hex

../build/gemv_test.hex: start.S gemv_test.c link.ld
	$(CROSS)gcc -march=rv64gc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S gemv_test.c -o ../build/gemv_test.elf
	$(CROSS)objcopy -O binary ../build/gemv_test.elf ../build/gemv_test.bin
	python3 ../tools/bin2hex.py ../build/gemv_test.bin ../build/gemv_test.hex

../build/gemv_quick.hex: start.S gemv_test.c link.ld
	$(CROSS)gcc -DQUICK -march=rv64gc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S gemv_test.c -o ../build/gemv_quick.elf
	$(CROSS)objcopy -O binary ../build/gemv_quick.elf ../build/gemv_quick.bin
	python3 ../tools/bin2hex.py ../build/gemv_quick.bin ../build/gemv_quick.hex

../build/hinge_test.hex: start.S hinge_test.c link.ld
	$(CROSS)gcc -march=rv64gc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S hinge_test.c -o ../build/hinge_test.elf
	$(CROSS)objcopy -O binary ../build/hinge_test.elf ../build/hinge_test.bin
	python3 ../tools/bin2hex.py ../build/hinge_test.bin ../build/hinge_test.hex

../build/pmu_test.hex: start.S pmu_test.c link.ld
	$(CROSS)gcc -march=rv64gc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S pmu_test.c -o ../build/pmu_test.elf
	$(CROSS)objcopy -O binary ../build/pmu_test.elf ../build/pmu_test.bin
	python3 ../tools/bin2hex.py ../build/pmu_test.bin ../build/pmu_test.hex

../build/hinge_quick.hex: start.S hinge_test.c link.ld
	$(CROSS)gcc -DQUICK -march=rv64gc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S hinge_test.c -o ../build/hinge_quick.elf
	$(CROSS)objcopy -O binary ../build/hinge_quick.elf ../build/hinge_quick.bin
	python3 ../tools/bin2hex.py ../build/hinge_quick.bin ../build/hinge_quick.hex

../build/llm_bench.hex: start.S llm_bench.c link.ld
	$(CROSS)gcc -march=rv64gc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S llm_bench.c -o ../build/llm_bench.elf
	$(CROSS)objcopy -O binary ../build/llm_bench.elf ../build/llm_bench.bin
	python3 ../tools/bin2hex.py ../build/llm_bench.bin ../build/llm_bench.hex

../build/therm_test.hex: start.S therm_test.c link.ld
	$(CROSS)gcc -march=rv64gc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S therm_test.c -o ../build/therm_test.elf
	$(CROSS)objcopy -O binary ../build/therm_test.elf ../build/therm_test.bin
	python3 ../tools/bin2hex.py ../build/therm_test.bin ../build/therm_test.hex

../build/therm_nothrot.hex: start.S therm_test.c link.ld
	$(CROSS)gcc -DNOTHROT -march=rv64gc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S therm_test.c -o ../build/therm_nothrot.elf
	$(CROSS)objcopy -O binary ../build/therm_nothrot.elf ../build/therm_nothrot.bin
	python3 ../tools/bin2hex.py ../build/therm_nothrot.bin ../build/therm_nothrot.hex

../build/therm_cpufirst.hex: start.S therm_test.c link.ld
	$(CROSS)gcc -DPOLICY=1 -march=rv64gc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S therm_test.c -o ../build/therm_cpufirst.elf
	$(CROSS)objcopy -O binary ../build/therm_cpufirst.elf ../build/therm_cpufirst.bin
	python3 ../tools/bin2hex.py ../build/therm_cpufirst.bin ../build/therm_cpufirst.hex

../build/prompt_bench.hex: start.S prompt_bench.c link.ld
	$(CROSS)gcc -march=rv64gc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S prompt_bench.c -o ../build/prompt_bench.elf
	$(CROSS)objcopy -O binary ../build/prompt_bench.elf ../build/prompt_bench.bin
	python3 ../tools/bin2hex.py ../build/prompt_bench.bin ../build/prompt_bench.hex

../build/usb4_test.hex: start.S usb4_test.c link.ld
	$(CROSS)gcc -march=rv64gc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S usb4_test.c -o ../build/usb4_test.elf
	$(CROSS)objcopy -O binary ../build/usb4_test.elf ../build/usb4_test.bin
	python3 ../tools/bin2hex.py ../build/usb4_test.bin ../build/usb4_test.hex

../build/usb4_quick.hex: start.S usb4_test.c link.ld
	$(CROSS)gcc -DQUICK -march=rv64gc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S usb4_test.c -o ../build/usb4_quick.elf
	$(CROSS)objcopy -O binary ../build/usb4_quick.elf ../build/usb4_quick.bin
	python3 ../tools/bin2hex.py ../build/usb4_quick.bin ../build/usb4_quick.hex

../build/prompt_quick.hex: start.S prompt_bench.c link.ld
	$(CROSS)gcc -DQUICK -march=rv64gc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S prompt_bench.c -o ../build/prompt_quick.elf
	$(CROSS)objcopy -O binary ../build/prompt_quick.elf ../build/prompt_quick.bin
	python3 ../tools/bin2hex.py ../build/prompt_quick.bin ../build/prompt_quick.hex

../build/smc_test.hex: start.S smc_test.c link.ld
	$(CROSS)gcc -march=rv64gc_zicsr_zifencei -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S smc_test.c -o ../build/smc_test.elf
	$(CROSS)objcopy -O binary ../build/smc_test.elf ../build/smc_test.bin
	python3 ../tools/bin2hex.py ../build/smc_test.bin ../build/smc_test.hex

../build/prompt_attn.hex: start.S prompt_bench.c link.ld
	$(CROSS)gcc -DATTN_ONLY -march=rv64gc_zicsr -mabi=lp64d -mcmodel=medany -O2 -ffreestanding -fno-builtin -nostdlib -Wall -T link.ld start.S prompt_bench.c -o ../build/prompt_attn.elf
	$(CROSS)objcopy -O binary ../build/prompt_attn.elf ../build/prompt_attn.bin
	python3 ../tools/bin2hex.py ../build/prompt_attn.bin ../build/prompt_attn.hex
