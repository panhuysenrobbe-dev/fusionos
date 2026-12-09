# Directed test: privilege modes, PMP enforcement, trap delegation, supervisor interrupts.
# Pass: tohost = 1.  Fail: tohost = (test number << 1) | 1.
# Protocol: before an instruction that must trap, set
#   s1 = expected cause, s2 = expected tval (-2 = don't check), s3 = expected epc, s4 = resume address (M mode)
# The M handler checks mcause/mtval/mepc, then resumes at s4 in M mode.
# Traps delegated to S are checked by the S handler, which records them and hands back to M with an ecall.

#define CSR_MSTATUS_MPP   0x1800
#define PMP_R 1
#define PMP_W 2
#define PMP_X 4
#define PMP_TOR   0x08
#define PMP_NA4   0x10
#define PMP_NAPOT 0x18
#define PMP_L     0x80

    .section .text.init
    .globl _start
_start:
    j reset
    .align 2
mtrap:
    csrr t0, mcause
    li t1, 9                            # ecall from S: the S handler forwarded a delegated trap
    beq t0, t1, from_s
    bne t0, s1, fail
    li t1, -2
    beq s2, t1, 1f
    csrr t0, mtval
    bne t0, s2, fail
1:  csrr t0, mepc
    bne t0, s3, fail
    j resume_m
from_s:                                 # s6..s8 = scause, stval, sepc recorded by the S handler
    bne s6, s1, fail
    li t1, -2
    beq s2, t1, 1f
    bne s7, s2, fail
1:  bne s8, s3, fail
resume_m:
    li s1, -1                           # no trap expected any more
    li t0, CSR_MSTATUS_MPP
    csrs mstatus, t0                    # return to M mode
    csrw mepc, s4
    mret

    .align 2
strap:
    csrr s6, scause
    csrr s7, stval
    csrr s8, sepc
    bltz s6, s_irq                      # interrupt: acknowledge and return
    ecall                               # hand the check back to M
s_irq:
    mv s10, s6                          # interrupt cause seen by S
    li s9, 1                            # flag: supervisor timer interrupt seen
    li t0, 0x20
    csrc sstatus, t0                    # SPIE = 0, so sret leaves SIE = 0 and it does not retrigger
    sret

fail:
    slli gp, gp, 1
    ori gp, gp, 1
    la t0, tohost
    sd gp, 0(t0)
1:  j 1b
pass:
    li gp, 1
    la t0, tohost
    sd gp, 0(t0)
1:  j 1b

reset:
    la t0, mtrap
    csrw mtvec, t0
    la t0, strap
    csrw stvec, t0
    li s1, -1
    # region 0: NAPOT over 'secret' (64 bytes), no permissions
    # region 1: NAPOT over 'nox' (64 bytes), read/write only
    # region 2: everything else (NAPOT, whole space), RWX
    la t0, secret
    srli t0, t0, 2
    ori t0, t0, 7                       # 64-byte NAPOT: addr>>2 | (64/8 - 1)
    csrw pmpaddr0, t0
    la t0, nox
    srli t0, t0, 2
    ori t0, t0, 7
    csrw pmpaddr1, t0
    li t0, -1
    csrw pmpaddr2, t0
    li t0, ((PMP_NAPOT | PMP_R | PMP_W | PMP_X) << 16) | ((PMP_NAPOT | PMP_R | PMP_W) << 8) | (PMP_NAPOT)
    csrw pmpcfg0, t0
    csrr t1, pmpcfg0
    li gp, 2
    bne t0, t1, fail

    # ---- 3: M mode ignores unlocked PMP entries: read the secret
    li gp, 3
    la t0, secret
    ld t1, 0(t0)
    li t2, 0x5EC12E7
    bne t1, t2, fail

    # ---- 4: U-mode load from the secret -> load access fault (5), tval = address
    li gp, 4
    la a0, secret
    addi a0, a0, 8
    li s1, 5
    mv s2, a0
    la s3, t4_ld
    la s4, t5
    la t0, t4_u
    csrw mepc, t0
    li t0, CSR_MSTATUS_MPP
    csrc mstatus, t0                    # MPP = U
    mret
t4_u:
t4_ld:
    ld t1, 0(a0)
    j fail

    # ---- 5: U-mode store -> store access fault (7)
t5: li gp, 5
    la a0, secret
    addi a0, a0, 16
    li s1, 7
    mv s2, a0
    la s3, t5_st
    la s4, t6
    la t0, t5_st
    csrw mepc, t0
    li t0, CSR_MSTATUS_MPP
    csrc mstatus, t0
    mret
t5_st:
    sw zero, 0(a0)
    j fail

    # ---- 6: the faulting load sits in the second issue lane (after an independent add):
    #         the fault must still be precise, with mepc at the load
t6: li gp, 6
    la a0, secret
    li s1, 5
    mv s2, a0
    la s3, t6_ld
    la s4, t7
    la t0, t6_u
    csrw mepc, t0
    li t0, CSR_MSTATUS_MPP
    csrc mstatus, t0
    mret
    .align 3
t6_u:
    addi a1, a1, 1
t6_ld:
    ld t1, 0(a0)
    addi a2, a2, 1
    j fail

    # ---- 7: U-mode fetch from a region without X -> instruction access fault (1), tval = pc
t7: li gp, 7
    la a0, nox
    li s1, 1
    mv s2, a0
    mv s3, a0
    la s4, t8
    csrw mepc, a0
    li t0, CSR_MSTATUS_MPP
    csrc mstatus, t0
    mret

    # ---- 8: MPRV: M-mode load with MPRV=1, MPP=U uses U permissions -> fault
t8: li gp, 8
    la a0, secret
    li s1, 5
    mv s2, a0
    la s3, t8_ld
    la s4, t9
    li t0, CSR_MSTATUS_MPP
    csrc mstatus, t0                    # MPP = U
    li t0, 0x20000
    csrs mstatus, t0                    # MPRV = 1
t8_ld:
    ld t1, 0(a0)
    j fail
t9: li t0, 0x20000
    csrc mstatus, t0                    # MPRV = 0 (mret also cleared it)

    # ---- 9: delegate load access faults to S; fault from U goes to the S handler (checked via ecall)
    li gp, 9
    li t0, (1 << 5)
    csrw medeleg, t0
    la a0, secret
    li s1, 5
    mv s2, a0
    la s3, t9_ld
    la s4, t10
    la t0, t9_ld
    csrw mepc, t0
    li t0, CSR_MSTATUS_MPP
    csrc mstatus, t0
    mret
t9_ld:
    ld t1, 0(a0)
    j fail

    # ---- 10: TOR region: switch region 0 to TOR [0, secret) with RWX and check U can read below it
t10:li gp, 10
    csrw medeleg, zero
    la t0, low_data
    ld t2, 0(t0)                        # expected value (M reads it)
    la t1, secret
    srli t1, t1, 2
    csrw pmpaddr0, t1
    li t1, 0xFF
    csrc pmpcfg0, t1
    li t1, PMP_TOR | PMP_R | PMP_W | PMP_X
    csrs pmpcfg0, t1
    la s4, t10_back
    li s1, 8                            # the ecall from U below
    li s2, -2
    la s3, t10_ecall
    la t0, t10_u
    csrw mepc, t0
    li t0, CSR_MSTATUS_MPP
    csrc mstatus, t0
    mret
t10_u:
    la t0, low_data
    ld t3, 0(t0)
t10_ecall:
    ecall                               # cause 8 from U: back to M (expected)
t10_back:
    bne t3, t2, fail

    # ---- 11: delegated supervisor timer interrupt: M sets STIP, S with SIE=1 takes it
    li gp, 11
    li t0, 0x20
    csrw mideleg, t0                    # delegate STI
    csrs mie, t0                        # STIE
    csrs mip, t0                        # M raises the supervisor timer interrupt
    li s9, 0
    la t0, t11_s
    csrw mepc, t0
    li t0, CSR_MSTATUS_MPP
    csrc mstatus, t0
    li t0, 0x800                        # MPP = S
    csrs mstatus, t0
    mret
t11_s:
    csrsi sstatus, 2                    # SIE = 1 -> waiting for the interrupt
    li t0, 0x20
    csrw sie, t0
    li t1, 0
1:  addi t1, t1, 1
    beqz s9, 1b                         # spins until the S handler runs
    li s1, 9                            # the ecall below goes to M (checked on the from-S path)
    li s6, 9
    li s2, -2
    la s3, t11_ecall
    mv s8, s3
    la s4, t11_m
t11_ecall:
    ecall
t11_m:
    li t0, 0x20
    csrc mip, t0                        # M clears STIP
    beqz s9, fail
    # scause must have been interrupt 5
    li t0, 0x8000000000000005
    bne s10, t0, fail
    j t12

    # ---- 12: lock region 1 ('nox': RW, no X) and check M-mode can no longer fetch from it
t12:li gp, 12
    csrw mideleg, zero
    li t0, PMP_L << 8
    csrs pmpcfg0, t0
    la a0, nox
    li s1, 1
    mv s2, a0
    mv s3, a0
    la s4, t13
    jr a0
t13:
    j pass
    .align 3
low_data: .dword 0x1234

    .data
    .align 6
secret: .dword 0x5EC12E7, 0, 0, 0, 0, 0, 0, 0
    .align 6
nox:    .word 0x00000013, 0x00000013, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
    .align 6
    .globl tohost
tohost: .dword 0
