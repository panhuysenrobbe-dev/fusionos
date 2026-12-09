// Minimal start-up for CoreMark on Fusion: hart 0 runs, others park.
    .section .text.start
    .globl _start
_start:
    csrr  t0, mhartid
1:  bnez  t0, 1b
    la    sp, _stack_top
    la    t1, _bss_start
    la    t2, _bss_end
2:  bgeu  t1, t2, 3f
    sw    zero, 0(t1)
    addi  t1, t1, 4
    j     2b
3:  call  main
    li    t0, 0x10000004
    sw    a0, 0(t0)
4:  j     4b
