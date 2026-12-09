// Boot code: every hart starts here at 0x8000_0000.
// Hart 0 clears .bss and releases the others; each hart gets an 8 KB stack.
    .section .text.start
    .globl _start
_start:
    csrr  t0, mhartid
    la    sp, _stack_top
    slli  t1, t0, 13
    sub   sp, sp, t1
    bnez  t0, 3f
    la    t1, _bss_start
    la    t2, _bss_end
1:  bgeu  t1, t2, 2f
    sw    zero, 0(t1)
    addi  t1, t1, 4
    j     1b
2:  fence
    la    t1, boot_flag
    li    t2, 1
    sw    t2, 0(t1)
    j     4f
3:  la    t1, boot_flag
5:  lw    t2, 0(t1)
    beqz  t2, 5b
4:  la    t1, trap_handler
    csrw  mtvec, t1
    csrr  a0, mhartid
    call  hart_main
6:  wfi
    j     6b

    .data
    .globl boot_flag
boot_flag: .word 0
