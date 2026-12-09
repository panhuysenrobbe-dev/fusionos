#!/usr/bin/env python3
"""Shrink a failing vdiff body: find the shortest failing prefix (usage: vbisect.py body.S sim)."""
import sys, random, importlib.util, os
sys.argv = [sys.argv[0], "0", "0"] + sys.argv[1:]
body_file, sim = sys.argv[3], sys.argv[4]
spec = importlib.util.spec_from_file_location("vd", os.path.join(os.path.dirname(__file__), "vdiff.py"))
src = open(spec.origin).read().replace("\nmain()\n", "\n")
g = {"__name__": "vd"}; exec(compile(src, "vdiff.py", "exec"), g)
lines = open(body_file).read().splitlines()
def run(body):
    import tempfile
    wd = tempfile.mkdtemp()
    q = os.path.join(wd, "q.S"); open(q, "w").write(g["qemu_prog"](body, g["data_section"](random.Random(7))))
    g["sh"](["riscv64-linux-gnu-gcc", "-march=rv64gcv", "-static", "-nostdlib", q, "-o", q[:-2]])
    exp = g["sh"](g["QEMU"] + [q[:-2]]).stdout
    b = os.path.join(wd, "b.S"); open(b, "w").write(g["bare_prog"](body, g["data_section"](random.Random(7), exp)))
    g["sh"](["riscv64-unknown-elf-gcc", "-march=rv64gcv", "-mabi=lp64", "-nostdlib", "-nostartfiles", "-mcmodel=medany",
             "-Wl,--no-warn-rwx-segments", f"-T{g['RT']}/env/p/link.ld", b, "-o", b[:-2] + ".elf"])
    g["sh"](["riscv64-unknown-elf-objcopy", "-O", "binary", b[:-2] + ".elf", b[:-2] + ".bin"])
    g["sh"](["python3", "tools/bin2hex.py", b[:-2] + ".bin", b[:-2] + ".hex"])
    th = [l.split()[0] for l in g["sh"](["riscv64-unknown-elf-nm", b[:-2] + ".elf"]).stdout.decode().splitlines() if l.endswith(" tohost")][0]
    o = g["sh"]([sim, f"+hex={b[:-2]}.hex", f"+tohost={th}", "+max=2000000"]).stdout.decode()
    return "RESULT PASS" in o, [l for l in o.splitlines() if "RESULT" in l], exp
lo, hi = 0, len(lines)
assert not run("\n".join(lines))[0]
while hi - lo > 1:
    mid = (lo + hi) // 2
    if run("\n".join(lines[:mid]))[0]: lo = mid
    else: hi = mid
print("shortest failing prefix ends with line", hi, ":", lines[hi - 1])
print("\n".join(lines[:hi]))
ok, res, exp = run("\n".join(lines[:hi])); print(res)
