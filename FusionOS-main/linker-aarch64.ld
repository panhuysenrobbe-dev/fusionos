/* fusionOS AArch64 P3 linker script — physical load, higher-half execution.
 *
 * QEMU's raw -kernel loader places the binary at 0x40080000. Only the reset
 * trampoline and its early tables have physical VMAs. Rust text, rodata, data,
 * and BSS have PHYS_OFFSET-based VMAs and contiguous physical LMAs, so objcopy
 * still emits one raw image while all ordinary kernel references are high.
 * Rust-visible boundaries are high VMAs; reservation and attribute code converts
 * them to physical addresses explicitly, avoiding out-of-range ADRP relocations.
 */

OUTPUT_FORMAT("elf64-littleaarch64")
OUTPUT_ARCH(aarch64)
ENTRY(_start)

/* QEMU retains 0x40080000. The SDM845 image build supplies 0x80080000
 * through --defsym without maintaining a second copy of this layout. */
KERNEL_PHYS = DEFINED(FUSIONOS_KERNEL_PHYS) ? FUSIONOS_KERNEL_PHYS : 0x40080000;
PHYS_OFFSET = 0xffff800000000000;

SECTIONS
{
    . = KERNEL_PHYS;
    __kernel_start = PHYS_OFFSET + KERNEL_PHYS;

    .boot.text ALIGN(16) :
    {
        KEEP(*(.boot.text))
    }

    .boot.bss ALIGN(4K) (NOLOAD) :
    {
        . = ALIGN(16);
        __early_bss_start = .;
        *(.boot.bss)
        . = ALIGN(16);
        __early_bss_end = .;
    }

    . = ALIGN(4K);
    KERNEL_TEXT_PHYS = .;

    /* High virtual addresses, physical load addresses. */
    . = PHYS_OFFSET + KERNEL_TEXT_PHYS;
    __kernel_text_start = .;
    .text ALIGN(4K) : AT(KERNEL_TEXT_PHYS)
    {
        *(.text .text.*)
    }
    __kernel_text_end = .;

    .rodata ALIGN(4K) : AT(ADDR(.rodata) - PHYS_OFFSET)
    {
        *(.rodata .rodata.*)
        *(.srodata .srodata.*)
        *(.data.rel.ro .data.rel.ro.*)
    }

    .data ALIGN(4K) : AT(ADDR(.data) - PHYS_OFFSET)
    {
        *(.data .data.*)
        *(.sdata .sdata.*)
        *(.got .got.*)
    }

    .bss ALIGN(4K) (NOLOAD) : AT(ADDR(.bss) - PHYS_OFFSET)
    {
        . = ALIGN(16);
        __bss_start = .;
        __bss_start_phys = . - PHYS_OFFSET;
        *(COMMON)
        *(.bss .bss.*)
        *(.sbss .sbss.*)
        . = ALIGN(16);
        __bss_end = .;
        __bss_end_phys = . - PHYS_OFFSET;
    }

    __kernel_end = .;

    /* panic=abort needs no unwinding metadata. */
    /DISCARD/ :
    {
        *(.eh_frame .eh_frame.*)
        *(.note .note.*)
        *(.comment)
    }
}
