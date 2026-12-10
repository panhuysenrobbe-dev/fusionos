# CoreMark for Fusion.  make MARCH=rv32imac (default) or MARCH=rv32ima (for v1 cores)
CROSS  = riscv64-unknown-elf-
MARCH ?= rv32imac
CM     = /home/claude/ext/coremark
OPT    = -O2
ITER  ?= 50
ABI   ?= ilp32
FLAGS  = -march=$(MARCH)_zicsr -mabi=$(ABI) $(XFLAGS) $(OPT) -ffreestanding -nostdlib -I. -I$(CM) \
         -DITERATIONS=$(ITER) -DPERFORMANCE_RUN=1 -DFLAGS_STR=\""$(OPT)"\"
OUT    = ../../build/coremark_$(MARCH)
$(OUT).hex: crt.S core_portme.c ee_printf.c ../link.ld
	$(CROSS)gcc $(FLAGS) -T ../link.ld crt.S core_portme.c ee_printf.c \
	  $(CM)/core_list_join.c $(CM)/core_main.c $(CM)/core_matrix.c $(CM)/core_state.c $(CM)/core_util.c \
	  -lgcc -o $(OUT).elf
	$(CROSS)objcopy -O binary $(OUT).elf $(OUT).bin
	python3 ../../tools/bin2hex.py $(OUT).bin $(OUT).hex
