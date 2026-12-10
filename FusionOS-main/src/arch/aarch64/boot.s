// fusionOS AArch64 reset and higher-half trampoline.
//
// QEMU enters at 0x40080000; the SDM845 image is linked for 0x80080000. Both
// entry paths require the MMU off and a physical DTB pointer in x0; whether
// OnePlus firmware supplies the appended DTB remains unverified. This physical
// boot section clears both BSS regions, installs temporary 1 GiB block mappings
// for the low device bank and selected RAM bank plus their PHYS_OFFSET aliases,
// enables the MMU, then enters high-linked Rust with a high boot stack. Paging
// initialization in Rust replaces these early roots with four-level page tables
// and removes every kernel identity alias.

.section .boot.text, "ax", %progbits
.global _start
.type _start, %function
.extern kernel_main

_start:
    msr daifset, #0xf

    // x19 survives the physical initialization and is callee-saved by AAPCS64.
    mov x19, x0

    adrp x0, __boot_stack_top
    add  x0, x0, :lo12:__boot_stack_top
    mov  sp, x0

    // Clear the physical early BSS, including the four temporary page tables.
    adrp x1, __early_bss_start
    add  x1, x1, :lo12:__early_bss_start
    adrp x2, __early_bss_end
    add  x2, x2, :lo12:__early_bss_end
    cmp  x1, x2
    b.hs 2f
1:
    str  xzr, [x1], #8
    cmp  x1, x2
    b.lo 1b
2:
    // High-linked BSS has a physical load extent supplied by the linker.
    adrp x1, __bss_start_phys
    add  x1, x1, :lo12:__bss_start_phys
    adrp x2, __bss_end_phys
    add  x2, x2, :lo12:__bss_end_phys
    cmp  x1, x2
    b.hs 4f
3:
    str  xzr, [x1], #8
    cmp  x1, x2
    b.lo 3b
4:
    // Early lower L1: 0..1 GiB Device-nGnRnE plus the firmware RAM bank as
    // Normal RW/EL1-exec. QEMU uses L1[1] for PA 0x40000000; SDM845 uses
    // L1[2] for PA 0x80000000. The unused bank remains unmapped.
    adrp x0, early_lower_l1
    add  x0, x0, :lo12:early_lower_l1
    ldr  x1, =0x0060000000000405  // UXN|PXN|AF|AttrIndx1|block
    str  x1, [x0, #0]
.ifdef SDM845
    ldr  x1, =0x0040000080000701  // UXN|AF|InnerShare|PA 0x80000000|block
    str  x1, [x0, #16]
.else
    ldr  x1, =0x0040000040000701  // UXN|AF|InnerShare|PA 0x40000000|block
    str  x1, [x0, #8]
.endif

    // Early higher L1 has the same banks at PHYS_OFFSET + physical address.
    adrp x0, early_higher_l1
    add  x0, x0, :lo12:early_higher_l1
    ldr  x1, =0x0060000000000405
    str  x1, [x0, #0]
.ifdef SDM845
    ldr  x1, =0x0040000080000701
    str  x1, [x0, #16]
.else
    ldr  x1, =0x0040000040000701
    str  x1, [x0, #8]
.endif

    // Lower L0[0] selects the low 512 GiB; higher L0[256] selects the high half.
    adrp x0, early_lower_l0
    add  x0, x0, :lo12:early_lower_l0
    adrp x1, early_lower_l1
    add  x1, x1, :lo12:early_lower_l1
    orr  x2, x1, #3
    str  x2, [x0, #0]

    adrp x0, early_higher_l0
    add  x0, x0, :lo12:early_higher_l0
    adrp x1, early_higher_l1
    add  x1, x1, :lo12:early_higher_l1
    orr  x2, x1, #3
    str  x2, [x0, #2048]

    // Match the final Rust paging policy: 48-bit VAs, 4 KiB granules, 40-bit
    // physical addresses, Normal WB at MAIR index 0 and Device at index 1.
    mov  x0, #0xff
    msr  mair_el1, x0
    ldr  x0, =0x00000005b5103510
    msr  tcr_el1, x0
    adrp x0, early_lower_l0
    add  x0, x0, :lo12:early_lower_l0
    msr  ttbr0_el1, x0
    adrp x0, early_higher_l0
    add  x0, x0, :lo12:early_higher_l0
    msr  ttbr1_el1, x0
    isb
    tlbi vmalle1
    dsb sy
    isb

    mrs  x0, sctlr_el1
    ldr  x1, =0xffffffffffffeffb  // preserve controls except C and I
    and  x0, x0, x1
    orr  x0, x0, #1               // SCTLR_EL1.M
    msr  sctlr_el1, x0
    dsb sy
    isb

    // Identity execution ends here. Continue on the high alias of the boot
    // stack and enter the high VMA of kernel_main through an absolute register.
    adrp x0, __boot_stack_top
    add  x0, x0, :lo12:__boot_stack_top
    ldr  x1, =0xffff800000000000
    add  x0, x0, x1
    mov  sp, x0
    mov  x0, x19
    ldr  x2, =kernel_main
    blr  x2

5:
    wfi
    b 5b
.size _start, .-_start

.section .boot.bss, "aw", %nobits
.balign 16
__boot_stack_bottom:
    .skip 16 * 1024
.global __boot_stack_top
__boot_stack_top:

// Four early tables are physical boot-BSS objects. Rust never retains these
// roots after installing its final four-level hierarchies.
.balign 4096
early_lower_l0:
    .skip 4096
early_lower_l1:
    .skip 4096
early_higher_l0:
    .skip 4096
early_higher_l1:
    .skip 4096
