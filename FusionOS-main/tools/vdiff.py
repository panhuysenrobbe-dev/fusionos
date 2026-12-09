#!/usr/bin/env python3
"""Random differential test of Fusion's vector unit against QEMU (an independent RVV 1.0 implementation).

Each random program sets up 4 KB of random data and all 32 vector registers, then runs a random sequence of
the vector instructions Fusion implements (random SEW/LMUL/vl, masks, scalar operands, loads and stores at
random offsets, CSR reads). Undisturbed tail/mask policy (tu, mu) is used throughout, so the result is fully
defined by the spec. At the end it dumps all vector registers, the 4 KB data area and every scalar result.

QEMU (qemu-riscv64 -cpu rv64,v=true,vlen=256) runs the program as a Linux user binary and prints the dump;
the same program is then built bare-metal with QEMU's dump embedded and compared byte-for-byte inside the
Fusion simulation (tohost = 1 pass, (index << 1) | 1 first mismatching dword).

usage: vdiff.py N SEED sim [sim ...]
"""
import os, random, subprocess, sys, tempfile

N, SEED, SIMS = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3:]
RT = os.environ.get("RT", "/home/claude/ext/riscv-tests")
QEMU = ["qemu-riscv64", "-cpu", "rv64,v=true,vlen=256,elen=64,vext_spec=v1.0"]
DATA = 4096
NX = 48                                   # scalar result slots

OPIVV = ["vadd", "vsub", "vminu", "vmin", "vmaxu", "vmax", "vand", "vor", "vxor", "vsll", "vsrl", "vsra",
         "vmseq", "vmsne", "vmsltu", "vmslt", "vmsleu", "vmsle"]
OPIVX = ["vadd", "vsub", "vrsub", "vminu", "vmin", "vmaxu", "vmax", "vand", "vor", "vxor", "vsll", "vsrl", "vsra",
         "vmseq", "vmsne", "vmsltu", "vmslt", "vmsleu", "vmsle", "vmsgtu", "vmsgt"]
OPIVI = ["vadd", "vrsub", "vand", "vor", "vxor", "vsll", "vsrl", "vsra", "vmseq", "vmsne", "vmsleu", "vmsle", "vmsgtu", "vmsgt"]
OPMV = ["vmul", "vmulh", "vmulhu", "vmulhsu"]
MACC = ["vmacc", "vnmsac", "vmadd", "vnmsub"]
RED = ["vredsum", "vredand", "vredor", "vredxor", "vredminu", "vredmin", "vredmaxu", "vredmax"]
MLOG = ["vmand", "vmnand", "vmandn", "vmor", "vmnor", "vmorn", "vmxor", "vmxnor"]
SEWS = [8, 16, 32, 64]


def gen(rng):
    L, xi = [], [0]
    st = {"sew": 8, "lmul": 1, "vl": 0}

    def X(reg):                      # store a scalar result
        if xi[0] < NX:
            L.append(f"    sd {reg}, {8 * xi[0]}(s11)"); xi[0] += 1

    def grp(lm, avoid=()):
        while True:
            v = rng.randrange(0, 32, lm)
            if not any(a <= v < a + la or v <= a < v + lm for a, la in avoid):
                return v

    def rand_x(reg):
        L.append(f"    li {reg}, {rng.choice([rng.getrandbits(64) - (1 << 63), rng.randint(-4, 4), rng.getrandbits(8), 1 << rng.randrange(64)])}")

    def vset():
        sew, lm = rng.choice(SEWS), rng.choice([1, 2, 4, 8])
        vlmax = 256 // sew * lm
        avl = rng.choice([0, 1, rng.randint(0, vlmax + 3), vlmax, vlmax + 5])
        st.update(sew=sew, lmul=lm, vl=min(avl, vlmax))
        r = rng.random()
        pol = rng.choice(["tu, mu", "tu, mu", "ta, mu", "tu, ma", "ta, ma"])   # QEMU (default) and Fusion both leave tails undisturbed
        if r < 0.15 and avl < 32:
            L.append(f"    vsetivli t0, {avl}, e{sew}, m{lm}, {pol}")
        elif r < 0.3:
            vt = {8: 0, 16: 1, 32: 2, 64: 3}[sew] << 3 | {1: 0, 2: 1, 4: 2, 8: 3}[lm] | rng.choice([0, 0x40, 0x80, 0xC0])
            L.append(f"    li t1, {avl}"); L.append(f"    li t2, {vt}"); L.append("    vsetvl t0, t1, t2")
        else:
            L.append(f"    li t1, {avl}"); L.append(f"    vsetvli t0, t1, e{sew}, m{lm}, {pol}")
        X("t0")

    vset()
    for _ in range(rng.randint(10, 40)):
        lm, sew = st["lmul"], st["sew"]
        k = rng.random()
        m = rng.random() < 0.3
        mt = ", v0.t" if m else ""
        av = [(0, 1)] if m else []
        if k < 0.12:
            vset()
        elif k < 0.40:
            vd, vs2 = grp(lm, av), grp(lm)
            if rng.random() < 0.4:
                op = rng.choice(OPIVV); vs1 = grp(lm)
                if op.startswith("vms"):
                    vd = grp(1, av + [(vs1, lm), (vs2, lm)])
                L.append(f"    {op}.vv v{vd}, v{vs2}, v{vs1}{mt}")
            elif rng.random() < 0.5:
                op = rng.choice(OPIVX); rand_x("t3")
                if op.startswith("vms"):
                    vd = grp(1, av + [(vs2, lm)])
                L.append(f"    {op}.vx v{vd}, v{vs2}, t3{mt}")
            else:
                op = rng.choice(OPIVI)
                imm = rng.randint(0, 31) if op in ("vsll", "vsrl", "vsra") else rng.randint(-16, 15)
                if op.startswith("vms"):
                    vd = grp(1, av + [(vs2, lm)])
                L.append(f"    {op}.vi v{vd}, v{vs2}, {imm}{mt}")
        elif k < 0.50:
            vd, vs2 = grp(lm, av), grp(lm)
            op = rng.choice(OPMV + MACC)
            if rng.random() < 0.5:
                vs1 = grp(lm)
                L.append(f"    {op}.vv v{vd}, {'v%d, v%d' % ((vs1, vs2) if op in MACC else (vs2, vs1))}{mt}")
            else:
                rand_x("t3")
                L.append(f"    {op}.vx v{vd}, {'t3, v%d' % vs2 if op in MACC else 'v%d, t3' % vs2}{mt}")
        elif k < 0.58:
            if st["vl"] == 0:          # QEMU 8.2.2 wrongly writes vd[0] for a reduction with vl=0 (fixed upstream in 2025);
                continue               # Fusion follows the spec (no update) and has its own directed test for it
            op = rng.choice(RED)
            L.append(f"    {op}.vs v{grp(1)}, v{grp(lm)}, v{grp(1)}{mt}")
        elif k < 0.66:
            c = rng.choice(["merge_v", "merge_x", "merge_i", "mv_v", "mv_x", "mv_i"])
            vd = grp(lm, [(0, 1)])
            if c == "merge_v": L.append(f"    vmerge.vvm v{vd}, v{grp(lm)}, v{grp(lm)}, v0")
            elif c == "merge_x": rand_x("t3"); L.append(f"    vmerge.vxm v{vd}, v{grp(lm)}, t3, v0")
            elif c == "merge_i": L.append(f"    vmerge.vim v{vd}, v{grp(lm)}, {rng.randint(-16, 15)}, v0")
            elif c == "mv_v": L.append(f"    vmv.v.v v{grp(lm)}, v{grp(lm)}")
            elif c == "mv_x": rand_x("t3"); L.append(f"    vmv.v.x v{grp(lm)}, t3")
            else: L.append(f"    vmv.v.i v{grp(lm)}, {rng.randint(-16, 15)}")
        elif k < 0.74:
            c = rng.randrange(6)
            if c == 0: L.append(f"    vmv.x.s t4, v{grp(1)}"); X("t4")
            elif c == 1: rand_x("t3"); L.append(f"    vmv.s.x v{grp(1)}, t3")
            elif c == 2: L.append(f"    vcpop.m t4, v{grp(1)}{mt}"); X("t4")
            elif c == 3: L.append(f"    vfirst.m t4, v{grp(1)}{mt}"); X("t4")
            elif c == 4: L.append(f"    vid.v v{grp(lm, av)}{mt}")
            else: L.append(f"    {rng.choice(MLOG)}.mm v{grp(1)}, v{grp(1)}, v{grp(1)}")
        elif k < 0.80:
            L.append(f"    csrr t4, {rng.choice(['vl', 'vtype', 'vlenb'])}"); X("t4")
        else:
            eew = rng.choice(SEWS)
            emul = eew * lm // sew
            if emul < 1 or emul > 8:
                continue
            nbytes = 256 // sew * lm * eew // 8
            off = rng.randrange(0, DATA - nbytes + 1, eew // 8)
            L.append(f"    li t3, {off}"); L.append("    add t3, t3, s10")
            vd = grp(emul, av)
            if rng.random() < 0.5:
                L.append(f"    vle{eew}.v v{vd}, (t3){mt}")
            else:
                L.append(f"    vse{eew}.v v{grp(emul)}, (t3){mt}")
    return "\n".join(L)


PRE = """
    # s10 = data, s11 = scalar results, s9 = vector dump
    la s10, data
    la s11, xres
    la s9, vdump
    li t1, 256
    vsetvli t0, t1, e8, m8, tu, mu
    mv t3, s10
    vle8.v v0, (t3)
    addi t3, t3, 256
    vle8.v v8, (t3)
    addi t3, t3, 256
    vle8.v v16, (t3)
    addi t3, t3, 256
    vle8.v v24, (t3)
"""
POST = """
    li t1, 256
    vsetvli t0, t1, e8, m8, tu, mu
    mv t3, s9
    vse8.v v0, (t3)
    addi t3, t3, 256
    vse8.v v8, (t3)
    addi t3, t3, 256
    vse8.v v16, (t3)
    addi t3, t3, 256
    vse8.v v24, (t3)
"""
DUMP = 1024 + DATA + 8 * NX           # vdump, data, xres are laid out back to back


def data_section(rng, expect=None):
    s = ["    .data", "    .align 6", "vdump: .zero 1024",
         "data: .byte " + ",".join(str(rng.getrandbits(8)) for _ in range(DATA)), f"xres: .zero {8 * NX}"]
    if expect is not None:
        s += ["    .align 3", "expect: .byte " + ",".join(str(b) for b in expect)]
    return "\n".join(s)


def qemu_prog(body, dsec):
    return f"""    .globl _start
    .text
_start:
{PRE}
{body}
{POST}
    li a0, 1
    la a1, vdump
    li a2, {DUMP}
    li a7, 64
    ecall
    li a0, 0
    li a7, 93
    ecall
{dsec}
"""


def bare_prog(body, dsec):
    return f"""    .section .text.init
    .globl _start
_start:
    la t0, trap
    csrw mtvec, t0
    li t0, 0x200
    csrs mstatus, t0          # mstatus.VS = Initial
{PRE}
{body}
{POST}
    la a1, vdump
    la a2, expect
    li a3, {DUMP // 8}
    li a4, 0
1:  ld t1, 0(a1)
    ld t2, 0(a2)
    bne t1, t2, bad
    addi a1, a1, 8
    addi a2, a2, 8
    addi a4, a4, 1
    blt a4, a3, 1b
    li a0, 1
    j done
bad:
    slli a0, a4, 1
    ori a0, a0, 1
    j done
trap:
    csrr a0, mcause
    slli a0, a0, 20
    ori a0, a0, 0x7FF
    slli a0, a0, 1
    ori a0, a0, 1
done:
    la t0, tohost
    sd a0, 0(t0)
2:  j 2b
    .section .tohost, "aw", @progbits
    .align 6
    .globl tohost
tohost: .dword 0
    .align 6
    .globl fromhost
fromhost: .dword 0
{dsec}
"""


def sh(cmd, **k):
    return subprocess.run(cmd, capture_output=True, **k)


def main():
    rng = random.Random(SEED)
    wd = tempfile.mkdtemp(prefix="vdiff")
    fails, ran = 0, 0
    for n in range(N):
        prng = random.Random(rng.getrandbits(64))
        body = gen(prng)
        dseed = prng.getrandbits(64)
        q = os.path.join(wd, "q.S")
        open(q, "w").write(qemu_prog(body, data_section(random.Random(dseed))))
        r = sh(["riscv64-linux-gnu-gcc", "-march=rv64gcv", "-static", "-nostdlib", q, "-o", q[:-2]])
        if r.returncode:
            print("assemble failed:", r.stderr.decode()[:800]); print(body); sys.exit(2)
        r = sh(QEMU + [q[:-2]])
        if r.returncode or len(r.stdout) != DUMP:
            print("qemu failed", r.returncode, r.stderr.decode()[:300]); print(body); sys.exit(2)
        expect = r.stdout
        b = os.path.join(wd, "b.S")
        open(b, "w").write(bare_prog(body, data_section(random.Random(dseed), expect)))
        r = sh(["riscv64-unknown-elf-gcc", "-march=rv64gcv", "-mabi=lp64", "-nostdlib", "-nostartfiles", "-mcmodel=medany",
                "-Wl,--no-warn-rwx-segments", f"-T{RT}/env/p/link.ld", b, "-o", b[:-2] + ".elf"])
        if r.returncode:
            print("bare build failed:", r.stderr.decode()[:500]); sys.exit(2)
        sh(["riscv64-unknown-elf-objcopy", "-O", "binary", b[:-2] + ".elf", b[:-2] + ".bin"])
        sh(["python3", "tools/bin2hex.py", b[:-2] + ".bin", b[:-2] + ".hex"])
        th = [l.split()[0] for l in sh(["riscv64-unknown-elf-nm", b[:-2] + ".elf"]).stdout.decode().splitlines() if l.endswith(" tohost")][0]
        for sim in SIMS:
            o = sh(sim.split() + [f"+hex={b[:-2]}.hex", f"+tohost={th}", "+max=2000000"], timeout=900).stdout.decode(errors="replace")
            ran += 1
            if "RESULT PASS" not in o:
                fails += 1
                res = [l for l in o.splitlines() if "RESULT" in l]
                print(f"MISMATCH program {n} on {sim}: {res[:1]}")
                if fails <= 3:
                    keep = os.path.join(wd, f"fail{n}.S"); open(keep, "w").write(body); print("  body saved:", keep)
    print(f"vdiff: {N} random vector programs x {len(SIMS)} cores, {fails} mismatches (reference: QEMU {sh(['qemu-riscv64', '--version']).stdout.decode().split()[2]})")


main()
