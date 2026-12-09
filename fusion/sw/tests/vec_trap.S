# Directed test: the vector unit's exceptions, CSRs and restart behaviour. Pass: tohost = 1. Fail: (test << 1) | 1.
#  2  vector instruction with mstatus.VS = Off -> illegal instruction, mtval = instruction
#  3  after reset vtype.vill = 1: a vector op is illegal, vtype reads 1 << 63
#  4  vsetvli with an unsupported vtype (fractional LMUL) sets vill and vl = 0
#  5  an unimplemented vector instruction (vslideup) is illegal
#  6  vlenb = 32 (VLEN 256), vl / vtype after vsetvli, vstart is writable and reset by the next vector op
#  7  misaligned base of vle32 -> load address misaligned, mtval = base
#  8  reduction with vl = 0 leaves vd unchanged (spec 14.1)
#  9  mstatus.VS becomes Dirty (3) and SD is set after a vector instruction writes state
# 10  vle8 that runs into an unmapped page (S-mode, Sv39): load page fault, mtval = first byte of that page,
#     vstart = index of the first element in it, earlier elements written; after mapping the page and returning,
#     the same instruction finishes from vstart and vstart is 0 again
# 11  vse8 into a read-only page: store page fault, bytes before the page written, none after; then it finishes
# 12  scalar load right after a vector store to the same bytes (the store's queue barrier)
# 13  vector load right after scalar stores that may still be in the store buffer
# 14  the same while younger loads keep the memory port busy (the stores are certainly still buffered)
#define PTE_V 0x01
#define PTE_R 0x02
#define PTE_W 0x04
#define PTE_X 0x08
#define PTE_A 0x40
#define PTE_D 0x80
#define RWX (PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D)

    .section .text.init
    .globl _start
_start:
    j reset
    .align 2
# M-mode trap handler: s1 = expected mcause (-1: none), s2 = expected mtval (-2: don't check),
# s4 = resume address (0: return to mepc + 4, 1: run fixup s5 and return to mepc in S-mode)
mtrap:
    csrr t0, mcause
    li t1, 9
    beq t0, t1, s_done                   # ecall from S: the S-mode part finished
    bne t0, s1, fail
    li t1, -2
    beq s2, t1, 1f
    csrr t0, mtval
    bne t0, s2, fail
1:  li s1, -1
    li t1, 1
    beq s4, t1, 2f
    beqz s4, 3f
    csrw mepc, s4
    mret
3:  csrr t0, mepc
    addi t0, t0, 4
    csrw mepc, t0
    mret
2:  jalr ra, s5, 0                       # fix-up (checks vstart, maps the page), then retry in S-mode
    li t0, 0x1800
    csrc mstatus, t0
    li t0, 0x0800
    csrs mstatus, t0                     # MPP = S
    li s4, 0
    mret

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
    li s1, -1
    li s4, 0
    li t0, -1
    csrw pmpaddr0, t0
    li t0, 0x1F
    csrw pmpcfg0, t0

    # ---- 3: VS on, vill after reset
    li gp, 3
    li t0, 0x200
    csrs mstatus, t0                     # VS = Initial
    csrr t0, vtype
    li t1, 1
    slli t1, t1, 63
    bne t0, t1, fail
    li s1, 2
    li s2, 0x02008057
    .word 0x02008057
    li t0, -1
    bne s1, t0, fail

    # ---- 2: VS = Off makes even a valid vector instruction illegal (after a good vsetvli, so vill is clear)
    li gp, 2
    li t1, 4
    vsetvli t0, t1, e32, m1, tu, mu
    li t0, 0x600
    csrc mstatus, t0                     # VS = Off
    li s1, 2
    li s2, 0x02008057                    # vadd.vv v0, v0, v0
    .word 0x02008057
    li t0, -1
    bne s1, t0, fail
    li s1, 2
    li s2, -2
    vsetvli t0, t1, e32, m1, tu, mu      # vsetvli too
    li t0, -1
    bne s1, t0, fail
    li t0, 0x200
    csrs mstatus, t0                     # VS = Initial again

    # ---- 4: fractional LMUL is not implemented: vill
    li gp, 4
    li t1, 8
    vsetvli t0, t1, e8, mf2, ta, ma
    bnez t0, fail
    csrr t0, vtype
    bgez t0, fail
    csrr t0, vl
    bnez t0, fail

    # ---- 5: unimplemented vector instruction
    li gp, 5
    li t1, 8
    vsetvli t0, t1, e32, m1, tu, mu
    li s1, 2
    li s2, -2
    vslideup.vi v1, v2, 1
    li t0, -1
    bne s1, t0, fail

    # ---- 6: vlenb, vl, vtype, vstart
    li gp, 6
    csrr t0, vlenb
    li t1, 32
    bne t0, t1, fail
    li t1, 100
    vsetvli t0, t1, e16, m2, tu, mu      # VLMAX = 256/16*2 = 32
    li t1, 32
    bne t0, t1, fail
    csrr t0, vl
    bne t0, t1, fail
    csrr t0, vtype
    li t1, 0x09                          # vsew=1 (e16), vlmul=1 (m2)
    bne t0, t1, fail
    li t1, 5
    csrw vstart, t1
    csrr t0, vstart
    bne t0, t1, fail
    vadd.vv v4, v4, v4                   # resets vstart
    csrr t0, vstart
    bnez t0, fail

    # ---- 7: misaligned vle32
    li gp, 7
    li t1, 4
    vsetvli t0, t1, e32, m1, tu, mu
    la t2, buf
    addi t2, t2, 2
    li s1, 4
    mv s2, t2
    vle32.v v1, (t2)
    li t0, -1
    bne s1, t0, fail

    # ---- 8: reduction with vl = 0 does not write vd
    li gp, 8
    li t1, 8
    vsetvli t0, t1, e64, m1, tu, mu
    li t3, 1234
    vmv.v.x v9, t3
    li t3, 7
    vmv.v.x v10, t3
    li t1, 0
    vsetvli t0, t1, e64, m1, tu, mu
    vredsum.vs v9, v10, v10
    li t1, 8
    vsetvli t0, t1, e64, m1, tu, mu
    vmv.x.s t0, v9
    li t1, 1234
    bne t0, t1, fail

    # ---- 9: VS dirty, SD set
    li gp, 9
    csrr t0, mstatus
    srli t1, t0, 9
    andi t1, t1, 3
    li t2, 3
    bne t1, t2, fail
    bgez t0, fail                        # SD = bit 63

    # ---- 12: a scalar load right after a vector store to the same bytes sees the new data
    li gp, 12
    la a3, buf2
    li t1, 32
    vsetvli t0, t1, e8, m1, tu, mu
    vid.v v20
    vadd.vi v20, v20, 3
    vse8.v v20, (a3)
    ld t0, 8(a3)                         # bytes 8..15 = 11..18
    li t1, 0x1211100f0e0d0c0b
    bne t0, t1, fail
    # ---- 13: a vector load right after 8 scalar stores (several still in the store buffer) sees all of them
    li gp, 13
    la a3, buf2
    li t1, 0x1111111111111111
    sd t1, 0(a3)
    sd t1, 8(a3)
    sd t1, 16(a3)
    sd t1, 24(a3)
    sd t1, 32(a3)
    sd t1, 40(a3)
    sd t1, 48(a3)
    sd t1, 56(a3)
    li t1, 8
    vsetvli t0, t1, e64, m2, tu, mu      # (no memory access: the load follows immediately)
    vle64.v v22, (a3)
    li t3, 0x1111111111111111
    vmsne.vx v24, v22, t3
    vcpop.m t0, v24
    bnez t0, fail

    # ---- 14: same, but younger loads keep the memory port busy so the store buffer cannot drain early
    li gp, 14
    la a3, buf2
    la a5, buf3
    li t1, 0x2222222222222222
    sd t1, 0(a3)
    ld t2, 0(a5)
    sd t1, 8(a3)
    ld t2, 8(a5)
    sd t1, 16(a3)
    ld t2, 16(a5)
    sd t1, 24(a3)
    ld t2, 24(a5)
    sd t1, 32(a3)
    ld t2, 32(a5)
    sd t1, 40(a3)
    ld t2, 40(a5)
    sd t1, 48(a3)
    ld t2, 48(a5)
    sd t1, 56(a3)
    ld t2, 56(a5)
    vle64.v v26, (a3)
    ld t4, 0(a5)
    ld t4, 8(a5)
    ld t4, 16(a5)
    ld t4, 24(a5)
    ld t4, 32(a5)
    ld t4, 40(a5)
    ld t4, 48(a5)
    ld t4, 56(a5)
    ld t4, 64(a5)
    ld t4, 72(a5)
    ld t4, 80(a5)
    ld t4, 88(a5)
    ld t4, 96(a5)
    ld t4, 104(a5)
    ld t4, 112(a5)
    ld t4, 120(a5)
    li t3, 0x2222222222222222
    vmsne.vx v24, v26, t3
    vcpop.m t0, v24
    bnez t0, fail

    # ---- page tables for 10/11: identity map of 2 MB at 0x80000000 (S-mode), pg_none unmapped, pg_ro read-only
    la a0, pt_root
    la a1, pt_l1
    la a2, pt_l0
    la t0, pt_l1
    srli t0, t0, 12
    slli t0, t0, 10
    ori t0, t0, PTE_V
    sd t0, 2*8(a0)                       # VA 0x80000000.. -> L1
    la t0, pt_l0
    srli t0, t0, 12
    slli t0, t0, 10
    ori t0, t0, PTE_V
    sd t0, 0(a1)                         # first 2 MB -> L0
    li t1, 0
    li t3, 512
    li t4, 0x80000000
1:  srli t0, t4, 12
    slli t0, t0, 10
    ori t0, t0, RWX
    slli t5, t1, 3
    add t5, t5, a2
    sd t0, 0(t5)
    li t0, 4096
    add t4, t4, t0
    addi t1, t1, 1
    blt t1, t3, 1b
    la t0, pg_none
    li t1, 0x80000000
    sub t0, t0, t1
    srli t0, t0, 12
    slli t0, t0, 3
    add t0, t0, a2
    sd zero, 0(t0)                       # pg_none: invalid
    la t0, pg_ro
    li t1, 0x80000000
    sub t0, t0, t1
    srli t0, t0, 12
    slli t0, t0, 3
    add t0, t0, a2
    ld t1, 0(t0)
    andi t1, t1, ~PTE_W
    sd t1, 0(t0)                         # pg_ro: no write
    # fill the 32 bytes before pg_none and the first 32 bytes of it with 1..64
    la t0, pg_none
    addi t0, t0, -32
    li t1, 1
    li t3, 65
1:  sb t1, 0(t0)
    addi t0, t0, 1
    addi t1, t1, 1
    blt t1, t3, 1b
    la t0, pt_root
    srli t0, t0, 12
    li t1, 8 << 60
    or t0, t0, t1
    csrw satp, t0
    sfence.vma
    la t0, s_code
    csrw mepc, t0
    li t0, 0x1800
    csrc mstatus, t0
    li t0, 0x0800
    csrs mstatus, t0
    mret                                 # -> S-mode

s_done:                                   # back in M after the S-mode part
    csrw satp, zero
    j pass

    # ---------------- S-mode part
s_code:
    # ---- 10: load runs into an unmapped page
    li gp, 10
    li t1, 64
    vsetvli t0, t1, e8, m2, tu, mu       # v8,v9 = 64 bytes
    vmv.v.i v8, 0
    la a3, pg_none
    addi a4, a3, -32
    li s1, 13
    mv s2, a3                            # mtval = first byte of the unmapped page
    li s4, 1
    la s5, fix10
    vle8.v v8, (a4)
    li t0, -1
    bne s1, t0, fail
    csrr t0, vstart
    bnez t0, fail
    # all 64 bytes: 1..64
    li t1, 64
    vsetvli t0, t1, e8, m2, tu, mu
    vid.v v12
    vadd.vi v12, v12, 1
    vmsne.vv v16, v8, v12
    vcpop.m t0, v16
    bnez t0, fail

    # ---- 11: store into a read-only page
    li gp, 11
    li t1, 64
    vsetvli t0, t1, e8, m2, tu, mu
    vid.v v8
    vadd.vi v8, v8, 1                    # 1..64
    la a3, pg_ro
    addi a4, a3, -32
    li s1, 15
    mv s2, a3
    li s4, 1
    la s5, fix11
    vse8.v v8, (a4)
    li t0, -1
    bne s1, t0, fail
    vle8.v v12, (a4)
    vmsne.vv v16, v8, v12
    vcpop.m t0, v16
    bnez t0, fail
    ecall

    # ---------------- M-mode fix-ups (called from the trap handler with ra)
fix10:
    csrr t0, vstart
    li t1, 32
    bne t0, t1, fail
    # elements 0..31 must already be loaded (1..32); element 32 not yet (still 0)
    li t1, 64
    vsetvli t0, t1, e8, m2, tu, mu       # (does not touch vstart? vsetvli resets it: save and restore)
    csrr t6, vstart
    vmv.x.s t0, v8
    li t1, 1
    bne t0, t1, fail
    vmv.x.s t0, v9                       # element 32 is v9[0]
    bnez t0, fail
    li t0, 32
    csrw vstart, t0                      # restore the restart point
    # map the page
    la t0, pg_none
    li t1, 0x80000000
    sub t1, t0, t1
    srli t1, t1, 12
    slli t1, t1, 3
    la t2, pt_l0
    add t1, t1, t2
    srli t0, t0, 12
    slli t0, t0, 10
    ori t0, t0, RWX
    sd t0, 0(t1)
    sfence.vma
    ret
fix11:
    csrr t0, vstart
    li t1, 32
    bne t0, t1, fail
    # bytes before the page are written (byte 31 = 32), the page itself untouched (0)
    la t0, pg_ro
    lbu t1, -1(t0)
    li t2, 32
    bne t1, t2, fail
    lbu t1, 0(t0)
    bnez t1, fail
    la t0, pg_ro
    li t1, 0x80000000
    sub t1, t0, t1
    srli t1, t1, 12
    slli t1, t1, 3
    la t2, pt_l0
    add t1, t1, t2
    ld t0, 0(t1)
    ori t0, t0, PTE_W
    sd t0, 0(t1)
    sfence.vma
    ret

    .data
    .align 3
buf: .dword 0x0706050403020100, 0x0f0e0d0c0b0a0908
buf2: .zero 64
buf3: .zero 128
    .align 12
pt_root: .zero 4096
pt_l1:   .zero 4096
pt_l0:   .zero 4096
pg_pad:  .zero 4096
pg_none: .zero 4096
pg_pad2: .zero 4096
pg_ro:   .zero 4096
pg_end:  .zero 4096

    .section .tohost, "aw", @progbits
    .align 6
    .globl tohost
tohost: .dword 0
    .align 6
    .globl fromhost
fromhost: .dword 0
