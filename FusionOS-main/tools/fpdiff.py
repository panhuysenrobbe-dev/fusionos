#!/usr/bin/env python3
"""Differential random testing of the FP path: the same random RV64GC program runs on several cores
(in-order and out-of-order); the final x registers, f registers, fcsr and memory must match exactly.

Programs mix FP arithmetic in every rounding mode, int<->FP moves and conversions, FP/int loads and
stores (including misaligned ones), data-dependent branches that mispredict (so speculative FP work
gets squashed), divides/square roots and fcsr/frm changes.

usage: fpdiff.py N_PROGRAMS SEED sim1 [sim2 ...]
"""
import os, random, subprocess, sys
from concurrent.futures import ThreadPoolExecutor

CC = "riscv64-unknown-elf-"
XR = [f"x{i}" for i in range(5, 26)]            # working integer registers (x26 loop, x27 buffer base)
FR = [f"f{i}" for i in range(32)]
RM = ["rne", "rtz", "rdn", "rup", "rmm", "dyn"]

def gen(seed, nins=260, loops=3, vm=False):
    r = random.Random(seed); L = []
    a = L.append
    x = lambda: r.choice(XR); f = lambda: r.choice(FR)
    rm = lambda: r.choice(RM)
    def special64():
        return r.choice([0, 1 << 63, 0x7FF0000000000000, 0xFFF0000000000000, 0x7FF8000000000000, 0x7FF4000000000000,
                         0x0000000000000001, 0x000FFFFFFFFFFFFF, 0x0010000000000000, 0x3FF0000000000000, 0xBFF0000000000000,
                         0x7FEFFFFFFFFFFFFF, 0xFFFFFFFF7F800000, 0xFFFFFFFF00000001, 0xFFFFFFFF3F800000, 0xFFFFFFFF7FC00000,
                         0x00000000_3F800000, r.getrandbits(64), r.getrandbits(64), (0xFFFFFFFF << 32) | r.getrandbits(32),
                         0x4000000000000000 | r.getrandbits(52), 0x3E00000000000000 | r.getrandbits(52)])
    for reg in XR: a(f"  li {reg}, {r.choice([r.getrandbits(64), r.getrandbits(12), -r.getrandbits(20), r.getrandbits(40)]) & ((1 << 64) - 1)}")
    for i in range(32):
        a(f"  li t0, {special64()}"); a(f"  fmv.d.x f{i}, t0")
    for reg in XR: a(f"  li {reg}, {r.choice([r.getrandbits(64), r.getrandbits(12), -r.getrandbits(20), r.getrandbits(33)]) & ((1 << 64) - 1)}")
    a("  li t0, 0"); a("  fsflags x0")
    a(f"  li x26, {loops}")
    a("1:")
    lbl = [0]
    def op():
        k = r.random()
        if k < 0.30:      # FP arithmetic
            p = r.choice(["s", "d"]); o = r.choice(["fadd", "fsub", "fmul", "fdiv", "fsqrt", "fmadd", "fmsub", "fnmsub", "fnmadd", "fmin", "fmax", "fsgnj", "fsgnjn", "fsgnjx"])
            if o == "fsqrt": return f"  fsqrt.{p} {f()}, {f()}, {rm()}"
            if o in ("fadd", "fsub", "fmul", "fdiv"): return f"  {o}.{p} {f()}, {f()}, {f()}, {rm()}"
            if o.startswith("fm") and o not in ("fmin", "fmax") or o.startswith("fn"): return f"  {o}.{p} {f()}, {f()}, {f()}, {f()}, {rm()}"
            return f"  {o}.{p} {f()}, {f()}, {f()}"
        if k < 0.42:      # FP -> int
            p = r.choice(["s", "d"]); o = r.random()
            if o < 0.3: return f"  {r.choice(['feq', 'flt', 'fle'])}.{p} {x()}, {f()}, {f()}"
            if o < 0.45: return f"  fclass.{p} {x()}, {f()}"
            if o < 0.6: return f"  fmv.x.{'w' if p == 's' else 'd'} {x()}, {f()}"
            return f"  fcvt.{r.choice(['w', 'wu', 'l', 'lu'])}.{p} {x()}, {f()}, {rm()}"
        if k < 0.52:      # int -> FP, FP <-> FP
            p = r.choice(["s", "d"]); o = r.random()
            if o < 0.4:
                kd = r.choice(['w', 'wu', 'l', 'lu'])
                return f"  fcvt.{p}.{kd} {f()}, {x()}" + ("" if p == "d" and kd in ("w", "wu") else f", {rm()}")
            if o < 0.7: return f"  fmv.{'w' if p == 's' else 'd'}.x {f()}, {x()}"
            return f"  fcvt.s.d {f()}, {f()}, {rm()}" if p == "s" else f"  fcvt.d.s {f()}, {f()}"
        if k < 0.68:      # memory: buffer at x27, 256 bytes; some misaligned
            o = r.choice(["fld", "fsd", "flw", "fsw", "ld", "sd", "lw", "sw", "fld", "fsd"])
            sz = {"fld": 8, "fsd": 8, "ld": 8, "sd": 8}.get(o, 4)
            off = r.randrange(0, 256 - 8, sz) if r.random() < 0.85 else r.randrange(1, 240)
            reg = f() if o[0] == "f" else x()
            return f"  {o} {reg}, {off}(x27)"
        if k < 0.80:      # integer
            o = r.choice(["add", "sub", "xor", "and", "or", "sll", "srl", "sra", "addw", "subw", "mul", "mulh", "div", "remu", "divw"])
            return f"  {o} {x()}, {x()}, {x()}"
        if vm and k < 0.83:  # access through a supervisor-only mapping: faults when executed (often on a wrong path)
            o = r.choice(["ld", "sd", "lw", "fld", "fsd", "sw"]); sz = 8 if o in ("ld", "sd", "fld", "fsd") else 4
            reg = f() if o[0] == "f" else x()
            return f"  {o} {reg}, {r.randrange(0, 240, sz)}(x28)"
        if k < 0.92:      # data-dependent forward branch over a few instructions (mispredicts)
            lbl[0] += 1; n = lbl[0]
            body = [op_simple() for _ in range(r.randint(1, 4))]
            return "\n".join([f"  {r.choice(['blt', 'bge', 'bltu', 'bgeu', 'beq', 'bne'])} {x()}, {x()}, 9{n}f"] + body + [f"9{n}:"])
        if k < 0.96:      # fcsr traffic (serialising)
            o = r.random()
            if o < 0.4: return f"  fsrmi {r.randint(0, 4)}"
            if o < 0.7: return f"  frflags {x()}"
            return f"  frcsr {x()}"
        return f"  fdiv.d {f()}, {f()}, {f()}, {rm()}"
    def op_simple():
        while True:
            s = op()
            if "\n" not in s: return s
    for _ in range(nins): a(op())
    a("  addi x26, x26, -1"); a("  bnez x26, 1b")
    # signature: x5..x25, f0..f31, fcsr, buffer
    a("  la t0, sig")
    for i, reg in enumerate(XR[1:]): a(f"  sd {reg}, {8 * i}(t0)")          # x6..x25 (x5 = t0 used as pointer)
    for i in range(32): a(f"  fsd f{i}, {8 * (20 + i)}(t0)")
    a("  frcsr t1"); a(f"  sd t1, {8 * 52}(t0)")
    a(f"  sd x29, {8 * 53}(t0)")                                         # trap record (paging mode)
    return "\n".join(L)

WRAP = r"""
    .section .text.start
    .globl _start
_start:
    csrr  t0, mhartid
1:  bnez  t0, 1b
    la    sp, _stack_top
    li    t0, 0x6000              # FS = Dirty
    csrs  mstatus, t0
    la    x27, buf
    j     body
body:
%BODY%
    # print signature (53 dwords + 32 buffer dwords) as hex, then power off
    la    s0, sig
    li    s1, 85
    li    s2, 0x10000000
2:  ld    s3, 0(s0)
    li    s4, 60
3:  srl   s5, s3, s4
    andi  s5, s5, 15
    la    s6, hexd
    add   s5, s5, s6
    lbu   s5, 0(s5)
    sw    s5, 0(s2)
    addi  s4, s4, -4
    bgez  s4, 3b
    li    s5, 10
    sw    s5, 0(s2)
    addi  s0, s0, 8
    addi  s1, s1, -1
    bnez  s1, 2b
    li    s5, 0
    sw    s5, 4(s2)
4:  j     4b
    .data
    .align 6
sig:  .zero 424
buf:  .zero 264
hexd: .ascii "0123456789abcdef"
"""

WRAP_VM = r"""
    .section .text.start
    .globl _start
_start:
    csrr  t0, mhartid
1:  bnez  t0, 1b
    la    t0, mtrap
    csrw  mtvec, t0
    li    t0, -1
    csrw  pmpaddr0, t0
    li    t0, 0x1F
    csrw  pmpcfg0, t0
    # Sv39: 1 GB user page VA 0x80000000 -> PA 0x80000000 (the whole image), and a supervisor-only alias at
    # VA 0x40000000 -> PA 0x80000000 that user code faults on
    la    t0, ptroot
    li    t1, 0x200000DF
    sd    t1, 16(t0)
    li    t1, 0x200000CF
    sd    t1, 8(t0)
    srli  t0, t0, 12
    li    t1, 8 << 60
    or    t0, t0, t1
    csrw  satp, t0
    sfence.vma
    li    t0, 0x6000
    csrs  mstatus, t0             # FS = Dirty
    li    t0, 0x1800
    csrc  mstatus, t0             # MPP = U
    la    x27, buf
    la    x28, buf
    li    t0, 0x40000000
    sub   x28, x28, t0            # supervisor-only alias of the buffer
    li    x29, 0
    la    t0, body
    csrw  mepc, t0
    mret
mtrap:                            # record (cause, faulting offset), skip the instruction, back to U
    csrr  x30, mcause
    li    x31, 8
    beq   x30, x31, done
    slli  x29, x29, 5
    add   x29, x29, x30
    csrr  x30, mtval
    add   x29, x29, x30
    csrr  x30, mepc
    lhu   x31, 0(x30)
    andi  x31, x31, 3
    addi  x30, x30, 2
    li    t6, 3
    bne   x31, t6, 2f
    addi  x30, x30, 2
2:  csrw  mepc, x30
    mret
body:
%BODY%
    ecall
done:
    la    s0, sig
    li    s1, 86
    li    s2, 0x10000000
2:  ld    s3, 0(s0)
    li    s4, 60
3:  srl   s5, s3, s4
    andi  s5, s5, 15
    la    s6, hexd
    add   s5, s5, s6
    lbu   s5, 0(s5)
    sw    s5, 0(s2)
    addi  s4, s4, -4
    bgez  s4, 3b
    li    s5, 10
    sw    s5, 0(s2)
    addi  s0, s0, 8
    addi  s1, s1, -1
    bnez  s1, 2b
    li    s5, 0
    sw    s5, 4(s2)
4:  j     4b
    .data
    .align 12
ptroot: .zero 4096
    .align 6
sig:  .zero 432
buf:  .zero 264
hexd: .ascii "0123456789abcdef"
"""

VM = False
NSIG = 85
def build(i, seed, out):
    src = (WRAP_VM if VM else WRAP).replace("%BODY%", gen(seed, vm=VM))
    d = f"{out}/p{i}"; open(d + ".S", "w").write(src)
    subprocess.run([CC + "gcc", "-march=rv64gc_zicsr", "-mabi=lp64d", "-nostdlib", "-mcmodel=medany", "-Tsw/link.ld", "-Wl,--no-warn-rwx-segments",
                    d + ".S", "-o", d + ".elf"], check=True)
    subprocess.run([CC + "objcopy", "-O", "binary", d + ".elf", d + ".bin"], check=True)
    subprocess.run(["python3", "tools/bin2hex.py", d + ".bin", d + ".hex"], check=True)
    return d + ".hex"

def run(sim, hexf):
    o = subprocess.run([sim, f"+hex={hexf}", "+max=5000000"], capture_output=True, text=True, errors="replace", timeout=600).stdout
    sig = [l.strip() for l in o.splitlines() if len(l.strip()) == 16 and all(c in "0123456789abcdef" for c in l.strip())]
    cyc = next((l for l in o.splitlines() if l.startswith("STAT hart=0")), "")
    return sig, cyc

if __name__ == "__main__":
    args = sys.argv[1:]
    if args[0] == "--vm": VM, NSIG, args = True, 86, args[1:]
    n, seed, sims = int(args[0]), int(args[1]), args[2:]
    out = "build/fpdiff"; os.makedirs(out, exist_ok=True)
    hexes = [build(i, seed * 1000 + i, out) for i in range(n)]
    bad = 0
    def job(h): return h, [run(s, h) for s in sims]
    with ThreadPoolExecutor(os.cpu_count()) as ex:
        for h, res in ex.map(job, hexes):
            sigs = [r[0] for r in res]
            ok = len(sigs[0]) == NSIG and all(s == sigs[0] for s in sigs)
            if not ok:
                bad += 1
                print("MISMATCH", h, [len(s) for s in sigs])
                for k in range(NSIG):
                    vals = [s[k] if k < len(s) else "-" for s in sigs]
                    if len(set(vals)) > 1: print("   word", k, vals)
    print(f"fpdiff: {n} random programs x {len(sims)} cores, {bad} mismatches")
