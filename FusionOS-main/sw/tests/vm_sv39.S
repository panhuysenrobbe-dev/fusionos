# Directed test: Sv39 virtual memory. Pass: tohost = 1. Fail: tohost = (test << 1) | 1.
# All traps go to M. Protocol: s1 = expected mcause, s2 = expected mtval (-2 = don't check), s3 = expected mepc,
# s4 = M-mode resume address. U-mode code runs from a user alias of the image at +0x40000000; S-mode code runs
# from a supervisor gigapage at VA = PA; a second supervisor gigapage maps the image at 0xFFFFFFFF80000000.
# A snippet that should have trapped but did not executes ebreak (unexpected cause -> fail).

#define PTE_V 0x01
#define PTE_R 0x02
#define PTE_W 0x04
#define PTE_X 0x08
#define PTE_U 0x10
#define PTE_A 0x40
#define PTE_D 0x80
#define MPP   0x1800
#define UOFF  0x40000000

#define LEAF(base, idx, page, flags)  la t0, page; srli t0, t0, 12; slli t0, t0, 10; ori t0, t0, flags; sd t0, (idx)*8(base)
#define PTR(base, idx, tbl)           la t0, tbl;  srli t0, t0, 12; slli t0, t0, 10; ori t0, t0, PTE_V; sd t0, (idx)*8(base)
#define UADDR(r, label)               la r, label; li t6, UOFF; add r, r, t6
#define TO_U(target)                  csrw mepc, target; li t0, MPP; csrc mstatus, t0; mret
#define TO_S(target)                  csrw mepc, target; li t0, MPP; csrc mstatus, t0; li t0, 0x800; csrs mstatus, t0; mret
#define EXPECT(cause, tval, epc, resume)  li s1, cause; li s2, tval; mv s3, epc; la s4, resume

    .section .text.init
    .globl _start
_start:
    j reset
    .align 2
mtrap:
    csrr t0, mcause
    bne t0, s1, fail
    li t1, -2
    beq s2, t1, 1f
    csrr t0, mtval
    bne t0, s2, fail
1:  csrr t0, mepc
    bne t0, s3, fail
    li s1, -1
    li t0, MPP
    csrs mstatus, t0
    csrw mepc, s4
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
    li t0, -1
    csrw pmpaddr0, t0
    li t0, 0x1F                          # PMP entry 0: NAPOT, everything, RWX
    csrw pmpcfg0, t0
    # ---------------- page tables
    la a0, pt_root
    la a1, pt_l1
    la a2, pt_l0
    PTR(a0, 0, pt_l1)
    li t0, 0x20000000 | PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D            # 1 GB: VA 0x80000000 -> PA 0x80000000 (S)
    sd t0, 2*8(a0)
    li t0, 0x20000000 | PTE_V | PTE_R | PTE_W | PTE_X | PTE_U | PTE_A | PTE_D    # 1 GB: VA 0xC0000000 -> PA 0x80000000 (U)
    sd t0, 3*8(a0)
    li t0, 0x20000000 | PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D            # 1 GB: VA 0xFFFFFFFF80000000 (S, kernel-style)
    li t1, 510*8
    add t1, a0, t1
    sd t0, 0(t1)
    PTR(a1, 0, pt_l0)
    li t0, 0x20000000 | PTE_V | PTE_R | PTE_W | PTE_U | PTE_A | PTE_D            # 2 MB: VA 0x200000 -> PA 0x80000000 (U)
    sd t0, 1*8(a1)
    li t0, 0x20000400 | PTE_V | PTE_R | PTE_U | PTE_A                            # 2 MB leaf with a misaligned PPN
    sd t0, 2*8(a1)
    LEAF(a2, 1, pg1, PTE_V | PTE_R | PTE_W | PTE_U | PTE_A | PTE_D)
    LEAF(a2, 2, pg2, PTE_V | PTE_R | PTE_W | PTE_D)                              # A = 0
    LEAF(a2, 3, pg3, PTE_V | PTE_R | PTE_W | PTE_U | PTE_A)                      # D = 0
    LEAF(a2, 4, codeA, PTE_V | PTE_R | PTE_X | PTE_U | PTE_A)
    LEAF(a2, 5, codeB, PTE_V | PTE_R | PTE_X | PTE_U | PTE_A)                    # physically BELOW codeA
    LEAF(a2, 6, codeC, PTE_V | PTE_R | PTE_X | PTE_U | PTE_A)                    # VA 0x7000 left unmapped
    LEAF(a2, 8, pgS, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)                      # supervisor-only page
    LEAF(a2, 9, pgX, PTE_V | PTE_X | PTE_U | PTE_A)                              # execute-only user page
    # ---------------- code for the page-straddle tests: 'addi a5, a5, 0x123' = 0x12378793 split over two pages
    la t0, codeA
    li t1, 0xFFE
    add t0, t0, t1
    li t1, 0x8793
    sh t1, 0(t0)
    la t0, codeB
    li t1, 0x1237
    sh t1, 0(t0)
    li t1, 0x0073
    sh t1, 2(t0)
    sh zero, 4(t0)                       # ecall at VA 0x5002
    la t0, codeC
    li t1, 0xFFE
    add t0, t0, t1
    li t1, 0x8793
    sh t1, 0(t0)                     # second half would be at VA 0x7000: unmapped
    fence.i
    # ---------------- turn on Sv39
    la t0, pt_root
    srli t0, t0, 12
    li t1, 8 << 60
    or t0, t0, t1
    csrw satp, t0
    csrr t1, satp
    li gp, 2
    bne t0, t1, fail
    sfence.vma

    # ---- 3: U-mode instruction straddling two pages that are not contiguous in physical memory
    li gp, 3
    li a5, 0
    li t1, 0x5002
    EXPECT(8, -2, t1, t3_chk)
    li t1, 0x4FFE
    TO_U(t1)
t3_chk:
    li t0, 0x123
    bne a5, t0, fail

    # ---- 4: straddling instruction whose second half is unmapped: fetch page fault, tval = second half
    li gp, 4
    li t1, 0x6FFE
    li s2, 0x7000
    li s1, 12
    mv s3, t1
    la s4, t5
    TO_U(t1)

    # ---- 5: U load from a supervisor page
t5: li gp, 5
    li a0, 0x8000
    UADDR(t1, t5_u)
    EXPECT(13, 0x8000, t1, t6)
    TO_U(t1)
t5_u:
    ld t2, 0(a0)
    ebreak

    # ---- 6: S load from a user page with SUM = 0 -> fault; 7: with SUM = 1 -> works
t6: li gp, 6
    li a0, 0x1000
    la t1, t6_s
    EXPECT(13, 0x1000, t1, t7)
    TO_S(t1)
t6_s:
    ld t2, 0(a0)
    ebreak
t7: li gp, 7
    li t0, 0x40000
    csrs mstatus, t0                     # SUM
    la t1, t7_s
    la t2, t7_ecall
    EXPECT(9, -2, t2, t7_chk)
    TO_S(t1)
t7_s:
    ld a5, 0(a0)
t7_ecall:
    ecall
t7_chk:
    li t0, 0x40000
    csrc mstatus, t0
    li t0, 0x1111
    bne a5, t0, fail

    # ---- 8: U load from an execute-only page -> fault; 9: with MXR = 1 -> works
    li gp, 8
    li a0, 0x9000
    UADDR(t1, t8_u)
    EXPECT(13, 0x9000, t1, t9)
    TO_U(t1)
t8_u:
    ld t2, 0(a0)
    ebreak
t9: li gp, 9
    li t0, 0x80000
    csrs mstatus, t0                     # MXR
    UADDR(t1, t9_u)
    UADDR(t2, t9_ecall)
    EXPECT(8, -2, t2, t9_chk)
    TO_U(t1)
t9_u:
    ld a5, 0(a0)
t9_ecall:
    ecall
t9_chk:
    li t0, 0x80000
    csrc mstatus, t0
    li t0, 0x9999
    bne a5, t0, fail

    # ---- 10: accessed bit clear -> load page fault (software manages A/D)
    li gp, 10
    li a0, 0x2000
    la t1, t10_s
    EXPECT(13, 0x2000, t1, t11)
    TO_S(t1)
t10_s:
    ld t2, 0(a0)
    ebreak

    # ---- 11: dirty bit clear: load works, store -> store page fault
t11:li gp, 11
    li a0, 0x3000
    UADDR(t1, t11_u)
    UADDR(t2, t11_st)
    EXPECT(15, 0x3008, t2, t12)
    TO_U(t1)
t11_u:
    ld a5, 0(a0)
t11_st:
    sd a5, 8(a0)
    ebreak

    # ---- 12: AMO on the same page -> store/AMO page fault
t12:li gp, 12
    li t0, 0x3333
    bne a5, t0, fail
    li a0, 0x3010
    UADDR(t1, t12_u)
    EXPECT(15, 0x3010, t1, t13)
    TO_U(t1)
t12_u:
    amoadd.d t2, a5, (a0)
    ebreak

    # ---- 13: non-canonical address -> load page fault, tval = the address
t13:li gp, 13
    li a0, 0x0000004000000000
    UADDR(t1, t13_u)
    li s1, 13
    mv s2, a0
    mv s3, t1
    la s4, t14
    TO_U(t1)
t13_u:
    ld t2, 0(a0)
    ebreak

    # ---- 14: misaligned access across a page boundary -> load address misaligned
t14:li gp, 14
    li a0, 0x1FFC
    UADDR(t1, t14_u)
    EXPECT(4, 0x1FFC, t1, t15)
    TO_U(t1)
t14_u:
    ld t2, 0(a0)
    ebreak

    # ---- 15: 2 MB page: VA 0x200000 + (mega_data - image base)
t15:li gp, 15
    la a0, mega_data
    li t0, 0x80000000
    sub a0, a0, t0
    li t0, 0x200000
    add a0, a0, t0
    UADDR(t1, t15_u)
    UADDR(t2, t15_ecall)
    EXPECT(8, -2, t2, t15_chk)
    TO_U(t1)
t15_u:
    ld a5, 0(a0)
t15_ecall:
    ecall
t15_chk:
    li t0, 0x2222
    bne a5, t0, fail

    # ---- 16: 2 MB page whose physical page number is misaligned -> page fault
    li gp, 16
    li a0, 0x400000
    UADDR(t1, t16_u)
    EXPECT(13, 0x400000, t1, t17)
    TO_U(t1)
t16_u:
    ld t2, 0(a0)
    ebreak

    # ---- 17: S mode runs code at the kernel-style address 0xFFFFFFFF80000000 + offset
t17:li gp, 17
    la t1, t17_s
    li t0, 0x80000000
    sub t1, t1, t0
    li t0, 0xFFFFFFFF80000000
    add t1, t1, t0
    EXPECT(9, -2, t1, t18)
    TO_S(t1)
t17_s:
    ecall

    # ---- 18: remap VA 0x1000 to another page; after sfence.vma the new page is seen
t18:li gp, 18
    li a0, 0x1000
    UADDR(t1, t18_u)
    UADDR(t2, t18_ecall)
    EXPECT(8, -2, t2, t18_m)
    TO_U(t1)
t18_u:
    ld a5, 0(a0)                         # fills the TLB with the old mapping
t18_ecall:
    ecall
t18_m:
    li t0, 0x1111
    bne a5, t0, fail
    la a2, pt_l0
    LEAF(a2, 1, pg4, PTE_V | PTE_R | PTE_W | PTE_U | PTE_A | PTE_D)
    sfence.vma
    # ---- 19: the load sits in the second issue lane and misses the TLB: replayed, then walked
    li gp, 19
    li a0, 0x1000
    li a1, 0
    UADDR(t1, t19_u)
    UADDR(t2, t19_ecall)
    EXPECT(8, -2, t2, t19_chk)
    TO_U(t1)
    .align 3
t19_u:
    addi a1, a1, 1
    ld a5, 8(a0)
t19_ecall:
    ecall
t19_chk:
    li t0, 0x4444
    bne a5, t0, fail
    li t0, 1
    bne a1, t0, fail

    # ---- 20: U mode jumps into a supervisor page -> instruction page fault
    li gp, 20
    la t1, t20_target                    # VA = PA: the supervisor gigapage
    UADDR(t2, t20_u)
    li s1, 12
    mv s2, t1
    mv s3, t1
    la s4, t21
    TO_U(t2)
t20_u:
    jr t1
t20_target:
    ebreak

t21:
    csrw satp, zero
    j pass

    .data
    .align 12
pt_root: .zero 4096
pt_l1:   .zero 4096
pt_l0:   .zero 4096
codeB:   .zero 4096
pg1:     .dword 0x1111
    .align 12
pg2:     .dword 0x2020
    .align 12
pg3:     .dword 0x3333
    .align 12
codeA:   .zero 4096
codeC:   .zero 4096
pgS:     .dword 0x5555
    .align 12
pgX:     .dword 0x9999
    .align 12
pg4:     .dword 0x4444, 0x4444
    .align 12
mega_data: .dword 0x2222
    .align 6
    .globl tohost
tohost: .dword 0
