/* fusionOS linker script — higher-half kernel (Part 4.3)
 *
 * The kernel has TWO address ranges:
 *
 *   LMA (load/physical): 1 MiB — where GRUB copies the image and jumps in.
 *   VMA (virtual):       PHYS_OFFSET + LMA — where the Rust code is linked
 *                        to run once paging is up.
 *
 * The .boot.* sections (Multiboot2 header, asm stub, bootstrap page tables,
 * bootstrap stack) are linked LOW (VMA == LMA): they execute before the
 * higher-half mapping exists, so they must live at the addresses GRUB can
 * jump to. Everything else is linked HIGH; AT() pins the physical load
 * address to VMA - PHYS_OFFSET so GRUB still loads one contiguous image.
 *
 * The Multiboot2 header must appear within the first 32 KiB of the file.
 */

OUTPUT_FORMAT(elf64-x86-64)
ENTRY(boot)

KERNEL_LMA = 1M;
KERNEL_VMA = 0xFFFF800000000000;   /* == PHYS_OFFSET */

SECTIONS
{
    . = KERNEL_LMA;

    .boot ALIGN(4K) :
    {
        KEEP(*(.multiboot_header))
        *(.boot.text)
        *(.boot.rodata)
    }

    .boot.bss ALIGN(4K) :
    {
        *(.boot.bss)
    }

    _boot_end = ALIGN(4K);

    /* From here on: virtual addresses jump to the higher half, physical
     * addresses stay contiguous right after the boot sections. */
    . = _boot_end + KERNEL_VMA;

    /* code-model "large" splits output into .ltext/.ldata/.lbss siblings;
     * they must be listed explicitly or lld treats them as orphans with
     * LMA == VMA (higher-half), overlapping the real load addresses. */
    .text ALIGN(4K) : AT(ADDR(.text) - KERNEL_VMA)
    {
        *(.text .text.*)
        *(.ltext .ltext.*)
    }

    .rodata ALIGN(4K) : AT(ADDR(.rodata) - KERNEL_VMA)
    {
        *(.rodata .rodata.*)
        *(.lrodata .lrodata.*)
        /* Rust emits .data.rel.ro for read-only data that contains pointers
         * (e.g. &str statics). It MUST be listed explicitly: as an orphan it
         * would get LMA == VMA, and GRUB would try to load it at a
         * higher-half "physical" address. */
        *(.data.rel.ro .data.rel.ro.*)
    }

    .data ALIGN(4K) : AT(ADDR(.data) - KERNEL_VMA)
    {
        *(.data .data.*)
        *(.ldata .ldata.*)
    }

    .bss ALIGN(4K) : AT(ADDR(.bss) - KERNEL_VMA)
    {
        *(COMMON)
        *(.bss .bss.*)
        *(.lbss .lbss.*)
    }

    _kernel_end = .;

    /* panic = abort + no_std: no unwinding tables, no notes, no comments.
     * Discarding them also prevents stray orphans from breaking the
     * VMA/LMA mapping above. */
    /DISCARD/ :
    {
        *(.eh_frame .eh_frame.*)
        *(.note .note.*)
        *(.comment)
    }
}
