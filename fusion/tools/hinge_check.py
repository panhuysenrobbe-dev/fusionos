#!/usr/bin/env python3
"""Check a hinge_test run: every HINGE reading against the exact sensor + register arithmetic, and the decoded I2C
traffic (passive bus monitor in the testbench) for framing, addresses, ACKs and Fast-mode Plus timing.
   hinge_check.py LOG [mount=1234]"""
import re, sys
t = open(sys.argv[1]).read(); mount = int(sys.argv[2]) if len(sys.argv) > 2 else 1234
ok = True; why = []
def expect(x100):                                  # sensor: 12-bit angle of the magnet; chip: (d*36000+2048)>>12
    raw = (mount + (x100 * 4096 + 18000) // 36000) % 4096
    d = (raw - mount) % 4096
    v = (d * 36000 + 2048) >> 12
    if v > 18000: v = 0 if d >= 3072 else 18000
    return v, (v + 50) // 100
H = [(int(a), int(b), int(c)) for a, b, c in re.findall(r"HINGE set=(\d+) read=(\d+) deg=(\d+)", t)]
for s_, r, d in H:
    if (r, d) != expect(s_): ok = False; why.append(f"set {s_}: read {r}/{d}, expected {expect(s_)}")
# I2C traffic: polls are S 6C+ 0B+ Sr 6D+ b+ b+ b+ b+ b- P ; manual reads S 6C+ rr+ Sr 6D+ .. P ; 0x37 NACKs
tx = re.findall(r"I2CTX (.*?) P", t)
polls = [x for x in tx if re.fullmatch(r"S 6c\+ 0b\+ Sr 6d\+ (..\+ ){4}..- ?", x + " ")]
nack = [x for x in tx if x.startswith("S 6e-")]
for x in polls:
    b = [int(v, 16) for v in re.findall(r"(..)[+-]", x)[3:]]
    if (b[1] & 0xF0) or (b[3] & 0xF0) or (b[1], b[2]) != (b[3], b[4]): ok = False; why.append("raw angle != angle in " + x)
m = re.search(r"I2CMON transfers=(\d+) bytes=(\d+) framing_errors=(\d+) min_scl_low=(\d+) min_scl_high=(\d+) min_data_setup=(\d+)", t)
if not m: print("hinge_check: no I2C monitor summary in the log (run the simulator with +i2c) -> FAIL"); sys.exit(1)
n_tx, n_b, ferr, lo, hi, su = map(int, m.groups())
# Fast-mode Plus (I2C spec UM10204): tLOW >= 500 ns, tHIGH >= 260 ns, tSU;DAT >= 50 ns; 1 clock = 1 ns
if ferr or lo < 500 or hi < 260 or su < 50: ok = False; why.append(f"bus: framing {ferr}, low {lo}, high {hi}, setup {su}")
if len(nack) != 1: ok = False; why.append(f"expected one NACKed transfer, saw {len(nack)}")
if len(polls) < 2 * len(H): ok = False; why.append(f"only {len(polls)} well-formed hinge polls")
if "HINGE TEST PASS" not in t: ok = False; why.append("test did not pass")
print(f"hinge_check: {len(H)} readings exact, {len(polls)}/{len(tx)} transfers are well-formed polls, NACK test {len(nack)}, "
      f"bus timing low {lo} high {hi} setup {su} clocks (Fm+ needs 500/260/50) -> {'PASS' if ok else 'FAIL'}")
for w in why[:8]: print("  ", w)
sys.exit(0 if ok else 1)
