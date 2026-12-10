    .section .text.boot, "ax"
    .globl _start
_start:
    # Every hart starts here in M-mode; only hart 0 boots (sw/start.S parks with wfi).
    csrr    t0, mhartid
    bnez    t0, park

    la      t0, trap_entry
    csrw    mtvec, t0
    # mstatus.FS = Initial: lp64d Rust code may touch FP registers.
    li      t0, 0x2000
    csrs    mstatus, t0

    la      sp, __stack_top
    la      t0, __bss_start
    la      t1, __bss_end
1:
    bgeu    t0, t1, 2f
    sd      zero, 0(t0)
    addi    t0, t0, 8
    j       1b
2:
    call    kernel_main
park:
    wfi
    j       park

    # mtvec needs 4-byte alignment; Rust functions are only 2-byte aligned with RVC.
    .align 2
trap_entry:
    la      sp, __stack_top
    j       trap_handler