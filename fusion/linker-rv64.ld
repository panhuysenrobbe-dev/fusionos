/* FusionOS riscv64 port for the Fusion F3 chip.
 *
 * Every hart starts at 0x80000000 in M-mode and there is no boot ROM:
 * run_os.sh loads the image at 0x80000000, so .text.boot (_start) must be
 * the very first byte. The stack is a separate NOLOAD region so the .bss
 * zeroing loop does not have to clear it.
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
        *(.data.rel.ro .data.rel.ro.*)
    }

    .data ALIGN(8) :
    {
        *(.data .data.*)
        *(.sdata .sdata.*)
        *(.got .got.*)
    }

    .bss ALIGN(16) (NOLOAD) :
    {
        __bss_start = .;
        *(.sbss .sbss.*)
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(16);
        __bss_end = .;
    }

    .stack ALIGN(16) (NOLOAD) :
    {
        . += 0x10000;
        __stack_top = .;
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