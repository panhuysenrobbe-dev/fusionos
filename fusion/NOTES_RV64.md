# RV64 work log (Fusion F3 -> F4)

Goal stated by the user: a chip that beats A20 Pro, Snapdragon 8 Elite Extreme Gen 6 and Xiaomi XRING O3 on all
benchmarks. Honest position: impossible here (no fab, ~1000x fewer transistors, ~4x lower clock), but every step
moves toward it. Order: RV64 -> FPU (F/D) -> MMU + S-mode (boot Linux, then real benchmarks can run).

## Done (all verified)
- `tools/build_isa64.sh` -> build/isa64: 173 official rv64 tests (rv64ui/um/ua plain + -c, rv64uc)
- `rtl/fx_rvc.v` parameter XLEN: RV64C (c.ld/sd/ldsp/sdsp, c.addiw, c.addw/subw, 6-bit shifts).
  Verified vs GNU objdump: 32,045 exact + 6,144 pc-relative, only c.addi16sp imm=0 differs (spec-reserved).
  Harness: /tmp/rvc64 (tb.v, cmp.py, objdump -M numeric).
- `rtl/fx_dec.v` parameter XLEN: ld/lwu/sd, OP-IMM-32, OP-32 (+mulw/divw...), 6-bit shamt legality, AMO .d; output `w`.
- `rtl/fx_exu.v` parameter XLEN: 64-bit ALU, word ops (sign-extended), PC stays 32-bit (zero-extended as a value).
- RV32 regression after these: OoO, in-order Super, Eff all 121/121; Icarus compiles.
- fx_ooo and fx_core exu instances tied `.w(1'b0)` for now.

## Done in this round (2026-11-25)
- fx_core XLEN: 173/173 rv64 on Super/Perf/Eff (Verilator), Eff Icarus, Eff+caches; RV32 unchanged (12,295,803 ticks).
- fx_fabric m_lock + dword reservations; soc wiring (cm_lock through L1D); FX_RV64 define.
- bugs found: fx_rvc instance u_rvc0 missed the XLEN param; sraw/sraiw signedness (separate signed wire).
- soc_test trap handler: mcause read as unsigned long (bit 63 = interrupt on RV64). RV64 SoC 25/25.
- CoreMark RV64 (sw/coremark Makefile ABI/XFLAGS vars, ee_ptr_int unsigned long): 15.15M / 22.03M / 26.05M ticks.

## Done: 64-bit crossbar (see README). Next: fx_ooo XLEN 64, then FPU, then MMU/S-mode.
## User: wants to combine this chip with their Rust OS fusionOS (Kimi-built, likely ARM64 now). Needs the code (GitHub or zip).

## Next (old list below kept for reference)
- widen crossbar data to 64 bits (removes the RV64 penalty); convert fx_ooo to XLEN 64.
- fx_core XLEN param (default 32): rf/forwarding/de/em/mw regs XLEN; decoder w -> exu .w(deA_w);
  mul/div 64-bit + W variants; CSRs XLEN (misa MXL=2, mcause irq bit XLEN-1, counters full 64);
  LSU: up to 8-byte accesses = up to 3 word transfers (misaligned), lwu/ld;
  AMO .D / LR.D / SC.D: fabric is 32-bit -> needs bus lock or 64-bit AMO support in fx_fabric.
- fx_soc: `FX_RV64` define -> XLEN=64 for in-order cores; tb/tohost unchanged.
- run build/isa64 suite (173) in Verilator + Icarus; CoreMark rv64; SoC test rv64.

## 2026-11-25 evening: OoO RV64 done, X1 started
- fx_ooo XLEN/DW params: RV64 173/173 (VL, Icarus, cached), RV32 cycle-identical; full 10-core all-64-bit SoC 25/25.
  CoreMark RV64 OoO: build/coremark_rv64imac_i80.hex -> 15,408,290 ticks (5.19/MHz).
- F3 published (artifact 75f09f3b..., version 1795626073-b212), zip sent. 3,222/3,222 checks.
- X1 = build defines in build/x1_defines.txt:
  -DFX_X1 -DFX_RV64 -DFX_OOO -DFX_CACHE -DNX=4 -DNP=6 -DNE=0 -DFX_RAM_WORDS=262144 -DFX_NPU_PE=16 -DFX_GPU_W=320 -DFX_GPU_H=240
  (FX_X1: Perf cores dual-issue + caches 32/16/8 KB). SW: sw/link_x1.ld (1 MB), soc_test built with -DFB_W=320 -DFB_H=240
  -> build/soc_test_x1.hex. X1 SoC test 25/25 after fixes:
  * fx_gpu: addr port 20 bits (VRAM window 1 MB, s_gpum decode io_addr[31:20]==0x120), pidx/prow/sidx 20 bits
  * fx_npu: C buffer PE banks (was 8 hard-coded), next-tile rowK/rowN += K*PE/N*PE (was <<3), vrows/vcols 5 bits
- TODO X1: isa64 on X1 Prime/Perf builds (+Icarus), CoreMark Prime/Perf, F3 regression after NPU/GPU edits,
  ASAP7 synth of RV64 OoO + RV64 dual in-order (areas, delays), X1 section in dashboard (replace concept stack tab
  with verified X1 + projected PPA at N3E/N2 + folding), zip + publish.

## 2026-11-25 night: FPU (F + D) done on every core, F3 and X1
- rtl/fx_fpu.v (FX_FPU, RV64 only): unpack -> exact op -> one rounding routine (fround). FMA path also does
  add (a*1+b) and mul (no addend). Div/sqrt: radix-2, DIVB=2 bits/clk, 56 bits, 31 clks. Others: multicycle
  latency counter on latched operands (FMA 3+1, cvt 2+1, misc 1+1).
- fx_dec FPU param (fp/fpld/fpst/frmu outputs, all complex), fx_rvc FPU param (c.fld/fsd/fldsp/fsdsp).
- fx_core: frf[32], fcsr, mstatus.FS (reset 1), FP ops issue alone in lane A via stall_ex; FP loads write f-regs
  at WB (hazF interlock while an FP load is in EX/MEM); FP result written at ex_fire (precise, nothing younger
  can squash it).
- fx_ooo: FP ops serial (serA via complex); FPU started from the serial unit; FP loads/stores via sf_* path
  (1-2 transfers); interrupts held while an FP op is part-way (fp_hold).
- Verification: isafp 46/46 everywhere (VL+IV); fpref.py + fpx86.c + tb_fpu (VL+IV) 528k vectors 0 wrong;
  mutants 4/4 caught (official suite misses RNE mutant!); soc_test64f / soc_test_x1f 36/36; fpbench checksum
  identical soft vs hard. Bug found on the way: my own soc_test flag checks (compiler moved fdiv across
  fsflags/frflags) -> one asm block per check.
- Speed: OoO 4.7x, Super 7.6x, Perf 12.4x, Eff 14.8x over soft-float; ~0.1 FLOP/clk. OoO slower than Super on FP.
- Next: out-of-order FP issue in fx_ooo (FP rename / FP issue queue), pipelined FPU (1 op/clk), then RVV.

## 2026-11-25 late: out-of-order FP on fx_ooo + radix-16 divider
- fx_ooo: legal FP ops no longer serial. FP rename (fr_v/fr_rob: newest in-flight ROB producer per f-reg),
  8-entry in-order FP queue (tags t1..t3 -> rb_done/rb_fv), pipelined fx_fpu instance (u_fpp, start every clock,
  result through p1/d1/d2 -> 4-clock latency) + divide/sqrt instance (u_fpd, kill on flush). Results in rb_fv,
  frf/fflags written at commit (slot A only; cmB/cmC stop at FP entries). FP ld/st in the LSQ (lq_fp/lq_fps/lq_fr),
  FP store data = frf at commit. Only lane A dispatches FP (B/C stop at FP).
- fx_fpu: kill input; DIVB 2 -> 4 (divide/sqrt 31 -> 16 clocks).
- tools/fpdiff.py: random RV64GC programs, signature compare across cores. 2000 x 4 cores, 0 mismatches.
  OoO mutants: 3/3 observable caught (2 equivalent mutants explained in build/ooo_fp_mutants.json).
- fpbench OoO 692,296 -> 215,472 clocks; pi (SoC, hart 0) 263,814 -> 144,328.
- tools/fp_regress.sh runs everything (takes ~15 min).
- Next: more FP issue width (2 FP pipes, FP in lanes B/C), then RVV; or MMU/S-mode for Linux.

## 2026-11-25 night: Linux step 1 (in-order cores): S/U modes + PMP, FX_SMODE
- fx_core SMODE param (HASS): PW=64 PC (fx_exu PCW param), priv reg, S CSRs, delegation, sret/sfence/wfi (fx_dec SMODE),
  csr_known list (unknown CSRs trap), counter enables, minstret counted at ex_fire (write visible to next instr).
- PMP 8 entries (pmp_ok function, first match, lock, TOR/NA4/NAPOT); fetch xf flags in queue (qr_xf), data dfA in EX,
  lane-B faultB -> redirect to deB_pc + replay1 forces single issue.
- tests: build/isapriv (rv64mi/si) 22/24 (dirty, icache-alias need Sv39); sw/tests/priv_pmp.S 1/1; mutants 3/3.
- Next: Sv39 in fx_core: ITLB/DTLB, page walker over the D port, page faults 12/13/15, satp MODE 8, SUM/MXR, MPRV,
  A/D=0 -> fault (Svade), sfence.vma flush; tests: rv64ui-v-* (riscv-tests env/v) + si-dirty/icache-alias.

## 2026-11-25 late night: Linux step 2 (in-order cores): Sv39
- fx_core: tlb_look/perm_ok/canon functions, it_*/dt_* arrays, walker FSM at the end of the module (w_busy, w_tx,
  w_kill, dfl/ifl fault memos cleared on redirect), ptw_drive muxes the D port (d_ready_m masks MEM).
- fetch: fva = pc or pc+2 (straddle), f_miss stalls fetch, ffault pushes one flagged entry (qr_xpf/qr_xhi) + fhold.
- data: dmissA stalls EX; crossA (page-crossing under paging) -> misaligned 4/6; faultB extended with TLB miss/fault.
- tests: isavm (env/v, needs 1 MB RAM: FX_RAM_WORDS=262144) 110/110; isapriv 24/24; sw/tests/vm_sv39.S; mutants.
- Next: step 3 = same in fx_ooo (64-bit PC in fx_ooo too), then step 4 (PLIC, UART 16550, DT, SBI, Linux).
- LESSON (again): never read module regs inside a function used in a continuous assignment; pass them as
  arguments (pmp_okf/tlb_look/perm_okf with packed state; fx_ooo age_f). Icarus caught it (0/110 vm), Verilator didn't.

## 2026-11-26: Linux step 3: fx_ooo SMODE (privilege, PMP, Sv39, 64-bit PC)
- rb_exc/rb_ecause/rb_tval, xcA commit-time trap; lq_exc; AGU translation (a_*), head fast path (h_ok, second DTLB port);
  serial AMO translation (s_*), fetch translation like fx_core; walker at end of module; CSR state in its own block.
- Bug found by sw/tests/priv_pmp.S test 6: a faulting load committed in slot B -> cmB/cmC stop at rb_exc.
- fpdiff --vm mode (WRAP_VM): U-mode body, S-only alias x28, M handler records cause+tval in x29, skips instruction.
- Next: step 4: PLIC + UART16550 + device tree + SBI firmware + Linux (needs kernel source: check network/allowlist).

## 2026-11-26 morning: Linux step 4 — Linux 6.6.63 boots to user space
- Kernel: gregkh v6.6.63, tinyconfig + 64BIT/MMU/FPU/RISCV_ISA_C/HVC_RISCV_SBI/RISCV_SBI_V01/earlycon/initramfs,
  built with riscv64-linux-gnu- (the bare-metal ld cannot link the vDSO). First build failed: VT + VGA_CONSOLE
  were pulled in and need `screen_info`; disabled.
- fsbi first boot printed nothing: the bare-metal link put a .note section at 0x80000000 and _start at
  0x80000024. Fixed with --build-id=none and /DISCARD/ for notes; build.sh now asserts _start == 0x80000000.
- Kernel came up first time after that: SBI v1.0 detected, earlycon, Sv39 paging, timer, /init.
- init uptime printed "0.42" for 42 ms (no zero padding); fixed.
- Boot to power-off: in-order 60,003,348 clocks, OoO 58,997,624 (15 ms of each is the three sleeps; the
  in-order core spins in the idle loop, so its instret is higher). 36 timer interrupts each.
- Sim speed: ~0.2-0.3 M clocks/s (in-order run ~4 min, OoO 5 min 20 s on this box).

## 2026-11-26: F4 step 1 — TAGE branch predictor
- Trace study first (FX_BRTRACE commit trace + tools/bp/bpsim.c). The C gshare model reproduces the hardware
  (243k vs 255k CoreMark branch misses). TAGE 6x1K 4..160: 0.29% CoreMark, 0.73% Linux; delayed (commit-time) update
  barely matters (0.32% / 0.80% at 32 branches late). Non-return jalr: F3 always predicted fall-through
  (25,656 misses on CoreMark's mergesort compare call, 92k jump misses on Linux); a 64-entry last-target cache fixes it.
- RTL gotchas: `weak` is a Verilog keyword (strength); Verilator rejects delayed assignment to arrays inside for
  loops (BLKLOOPINIT) -> tables moved into per-table generate blocks with useful bits as bit planes; constant
  functions inside generate blocks are not constant for Verilator -> masks built with generate loops.
- A careless sed renamed existing signals (okA, pcf64) while resolving a name clash; caught by the compile and fixed
  by restricting the rename to the new code (diffed the original occurrence counts).
- Result: RTL TAGE 14,145 misses on 64-bit CoreMark vs the model's 13.6-14.8k: the RTL matches the model.
- CoreMark only +10-11%: average mispredict penalty was ~5 clocks (early redirect from execute). Next limiter is
  width. Simulation is ~35% slower (82 s vs 60 s for 64-bit CoreMark) because of the fold networks.

## 2026-11-26: F4 step 2 — wider back end
- Profiling with TAGE (OOO_PROF + new PROF4/5/6 counters): >2 ALU-ready instructions in 39% of clocks -> third
  ALU (+2.3%). Then ROB/IQ full -> window doubled (+0.7%), LSQ full -> 32 (+0.1%), store at head blocking commit ->
  store buffer (+0.2%), oldest-first AGU (+0.2%). RV64 gains more (+6.4% total) than RV32 (+3.4%).
- Lesson: each structure looked like "the" limiter in the stall profile, but fixing it moved the stall elsewhere.
  The machine is bounded by its 3-wide front end/retire and CoreMark's dependency chains (IPC 2.05, port 45% busy).
- A second AGU gave +0.0% -> not kept. All new features are parameters; -DFX_ALU2 -DFX_WIN0 reproduces step 1
  exactly (14,014,575 ticks, 14,145 mispredicts on RV64 CoreMark).
- Sim speed: CoreMark RV64 ~3.3 min (was 1.4 min for F3): the 32x32 age matrices and wider fold networks.
- Icarus paging suite on step 2: rv64ui-v-ma_data first hit run_isa's 300 s wall-clock limit (three simulations on
  two CPUs); re-run alone it passes in 148 s. Recorded in build/f4b/iv_vm_so64.json ("rerun").
- Mutants: 7/8 caught. The miss (a mapped register free at reset) is repaired by the first flush's free-list rebuild;
  a mutant that breaks the rebuild itself (flush_free) fails 99/173 tests.

## 2026-11-26 evening: F4 step 3 — 4-wide
- Needed a wider fetch port: 3 words cannot hold four 32-bit instructions. Fabric now returns 5 words to every hart;
  L1I window parameter WW keeps the in-order cores cycle-identical (checked: X1-style in-order cache build 19,615,319
  ticks before and after).
- Bugs on the way: (1) a careless `[3]`->`[4]` port renumbering in fx_tage hit `use_alt[3]` (its sign bit) — the
  3-wide identity check (12,268,241 vs 12,261,966) exposed it; (2) the slot-2 not-taken history bit was not written
  into the history buffer (mispredicts 14k -> 114k); (3) TAGE training queue of 8 dropped 15k trainings; 16 fixes it;
  (4) FP store retiring next to its producer read stale f-register data (FP benchmark checksum).
- Gains in order: 4-wide + 4th ALU +4.4%, early store completion +1.8%, stores retire in any slot +1.4%.
- Step 3 Icarus paging suite: rv64ua-v-lrsc and rv64uf-v-recoding hit the 300 s wall-clock limit under CPU sharing;
  re-run alone both pass (176 s, 100 s). Recorded in build/f4c/iv_vm_so64.json ("rerun").
- Step 3 mutants: 6/6 real faults caught. Three "store data not ready" mutants are equivalent: a store retires only
  after every older instruction, including its data producer, so the data is always ready by then.

## 2026-11-26 night: vector unit step 1
- Design choice: execute vector instructions at the ROB head (in order) instead of out of order: precise traps
  and vstart restart for free, no vector register renaming. Scalar work keeps running out of order around them.
- Reference model: QEMU 8.2.2 user mode (apt qemu-user) instead of only a self-written model. First 5 random
  programs: 1 mismatch = QEMU bug (reduction with vl=0 writes vd; confirmed against the spec text and the upstream
  2025 fix). vdiff now avoids that case.
- Bug in my own vsetvli: vta/vma bits treated as reserved (vill). vdiff only used "tu, mu" so it missed it; the
  benchmark (written with "ta, ma") trapped at once. vdiff now picks random tail/mask policies.
- Memory-bound vector code gains nothing yet: one 8-byte unit per clock. Next: a 32-byte path for the vector unit.
- Mutants: two survived at first and each exposed a weak test, not a design bug: "VS=Off ignored" (test 2 ran
  while vill was still set, so the instruction trapped for the wrong reason; now it runs after a valid vsetvli) and
  "vector op does not wait for the store buffer" (the buffer had always drained already; test 14 keeps the memory
  port busy with younger loads so the stores are certainly still buffered). 11/11 caught after that.
