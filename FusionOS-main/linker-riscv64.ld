/* fusionOS RV64 bring-up linker script for the Fusion chip.
 *
 * Reset PC and RAM start are both 0x80000000 (fx_core RESET_PC, fx_soc RAM).
 * There is no boot ROM: sim/tb.v preloads RAM from +hex, so the image is
 * linked and loaded at the same address, with _start first.
 */

OUTPUT_ARCH(riscv)
ENTRY(_start)

SECTIONS
{
    . = 0x80000000;

    .text :
    {
        KEEP(*(.text.boot))
        *(.text .text.*)
    }

    .rodata ALIGN(8) :
    {
        *(.rodata .rodata.*)
        *(.srodata .srodata.*)
    }

    .data ALIGN(8) :
    {
        *(.data .data.*)
        *(.sdata .sdata.*)
    }

    .bss ALIGN(16) (NOLOAD) :
    {
        __bss_start = .;
        *(.sbss .sbss.*)
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(16);
        . += 0x4000;
        __stack_top = .;
        __bss_end = .;
    }

    __kernel_end = .;

    /* A stray .note at 0x80000000 once displaced _start (NOTES_RV64.md). */
    /DISCARD/ :
    {
        *(.eh_frame .eh_frame.*)
        *(.note .note.*)
        *(.comment)
    }
}