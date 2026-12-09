# Fusion F3/F4 — RISC-V SoC: out-of-order cores, routed 7 nm layout, scaling + LogicFolding model

Phone platform split (what is on the SoC): see `SYSTEM_PARTITION.md`.

## 12 speed and power upgrades: write-back caches, prefetch, power gating, NPU batch / attention, smarter DVFS (2026-12-01)

"Keep the speed and power, but more efficient." Results: `build/pw2/` (regression script `tools/pw_regress.sh`; the
full out-of-order regression ran alongside in `build/pw2/f4/`). Both chips unless marked X1.

| # | Upgrade | Chip | Measured |
|---|---|---|---|
| 1 | "Slow X1 stores" | X1 | Not a bug: a measuring mistake (an uncached F3 build was compared with a cached X1). Cached vs cached: F3 Super 157,034, X1 Prime 150,398 vecbench scalar cycles |
| 2 | Write-back L1 data caches | both | 10-core F3 system test 1,517,098 -> 1,479,596 cycles (-2.5%); ~1.1 M crossbar stores stay in the caches; single-core runs barely change (Linux on a cached F3 Super core +0.1% slower: 69.36 M vs 69.29 M cycles) |
| 3 | Next-line prefetcher | both | vecbench scalar -1.2% (F3 Super), -1.2% (X1 Prime); 99% of prefetched lines used |
| 4 | Overlapped PIM groups | X1 | 4096x4096 PIM GEMV 1.11x faster; decode tok/s +10% (INT8+PIM) to +19% (W4A8+PIM), same mJ/token |
| 5 | Batch (prompt) mode | X1 | 16 tokens per weight stream: 15.7x throughput; prefill 627 tok/s (W4A8) vs 37 one at a time |
| 6 | Attention on the NPU | X1 | INT8 KV cache: 3.6 ms per token at 1K context, 13.1 ms at 4K (softmax on 4 Prime cores); CPU alone 889 ms at 1K |
| 7 | Smoother thermal control | X1 | 8 levels + trend-aware controller: settles on one level (L6) instead of swinging between full speed and the lowest; same sustained speed (40%) and the same skin peak (45.4 vs 45.3 C): the safe point is the same 0.4 f / 0.7 V |
| 8 | Per-domain DVFS (CPU / NPU) | X1 | "NPU first" policy under heat: CPU sustains 52% instead of 40%, 13% more CPU work and 11% more NPU work in 10 minutes, 3% less energy, skin 45.2 C |
| 9 | Power gating of sleeping cores | both | 9 sleeping cores 700 -> 587 mW (F3), 11 sleeping 989 -> 711 mW (X1); wake ~2,100 clocks |
| 10 | NPU DRAM self-refresh | X1 | idle NPU memory 335 -> 39 mW; first call after idle waits 281 clocks (tXSR) |
| 11 | USB-C link low-power states | X1 | bursty traffic: port PHY 900 -> 129 mW (-86%); wake from CL2 costs 10 us |
| 12 | 2 Efficiency cores on X1 | X1 | 4 Prime + 6 Performance + 2 Efficiency; 40/40 system tests on 12 cores |

**Write-back L1 + prefetch** (`rtl/fx_l1d.v`, `rtl/fx_l1i.v`, `rtl/fx_soc.v`; `-DFX_WT` / `-DFX_NOPF` give the old
behaviour). Main RAM only (display memory stays write-through). The first store to a clean resident line is written
through (every other copy is invalidated by the snoop) and makes the line dirty and exclusive; later stores stay in
the cache. Every L1D answers, combinationally, "I hold your line dirty" for every crossbar master's request and every
instruction cache's fill; the crossbar holds those back until the owner has written the line back. The write-back
engine has priority over everything else in that cache, so two caches waiting for each other cannot deadlock; dirty
victims are written back before a refill, atomics / LR / SC write their own dirty line back first. New code written
through the data cache reaches the instruction cache without any extra step (`sw/smc_test.c`: one core, two cores,
Icarus). A simulation assertion reports a dirty line ever invalidated by a snoop (never seen). Prefetcher: two misses
to consecutive lines, or a hit on the last prefetched line, fetch the next line while the port is idle; hits are served
during the prefetch; it never evicts a dirty line.
Honest note: single-core benchmarks fit in L1, so write-back alone changes them by <0.1%; the gain is crossbar traffic
with many cores, and the prefetcher on streams.

**Power gating** (`rtl/fx_pmu.v`, both chips): a core clock-gated for 4096 clocks is switched off (state in retention
flops, L1 kept powered so it still answers coherence); it leaks about a tenth of the clock-gated power; waking takes
2000 clocks. Registers `7C PG_EN 80 OFF 84 OFF_CYC 88 MW_OFF 8C PG_EVENTS 90 PG_IDLE 94 PG_WAKE`.

**X1 thermal / DVFS**: 8 levels (f 1.0-0.3, V 1.0-0.65). Each 4096-clock sample looks at the sensor trend: step up when
over the limit and not falling, or within 1 C of it and rising; hold while over the limit but falling; step down after
16 calm samples. Two domains: the CPU level sets the chip clock, the NPU runs on a clock enable at f_npu/f_cpu
(`npu_ce`). POLICY 0 = balanced, 1 = NPU slowed first. FORCE register (0xC0) for tests. The new and old tables share
the operating point (0.4 f / 0.7 V) a phone body at 45 C can sustain, so the new controller reaches the same sustained
speed, but without overshooting and swinging.

**X1 NPU** (`rtl/fx_npx2.v`): BATCH register (0x54, up to 16 vectors share one weight stream; 256 KB x SRAM and 256 K
accumulators assumed); PIM groups overlap (the next group's precharge/activates start when the banks finish; the
lockstep all-bank design keeps the tFAW ramp, so only the read-out hides: 1.11x, not the 1.4x first estimated;
FLAGS bit 14 = old timing); DRAM self-refresh after 2000 idle clocks (0x58 SR_IDLE, 0x5C SR_CYCLES, 0x60 SR_EXITS;
a short call right after an idle gap now costs ~250 clocks more); clock enable from the PMU. Attention
(`sw/prompt_bench.c`): per KV head one batch call (4 query heads x K), integer softmax on the CPU, one batch call with
the transposed V cache; checked against Python (`tools/prompt_ref.py`) and against the CPU alone.

**Thermal, 12-core X1, 10 minutes flat out** (`build/pw2/therm2/`, all cores + NPU, 8.3 W at full speed):

| Option | skin max | sustained CPU | sustained NPU | work | energy |
|---|---|---|---|---|---|
| phone cooling, balanced | 45.4 C | 40% | 57% | 8004 | 2652 J |
| phone cooling, NPU slowed first | 45.2 C | 52% | 83% | 9050 | 2561 J |
| microfluidic | 45.4 C | 41% | 57% | 7986 | 2672 J |
| LogicFolding + microfluidic | 45.2 C | 41% | 67% | 8146 | 2617 J |
| + TSMC A13 logic | 45.0 C | 44% | 71% | 8638 | 2542 J |
| no throttling (unsafe) | 68.5 C | 102% | 150% | 13654 | 4931 J |

(Work counts are not comparable with the 10-core table further down: two more cores.) The first full run of the
NPU-first policy crossed the skin limit by 1.3 C: under that policy the first 7 steps only slow the NPU, so the power
fell too slowly. Fix: steps of 2 in that mode, and balanced mode capped at level 7; all runs repeated.

**Verification** (`build/pw2/`): the full out-of-order regression (every official suite, CoreMark, system tests,
random differential tests (FP, VM, vector vs QEMU), vector, Linux, Icarus) all pass; 12-core X1 system tests 40/40; F3 36/36;
Linux 3/3 on F3 Super (write-back and write-through) and X1 Prime; liveness tests on 3 core types; in-order cached
cores' suites; PMU and hinge on both chips; USB4 54/54; batch / attention 32/32 + 13/13 vs Python; GEMV 46/46; LLM
decode 48 calls vs Python. Planted faults: write-back L1 6 of 8 caught (not caught: the instruction cache's wait,
which only matters if a data cache needs longer than the 12-clock miss to write back; and dirty lines in display
memory, which no current test reads back through the display), NPU 14 of 16 (not caught: removing refresh and ending
PIM column operations early, because the quick test runs one PIM group per channel and self-refresh resets the
refresh timer).

**USB4 CL states** (`rtl/fx_usb4.v`): CL0s after 1 us idle, CL1 after 10 us, CL2 after 100 us; exit 0.2 / 2 / 10 us;
a CTRL write wakes the link early. Powers and timings are assumptions, not USB4 spec values.

## X1 upgrade: DX-M2-class NPU, zHBM, thermal DVFS, USB4 v2 / Thunderbolt 5, Wi-Fi 8 / 5G-Advanced / Bluetooth 7, two liveness fixes (2026-11-30, X1 only)

Only the X1 gets the new blocks; the two liveness fixes later went into F3 as well (see below).
Every X1 build now has the upgrade (`FX_X1UP` inside `fx_soc`); `-DFX_X1_LEGACY` builds the X1 as it was before. Results: `build/x1up/`, `build/dxm2/`,
`build/therm/`.

**NPU generation 2, DX-M2 class** (`rtl/fx_npx2.v`, same registers as generation 1 plus `0x50 CONFIG2`):
- 8 independent LPDDR5X channels, x16 at 9600 MT/s = 8 x 19.2 = **153.6 GB/s**, the DX-M2's memory system
  (generation 1: one x32 channel). Channels interleave every 32-byte burst; each has its own command FIFO, bank state,
  tFAW window, read pipeline and refresh; a dispatcher sends up to 8 bursts per clock. The channels' refreshes are
  aligned: with staggered refresh one channel was always refreshing and stalled the in-order dispatcher (61% loss).
- **W4A8**: INT4 weights x INT8 activations (FLAGS bit 12), 64 weights per burst, half the bytes per token.
  INT8 and FP8 E4M3 as before. N and M up to 16384 (a whole Llama layer in one call).
- **LPDDR5X-PIM** (`-DPIM_SIM`): every bank has a MAC unit; one channel computes on 153.6 B/clock inside the DRAM,
  8x its pins (Samsung's LPDDR5X-PIM ratio). Any 32-byte layout works (generation 1 needed page-aligned rows).
- **zHBM option** (`-DZHBM`): a DRAM stack bonded on top of the X1, 16 channels x 32 B/clock (512 GB/s), base-die PEs.
  All zHBM numbers are assumptions; Samsung has not published zHBM figures, and it is not phone-typical today.

**Generation 3: more efficient at the same power** (FLAGS bit 13 with bit 12): 2:4 structured-sparse INT4 weights.
In every group of 4 weights 2 are zero and not stored: a 32-byte burst holds 10 units of 8 weights (2 value bytes +
1 position byte) = 80 weights, 3.2 bits per weight instead of 4, and half the multiplies; works in normal and PIM mode
and with any layout. 17-19% less energy per token and 23-24% more tokens/s at the same power. The model has to be
pruned to 2:4 (the approach NVIDIA uses; a small accuracy loss after fine-tuning). CONFIG2 reports generation 3.

**Token generation, Llama 3.1 8B shapes** (`sw/llm_bench.c`, `tools/llm_report.py`): each layer's weight GEMVs
(q, k, v, o, gate, up, down) are simulated on real data (`+npxfill`) and every result is checked against Python
(`tools/llm_ref.py`): 66/66 calls match (gen 1, 2, 3 and zHBM). tokens/s = 1e9 / (32 layers + LM head); attention, CPU work and gaps between
calls are not included, so these are upper bounds for the NPU part.

| X1 NPU | INT8 tok/s | W4A8 tok/s | W4A8 + PIM tok/s | mJ/token (W4A8 / +PIM) | NPU + DRAM power |
|---|---|---|---|---|---|
| gen 1 (DX-M1 style, 1 channel) | 3.5 | - | - | - | 0.9 W |
| gen 2 (DX-M2 class, 153.6 GB/s) | 18.8 | 37.5 | 161 | 130 / 31 | 4.9-5.0 W |
| gen 3: 2:4 sparse 4-bit (W4S) | - | 46.3 | 200 | 105 / 25.8 | 4.9-5.2 W |
| gen 2 + zHBM (assumed 512 GB/s) | 63 | 125 | 301 | 33 / 28 | 4.2 / 8.5 W |

The channels reach 92% of their peak (140.9 of 153.6 GB/s). PIM: 4.3-4.7x tokens/s and 4.2x less energy per token
at about the same power (in-bank energy assumed 0.8 pJ/bit). For comparison: DEEPX projects 6.7x for DX-M2 + PIM at
2.7x power (simulation), Samsung measured 3.01x on its PIM test system. A token at 31 mJ means about 0.6 W at a
reading speed of 20 tokens/s.

**Thermal throttling + DVFS** (`rtl/fx_pmu.v` with THERM = 1): die and skin sensors; above 95 C die or 45 C skin the
PMU steps down a DVFS level (1.0/0.9 V ... 0.4 f/0.7 V) every 4096 clocks, and back up below trip - 1.5 C; TIME_NS
counts real time. The heat path is the simulation model `rtl/fx_therm_model.v` (die - phone body - air, 2 RC nodes,
time-scaled 400000x). Stress test (`sw/therm_test.c`: all 10 cores + NPU flat out, 8.2 W, 10 minutes of phone time):

| Option | first throttle | die max | skin max | sustained CPU | work in 10 min |
|---|---|---|---|---|---|
| phone cooling | 200 s | 64.9 C | 45.3 C | 40% | 7488 |
| embedded microfluidic | 201 s | 52.0 C | 45.2 C | 40% | 7468 |
| LogicFolding (2 tiers) | 221 s | 75.2 C | 45.3 C | 40% | 7683 |
| LogicFolding + microfluidic between tiers | 200 s | 51.3 C | 45.2 C | 40% | 7638 |
| + TSMC A13 logic | 240 s | 51.5 C | 45.2 C | 57% | 8422 |
| no throttling (unsafe) | - | 88.4 C | 67.9 C | 100% | 12756 |

A phone is limited by its skin, not its die: about 2.9 W can leave a phone body at 45 C, so microfluidic cooling
lowers the die by 13 C but adds no sustained speed. What helps is less power per operation (A13: +42% sustained).
LogicFolding power factor 0.87 comes from our own `tools/fold.py` on the real placed core (29% shorter wires), not
Huawei's 41% claim; stacking raises the die temperature (R_jc x 1.6, assumption).

**USB4 Version 2.0 / Thunderbolt 5** (`rtl/fx_usb4.v` at 0x1000_8000, one USB-C port): a host router with
80/80 Gbps symmetric and 120/40 Gbps asymmetric links (Gen 4 PAM3 lanes, 40 Gbps each; the PHY is analog and not
modelled), transport packets of 256 bytes + 4-byte header, and three tunnels: PCIe Gen4 x4 (63.0 Gbps of TLPs =
57.6 Gbps of data, TB5's 64 Gbps class), DisplayPort 2.1 UHBR20 (77.6 Gbps, scheduled first) and USB 3.2 Gen 2x2.
Its DMA has its own crossbar ports (3 read + 2 write, 8 bytes each per clock) with out-of-order completion and in-order
reassembly. A Thunderbolt 5 dock model (`rtl/fx_tb5dock.v`: SSD, DP 2.1 monitor, USB camera) checks every packet
against an independent rate limit and hashes every byte. `sw/usb4_test.c` + `tools/usb4_check.py`:
80.0 / 80.0 Gbps (symmetric, both directions full), 120.0 / 40.0 Gbps (asymmetric), PCIe 57.6 / 57.6 Gbps data (the
PCIe Gen4 x4 limit), every buffer hash equal to the dock's, zero rate violations; with the CPU copying memory at the
same time the link still runs full and the CPU loses 6%.

**Wireless data hub** (`rtl/fx_radio.v` at 0x1000_9000): the host side of **Wi-Fi 8** (802.11bn, 4x4, 320 MHz,
11.6 Gbps peak; Wi-Fi 7 compatible), **5G-Advanced** (Release 18, X105 class: 14.8 Gbps down / 4.2 Gbps up) and
**Bluetooth 7.0 HDT** (7.5 Mbps): six DMA streams with their own read and write ports. The radios themselves (RF,
PHY, MAC) are separate chips in every phone; a model (`rtl/fx_airdev.v`) runs each at its peak rate and counts every
time the chip is late. All streams at peak together, and again together with USB4 at full speed and the CPU
copying memory: every hash equal, zero underruns.

**Two liveness bugs found and fixed, in both chips** (first on X1, then F3 on request; regression in `build/fix/`):
1. Committed-store buffer starvation (`fx_ooo`): the buffer drained only when no load wanted the port, so
   `store flag; spin-load reply` kept the store invisible forever (deadlock). Fix: a store waiting 16 clocks at the
   head gets the port first (`SBAGE`, default 16).
2. Load starvation by a frequent writer (`fx_l1d`): every write to a line cancelled a fill in progress, so a load of a
   line another core writes every few clocks never finished (198,000 clocks in `sw/starve_test.c`). Fix: the waiting
   load gets the word read for it once, without caching the line (`KBYP`, default on): 21 clocks.
`sw/starve_test.c` and `sw/sbspin_test.c` check both on F3 Super, X1 Prime and Performance cores.

## Phone upgrades on F3 and X1: FP8 NPU, foldable hinge sensor, power management (2026-11-30)

**FP8 (E4M3) in the GEMV engine** (`rtl/fx_npx.v`, FLAGS bit 11). OCP E4M3: bias 7, no infinities, S.1111.111 = NaN,
max 448, subnormals. Every E4M3 value is an integer number of 2^-9, so each product is an integer number of 2^-18 and
the whole dot product is summed **exactly** in 64 bits, then rounded once (nearest-even) to FP32, or to FP8 with
saturation at 448; NaN propagates. Same 32 lanes and same speed as INT8 (memory-bound); works in PIM mode too.
Reference: `tools/fp8ref.py` (integer arithmetic, cross-checked against numpy float64 + one float32 rounding);
`tools/gemv_gen.py` makes a 4096x4096 FP8 case; `tools/gemv_small_ref.py` recomputes the small cases in Python.

**Foldable hinge** (`rtl/fx_i2c.v` at 0x1000_6000). I2C controller (open drain, Fast-mode Plus 1 MHz, clock
stretching, NACK detection) with a hinge monitor that polls a Hall-effect angle sensor (AS5600-style model in
`sim/tb.v`: 12-bit magnet angle, address 0x36) every 100 µs, reading STATUS/RAW/ANGLE in one 5-byte burst, and keeps
the fold angle 0-180° in a register (0.01° and whole degrees, zero calibration, direction, "moved" flag, clamps
over-opening and overshoot past closed). Board test fixture at 0x1F00_0000 (simulation only) moves the hinge and
removes the magnet. The testbench has a passive I2C monitor that decodes every transfer and checks framing and Fm+
timing; `tools/hinge_check.py` checks every reading against the exact sensor + register arithmetic.

**Power management** (`rtl/fx_pmu.v` at 0x1000_7000). WFI now really waits in both core types (until an interrupt is
pending in mip & mie; it completes before the interrupt is taken). A core in WFI with no crossbar traffic for 16
clocks gets its clock stopped (glitch-free latch + AND gate per core in `fx_soc`); its L1 caches keep running so they
stay coherent; any interrupt line of the core restarts the clock. Energy model (estimates, mW at 1 GHz per core:
run / WFI with clock on / clock-gated): F3 Super 450/160/50, Performance 140/50/15, Efficiency 45/16/5; X1 Prime
520/185/60, Performance (dual-issue) 190/65/20; uncore 120. `tools/pmu_check.py` checks each phase's measured power
against the per-core model and that every core received exactly as many clock edges as the PMU says it was clocked.

## DEEPX-style NPU subsystem, phase 2: X1 (2026-11-30)

After phase 1 was fully green, X1 got the identical block (`FX_NO_DEEPX` now turns it off on either chip). Verilator
regression of every X1 configuration: official suites 529/529, system tests 36/36, random FP/vector programs 0
mismatches, CoreMark validated, Linux boots on a Prime core, M4 frame pixel-exact on a Prime core, display test,
GEMV checks on Prime/Performance/whole chip, 13/13 planted NPU faults caught (`tools/dx2_x1.sh`, `build/dx2/`).
F3 vs X1 on matched builds (`tools/dx2_cmp.sh`): the NPU numbers are identical (571,705 / 154,759 clocks for the
4096x4096 GEMV), because the engine waits on the same memory channel; X1's bigger caches make software GEMV 1.26x
(big core) and 1.39x (Performance core, dual-issue on X1) faster and the Linux boot 1.07x faster; CoreMark and the M4
frame are the same (they fit in 16 KB caches / are limited by display-memory stores).

## DEEPX-style NPU subsystem, phase 1: F3 (2026-11-29)

Principles taken from DEEPX DX-M1: the NPU gets **its own DRAM channel** next to it and a small SRAM, instead of
sharing the application processor's memory or relying on a large on-chip SRAM; GEMV (matrix x vector, the core of
LLM token generation) is **hardwired**. Processing-in-memory is added as a **simulation switch (`-DPIM_SIM`)**, modelled
on SK hynix AiM / Samsung HBM-PIM (DEEPX itself does not use PIM). F3 has it from phase 1; X1 gets it in phase 2
(`-DFX_X1_DEEPX`), so the X1 builds in this regression are unchanged.

- `rtl/fx_npx.v`, registers at **0x1000_5000**; NPU memory **0x6000_0000-0x63FF_FFFF** (64 MB modelled), reachable from
  the CPUs and DMA through the crossbar (uncached) for loading weights; the engine uses its own channel.
- **LPDDR5X channel model** (behavioural controller + DRAM timing, no PHY): x32 at 8533 MT/s = 34.1 GB/s, modelled
  as 32 bytes per 1 GHz clock; 16 banks, 2 KB pages; tRCD 18, tRP 18, tRAS 42, tFAW 20, read latency 28, write
  recovery 42, all-bank refresh every 3906 clocks for 298 clocks; open page, next-page activation ahead of the stream.
- **Hardwired INT8 GEMV**: 32 MAC lanes = one 32-byte burst of weights per clock (GEMV uses each weight once, so it
  is memory-bound); int32 accumulate, bias, rounded shift, ReLU, int8 saturation; N <= 4096, M <= 4096.
- **PIM (`-DPIM_SIM`)**: 32 MAC lanes per bank; all 16 banks open a page (tFAW-limited) and run 64 column operations
  at once; only x (once) and 16 partial sums per step cross the channel. Results are bit-identical to normal mode.
- Tests: `sw/gemv_test.c` (CPU-checked small cases, a 4096x4096 case preloaded with `tools/gemv_gen.py` and
  checked against numpy, normal == PIM), `tools/gemv_report.py` (hash checks, analytic timing bounds, energy and
  power estimate with every constant stated), `tools/npx_mutants.sh` (13 planted faults), `tools/dx1_extra.sh`.
- **Bug found and fixed on the way**: Icarus hung on the first read of a GEMV register. The crossbar's I/O request
  mux shared a block with the response mux, so its default-then-override writes of `io_addr` re-triggered the
  device read mux forever (a zero-delay loop Verilator does not have). Split into two blocks; the whole phase-1
  regression was then run again from the start on the fixed RTL.

## Phone platform for the fusionOS M4 test (2026-11-29): 512 MB RAM and a 1080x2340 display

- **RAM** decode widened to 0x8000_0000-0x9FFF_FFFF: the M4 builds have **512 MB** (`-DFX_RAM_WORDS=134217728`).
  The test builds keep their small RAM for speed. SYS `0x1000_001C` reads the size in bytes.
- **Display memory** at **0x4000_0000-0x41FF_FFFF (32 MB)**: a sixth crossbar port, plain 64-bit memory (any access
  size, cacheable in L1, snooped like RAM, vector accesses allowed; LR/SC fail there). One 1080x2340 ARGB8888 frame
  is 10,108,800 bytes, so three fit (front, back, spare at 0x4000_0000 / 0x409A_4000 / 0x4134_8000).
- **Display controller** `rtl/fx_disp.v` at **0x1000_4000**, with its **own scan-out DMA** (crossbar master): reads
  one line per line slot, 8 bytes per transfer, and streams 2 pixels per beat to the panel port (stands in for MIPI
  DSI). 2400 lines x 6944 clocks = 60.0 Hz at 1 GHz; one line fetch takes 540 transfers of a 6944-clock slot (7.8%,
  607 MB/s). BASE is latched at frame start (tear-free page flips), FRAME counter for vsync polling, underrun counter.
  On after reset with BASE = 0x4000_0000, so an OS only has to write pixels. Vblank interrupt line is ready for the
  PLIC (not there yet). The general DMA engine (0x1000_1000) can copy into display memory.
- **Console** stays SYS `0x1000_0000` (TX only) but now tolerates a 16550 driver: LSR (byte 0x05) reads 0x60, byte
  writes to other 16550 registers are ignored, and power-off needs a 32-bit store.
- **Testbench**: `+fb=` dumps the frame in display memory, `+panel=` waits for one complete scanned frame and dumps
  what the panel received, `+frames` prints a hash per frame; frames are also saved when the run hits `+max`.
  `+vram=` is the old 160x120 GPU dump.
- **Verified**: `sw/m4_selftest.c` (stand-in for fusionOS) draws a frame with 64/32/8-bit stores, read-modify-write
  blending and a DMA-copied tile in 18.3 M clocks; the frame in display memory **and the frame the panel received are
  pixel-exact** against an independent Python model (`tools/m4_ref.py`, 2,527,200 pixels, 0 differences, 0
  underruns). `sw/disp_test.c` + `tools/disp_check.py` check every store size, cache snooping of DMA writes,
  the 16550 tolerance, RAM above 256 MB and tear-free page flips on a 64x48 test display; 12 planted faults in this
  path (`tools/m4_mutants.sh`) are all caught (12/12). The display test passes on the out-of-order, Performance and
  Efficiency cores and the self-test on the whole 10-core chip. (Update in phase 1 of the NPU work: the display
  test did not finish in Icarus because of a zero-delay loop in the crossbar's I/O mux on reads of the display
  registers, not because Icarus is slow; fixed, and the display test now passes in Icarus too.)
  Existing results are unchanged: same CoreMark cycle counts, Linux boot in the same 52,123,093 clocks.
- **Run an OS**: `tools/build_m4.sh` then `tools/run_os.sh image.elf --panel` (see HANDOFF section 5); for the X1
  chip `tools/build_m4.sh x1h1` / `x1` and `--x1`.
  Simulation speed: about 40,000 clocks/s with hart 0 only, 16,000 clocks/s for the whole 10-hart chip.

## Vector unit, step 1 (F4): RISC-V vector subset on the big cores
- `rtl/fx_vec.v`: VLEN 256, ELEN 64, 32 vector registers, vl/vtype/vstart/vxrm/vxsat/vcsr/vlenb. SEW 8-64,
  LMUL 1-8. Implemented: vsetvli/vsetivli/vsetvl; unit-stride vle/vse 8/16/32/64 (masked); integer add/sub/rsub/
  and/or/xor/shifts/min/max/merge/move; compares into masks; vmul/vmulh/vmulhu/vmulhsu and multiply-add;
  reductions; vmv.x.s, vmv.s.x, vid, vcpop, vfirst, mask logic. Everything else raises illegal instruction
  (misa does not claim V yet). Tail/mask-agnostic = undisturbed.
- `rtl/fx_ooo.v` (`VEC=1`, on the SMODE builds; `-DFX_NOVEC` is not needed for other builds, they have none):
  vector instructions dispatch in lane A, are renamed (scalar sources/results), and run in fx_vec when they reach
  the ROB head (in order, precise). Vector stores put a barrier entry in the load/store queue so younger loads
  cannot pass them; vector ops wait for the store buffer to drain. Memory goes through the core's port one aligned
  8-byte unit per clock, translated (Sv39, walker), PMP-checked, RAM-only; a fault sets vstart to the first
  element of the faulting unit, so the instruction restarts there. mstatus.VS (Off/Initial/Dirty, SD), sstatus.VS.
- Verification: `tools/vdiff.py` (random programs; reference = QEMU 8.2.2 user mode, rv64 v=true vlen=256),
  `sw/tests/vec_trap.S` (14 directed checks), `sw/vecbench.c` (scalar vs vector, results must match),
  `tools/f4d_mutants.sh` (11 planted faults). Found a QEMU 8.2.2 bug: reductions write vd when vl = 0
  (spec 14.1 forbids it; fixed upstream in 2025); vdiff skips that case, vec_trap test 8 covers it.
- vecbench on F3 Super (clocks scalar -> vector): memcpy 8 KB 2,058 -> 2,442 (port-bound, no gain); int32 add
  6,155 -> 3,947; dot 6,157 -> 3,304; u8 threshold 16,396 -> 3,499; int32 32x32 matmul 98,758 -> 29,683;
  total 129,524 -> 42,875 (3.0x). Scalar code is unchanged (CoreMark identical).

## Faster big cores, step 3: 4-wide fetch/rename/retire, fourth ALU (F4)
- Fetch port widened to a 5-word window for every hart (fabric reads three doublewords; `fx_l1i` has `WW=5` for the
  out-of-order cores, `WW=3` for in-order cores, which are cycle-identical to before).
- `rtl/fx_ooo.v`: `WIDE=1` (default; `-DFX_W3` = 3-wide) and `ALUS=4` (`-DFX_ALU3`/`-DFX_ALU2`):
  - fetch slot 3 (RVC expanders at offsets 10/12), 4 TAGE lookup ports, 16-entry fetch queue, 4 decoders;
  - lane D rename (bypass from A/B/C), dispatch, ROB/IQ/LSQ allocation; commit slot D; 16-entry TAGE training queue
    (8 dropped 15k trainings on CoreMark and cost 3.5k mispredictions);
  - a fourth ALU pipe;
  - stores retire in any commit slot (one per clock, not FP stores outside slot A) and become committable once
    address and data are known (not only at the memory-queue head).
  - `-DFX_W3 -DFX_ALU3` reproduces step 2 exactly (12,261,966 CoreMark ticks).
- Measured (CoreMark ticks; step 2 -> step 3; vs F3):
  | Build | Step 2 | Step 3 | vs F3 |
  |---|---|---|---|
  | RV32 OoO | 12,261,966 | 11,356,592 | +24.3%, 7.04 CoreMark/MHz |
  | RV32 OoO + caches | 12,264,070 | 11,358,538 | +24.3% |
  | RV64 OoO | 13,111,794 | 11,733,393 | +31.3% |
  | X1 Prime | 13,113,498 | 11,734,984 | +31.3% |
  - FP benchmark 201,436 -> 199,063 clocks.
  - Tried and dropped: ROB 128 / 256 physical registers (+0.2%).
- Bug found during this step: an FP store retiring in slot B..D in the same clock as its producer (slot A, which
  writes the f registers at commit) read the stale value. Caught by the FP benchmark checksum; fixed (FP stores
  retire only in slot A); kept as a planted fault.
- Verification: `OUT=build/f4c tools/f4_regress.sh` (everything passes; two Icarus paging tests needed a re-run
  alone after hitting the wall-clock limit under CPU sharing) and `tools/f4c_mutants.sh` (6/6 real faults caught,
  3 equivalent ones explained). Linux boot 56,786,884 -> 52,123,093 clocks.

## Faster big cores, step 2: third ALU, bigger window, committed-store buffer (F4)
- `rtl/fx_ooo.v` new parameters (defaults = F4; `-DFX_ALU2 -DFX_WIN0 -DFX_GSHARE` rebuild the F3 core exactly):
  - `ALUS=3`: a third integer ALU pipe (select, execute, bypass, early branch redirect from any pipe, oldest first).
  - `WIN=1`: ROB 32 -> 64, physical registers 64 -> 128, issue queue 16 -> 32, load/store queue 16 -> 32
    (all index widths parameterized: RB/PB/IB/QB).
  - Committed-store buffer, 8 entries (`WIN=1`): aligned RAM stores retire into it and drain in order when the
    memory port is idle (first when full). Loads touching a buffered transfer unit wait; device-register loads and
    stores, and stores spanning two transfers, wait for it to empty; every serial instruction (fence, fence.i,
    atomics, CSR, sfence.vma, interrupts) waits for it to empty. It is not cleared by a flush (its stores are
    committed).
  - Address generation serves the oldest load/store first (was the lowest queue slot).
- Measured (CoreMark ticks, 80 iterations; F3 -> step 1 -> step 2):
  | Build | F3 | Step 1 (TAGE) | Step 2 | Step 2 vs F3 |
  |---|---|---|---|---|
  | RV32 OoO | 14,119,718 | 12,691,362 | 12,261,966 | +15.2%, 6.52 CoreMark/MHz |
  | RV32 OoO + caches | 14,122,000 | 12,693,574 | 12,264,070 | +15.1% |
  | RV64 OoO | 15,408,290 | 14,014,575 | 13,111,794 | +17.5% |
  | X1 Prime | 15,410,097 | 14,016,343 | 13,113,498 | +17.5% |
  - FP benchmark 215,472 -> 206,950 -> 201,436 clocks; Linux boot (OoO) 58,997,624 -> 57,705,166 -> 56,786,884.
  - Profile (`-DOOO_PROF`): IPC 2.05 of 3 on RV32 CoreMark, memory port busy 45%, >3 ALU instructions ready in
    13% of clocks. The 3-wide fetch/rename/retire is now the limit; step 3 widens them to 4 with a fourth ALU.
  - Tried and dropped: a second address generator (+0.0%). Store buffer alone: +0.2% CoreMark, +2.1% FP benchmark.
- Verification: `OUT=build/f4b tools/f4_regress.sh` (all suites on every OoO configuration, both simulators for the
  main ones, 3 system tests, random differential, CoreMark, Linux) and `tools/f4b_mutants.sh` (8 planted faults, 7 caught;
  the miss, a register wrongly free at reset, is repaired by the first flush's free-list rebuild; breaking the rebuild
  itself is caught).

## Faster big cores, step 1: TAGE branch predictor + indirect-target cache (F4)
- `rtl/fx_tage.v`: TAGE. 8K x 2-bit bimodal base + 6 tagged tables x 1K entries (3-bit counter, 11-bit tag, 2-bit
  useful), history lengths 4/8/17/37/77/160, use-alt-on-new-allocation counter, allocation with random skip, useful
  decay, periodic halving. 14 KB. 3 lookup ports (one per fetch slot) + 1 training port.
- `rtl/fx_ooo.v` (`BPRED=1`, the default; `-DFX_GSHARE` rebuilds F3's 4K gshare):
  - speculative global history in a 256-bit circular buffer; checkpoints are buffer positions (8 bits) instead of
    the 12-bit GHR; repaired on execute-time redirects and rewritten with committed outcomes;
  - training after commit through a 4-entry queue, re-reading the tables with the branch's own history (no
    prediction metadata in the pipeline);
  - 64-entry indirect-target cache for jalr that is not a return (function pointers, switch tables).
  - Folded histories are computed directly from the history vector; a production design would keep incremental
    folded registers and spread the lookup over two fetch stages.
- Chosen with `tools/bp/bpsim.c` on branch traces recorded from the F3 core (`-DFX_BRTRACE`): CoreMark and the
  Linux boot. Conditional-branch miss rate: CoreMark 5.46% -> 0.29%, Linux 4.62% -> 0.73% (model).
- Measured in RTL (CoreMark ticks, 80 iterations):
  | Build | F3 (gshare) | F4 (TAGE) | |
  |---|---|---|---|
  | RV32 OoO (ima) | 14,119,718 | 12,691,362 | +11.3%, 6.30 CoreMark/MHz |
  | RV32 OoO (imac) | 14,077,572 | 12,696,567 | +10.9% |
  | RV32 OoO + caches | 14,122,000 | 12,693,574 | +11.3% |
  | RV64 OoO | 15,408,290 | 14,014,575 | +9.9% |
  | X1 Prime (RV64 + caches) | 15,410,097 | 14,016,343 | +9.9% |
  - 64-bit CoreMark mispredictions: 280,818 -> 14,145 (20x fewer). Each one cost only ~5 clocks, so the core is
    now limited by width (3-wide, 2 ALUs, 1 memory port): that is step 2.
  - Linux boot (OoO): 58,997,624 -> 57,705,166 clocks; FP benchmark 215,472 -> 206,950 clocks.
- Verification (`tools/f4_regress.sh`, results in `build/f4/`): official suites on every OoO configuration
  (RV32, RV32+caches, RV64, RV64+caches, X1 Prime, FP, SMODE user/priv/own/paging, X1 Prime SMODE) in Verilator and
  the main ones in Icarus; 3 system tests (10-core RV32, F3 RV64 FP+paging, X1) 25/25, 36/36, 36/36; random
  differential 1000x3 and 300x3 under paging, 0 mismatches; Linux boots; CoreMark self-checks.
- Planted predictor faults (`tools/bp/tage_mutants.sh`): all still compute correct results (the core checks every
  prediction) and all cost speed: no training 2,064,003 mispredicts, no allocation 365,844, same history for all
  slots 74,951, no indirect-target cache 39,608, no history repair 30,752, no use-alt 15,004 (design: 14,145).

## Linux boots (step 4): firmware, device tree, Linux 6.6 on the in-order and out-of-order cores
- `linux/fsbi/`: Fusion's own SBI firmware (machine mode, 2.5 KB). It protects itself with PMP, delegates
  traps/interrupts to the kernel, and serves SBI v1.0 (BASE, TIME, IPI, RFENCE, HSM status, SRST + legacy
  console). The console goes to the SoC's putc register; the timer uses the CLINT; misaligned loads/stores
  that cross a page are emulated.
- `linux/fusion.dts`: one hart, rv64imafdc, Sv39, 64 MB RAM at 0x8000_0000, timebase 1 GHz (mtime counts clocks).
- `linux/kernel.config`: Linux 6.6.63, tinyconfig + RISC-V/MMU/FPU/SBI console/initramfs (1.8 MB Image).
- `linux/init.c`: first user program (no libc). Prints uname, /proc/cpuinfo and /proc/meminfo, checks integer
  and FP math, measures 3 x nanosleep(5 ms) with the Linux clock, forks a child and collects its exit code,
  then powers off (reboot syscall -> SBI SRST -> fsbi -> SoC power register).
- `linux/mkimage.py`: flat image (fsbi @0x80000000, DTB @0x80100000, kernel @0x80200000). `linux/build.sh`
  builds all of it plus the 64 MB simulator.
- Measured (Verilator, single core, flat on-chip RAM, no cache model):
  - in-order Super core: boot to power-off in 60,003,348 clocks (60.0 ms at 1 GHz, 15 ms of it sleeping);
  - out-of-order core: 58,997,624 clocks;
  - both: all user-space checks PASS, `FUSION-LINUX-USERSPACE-OK`, clean power-off (code 0).
  - Logs: `build/linux/boot_inorder.log`, `build/linux/boot_ooo.log`.
- Not yet: interrupt controller (PLIC) + UART, SMP, a shell (busybox), caches in the Linux runs, Icarus boot
  (60 M clocks is hours in Icarus).

## Toward Linux, step 3: the same on the out-of-order core (F3 Super, X1 Prime)
- `fx_ooo` SMODE: 64-bit PC end to end; same CSRs/delegation/interrupt rules as fx_core.
  - Fetch: translated (ITLB), page-bounded 3-wide groups, page-straddling instructions; fetch faults become
    serial entries that trap.
  - Loads/stores: translated and PMP-checked at address generation (DTLB). A fault is written into the ROB
    entry (rb_exc/rb_ecause/rb_tval) and taken only at commit (commit slots B/C stop at a faulting entry).
    Faults on mispredicted paths therefore vanish.
  - The LSQ head translates its own address on a second DTLB port, so it does not wait for the AGU (CoreMark
    back to exactly 15,408,290 ticks; it was 16,566,367 with the head waiting).
  - Atomics are translated in the serial unit (natural alignment required).
  - The page walker shares the data port (its transfer masks d_ready for the others).
- Tests:
  - OoO and X1 Prime (+ caches): rv64mi/si 24/24, env/v 110/110, Fusion tests 2/2, user 173/173, FP 46/46 (+ Icarus).
  - X1 Perf + caches: same.
  - SoC: F3 and X1 with SMODE, 36/36 each.
  - `tools/fpdiff.py --vm`: random U-mode programs under Sv39 with loads/stores through a supervisor-only alias,
    real and wrong-path faults recorded by an M handler; in-order vs OoO vs X1 cores agree (0 mismatches).
  - Planted bugs (OoO): faulting load committing in slot B (found by my own lane-B test, then fixed; as a mutant
    121/150), commit ignoring rb_exc (116/150), head load ignoring translation (60/60), head fast path ignoring
    page permissions (1/60: weak spot). A stale walk-fault memo is invisible without page-table changes; the
    official demand-paging tests catch it (52 failures).

## Toward Linux, step 2: Sv39 virtual memory (in-order cores, same switch `-DFX_SMODE`)
- 8-entry ITLB + 8-entry DTLB (fully associative, 4 KB / 2 MB / 1 GB pages, round-robin), hardware page-table
  walker on the data port (data misses first; MEM-stage accesses keep priority; one transfer is never split).
- satp WARL: Bare or Sv39, no ASIDs. sfence.vma / satp writes flush the TLBs and cancel a walk in flight.
- Page faults 12/13/15 with tval:
  - U/S page rules, SUM, MXR, MPRV;
  - non-canonical addresses, bad and misaligned superpage PTEs;
  - A=0, or D=0 on a store, faults (Svade: software keeps A/D, as Linux supports).
- PTE reads are PMP-checked (S privilege). Accesses that cross a page under paging raise address-misaligned
  (firmware emulates, as OpenSBI does).
- Fetch never groups past a page end. A 32-bit instruction that straddles two pages is fetched in two halves;
  a fault on the second half reports tval = pc + 2.
- Lane-B loads/stores that miss the TLB or fault are replayed in lane A.
- Tests (RAM 1 MB for the paging environment, `-DFX_RAM_WORDS=262144`):
  - `tools/build_isa_vm.sh`: 110 official tests in riscv-tests' env/v (user code under Sv39, demand-paged by
    an S-mode kernel), 110/110 on Super/Perf/Eff (+ Icarus);
  - rv64mi/si now 24/24 (si-dirty and si-icache-alias need paging);
  - `sw/tests/vm_sv39.S`: Fusion's directed VM test, 4/4 planted bugs caught;
  - earlier mutants: walker level index and D-bit check caught by the official tests; exact-VPN superpage
    matching is an equivalent mutant (slower, still correct).
- Non-SMODE builds unchanged (CoreMark 12,295,803 / 21,769,861 ticks), and the SMODE build is too (M-mode, Bare).
- Bug caught by the second simulator: the TLB-lookup and PMP functions read module registers directly. A function
  called from a continuous assignment is re-evaluated only when its arguments change (IEEE 1364), so after a
  walk the stalled fetch never saw the new TLB entry: Icarus hung, Verilator (more lenient) passed. Fixed by
  passing all state as packed arguments; the same latent issue in fx_ooo's age() was fixed too.

## Toward Linux, step 1: privilege modes + PMP (in-order cores, switch `-DFX_SMODE`)
- M / S / U privilege levels; 64-bit PC (Linux's kernel lives at 0xFFFFFFFF80000000).
- Full supervisor CSR set (sstatus, sie/sip, stvec, sscratch, sepc, scause, stval, satp (Bare until the MMU),
  scounteren), medeleg/mideleg, mcounteren, writable mcycle/minstret.
- Correct interrupt priority between M and delegated S interrupts.
- mstatus MPP/SPP/MPRV/SUM/MXR/TVM/TW/TSR; sret, sfence.vma, wfi rules.
- Unknown CSRs, privilege violations and counter-enable violations trap.
- PMP: 8 regions (OFF/TOR/NA4/NAPOT, lock bits, 4-byte granularity) checked on fetch, load, store and AMO.
  Precise access faults: cause 1/5/7, tval = address. A faulting load/store in issue lane B is replayed alone
  in lane A, so the trap stays precise (same mechanism page faults will use).
- Note: with PMP present, S/U-mode accesses need a PMP region set up by firmware (as OpenSBI does).
  M-mode code is unaffected.
- Tests:
  - `tools/build_isa_priv.sh`: rv64mi + rv64si, 22/24 pass; the 2 left (si-dirty, si-icache-alias) need paging.
  - `sw/tests/priv_pmp.S` (`tools/build_tests.sh`): Fusion's directed test; 3/3 planted bugs caught.
  - Results: Super/Perf/Eff, Verilator + Icarus; rv64ui/um/ua now really run in U mode, 173/173;
    FP 46/46; SoC 36/36; fpdiff 300 x 3, 0 mismatches.
  - Non-SMODE builds cycle-identical.
- Next: Sv39 MMU (TLBs, hardware walker, page faults, A/D via faults), then the OoO core, then PLIC + UART +
  device tree + SBI firmware + Linux.

## Floating point (F + D) — every core, verified
`rtl/fx_fpu.v` (switch `-DFX_FPU`, RV64 builds): IEEE 754 single + double, all five rounding modes, all five
flags, subnormals, tininess after rounding, canonical NaNs, NaN-boxing. One exact datapath per op class (fused
multiply-add, digit-recurrence divide/sqrt at 4 bits/clock, conversions, compares, min/max, sign injection,
classify, moves) and one shared rounding routine. `mstatus.FS` resets to Initial; misa = RV64IMAFDC.
- In-order cores: FP ops issue alone in lane A (FMA 4 clocks, convert 3, misc 2, divide/sqrt 16); FP loads write
  f-registers at write-back with an interlock.
- Out-of-order core (F3 Super, X1 Prime): FP ops are renamed (f-register -> newest in-flight ROB producer),
  wait in an 8-entry FP queue and issue in order among themselves but out of order with everything else,
  speculatively, into a pipelined unit (one add/mul/FMA/convert per clock, 4-clock latency) plus a separate
  divide/sqrt unit. Results wait in the ROB and are written to the f registers and fflags at commit, so a
  mispredict cannot corrupt FP state. FP loads/stores go through the normal load/store queue (memory ordering
  unchanged); FP store data is read from the f registers at commit.
Verification (all 0 failures): official rv64uf/ud (46) on every core type, X1 Prime/Perf with caches,
Verilator + Icarus; integer suites (173) on every FPU build; non-FPU builds cycle-identical; 528,000
reference-model vectors (`tools/fpref.py`, checked against the host x86 FPU with `tools/fpx86.c`) on fx_fpu in
both simulators, 4/4 planted FPU bugs caught; `tools/fpdiff.py`: 2,000 random RV64GC programs (FP in all
rounding modes, int<->FP, misaligned FP memory ops, mispredicting branches, fcsr changes) on 4 cores
(in-order Super, OoO, Efficiency, X1 Prime + caches) with identical final registers/memory, 3/3 observable
planted OoO-FP bugs caught (`build/ooo_fp_mutants.json`); system test with FP F3 36/36, X1 36/36.
Benchmark (`sw/fpbench.c`, soft-float vs FPU, identical checksum): OoO 3,286,379 -> 215,472 clocks (15.3x;
the serial-unit version was 692,296), Super 8.0x, Perf 13.2x, Eff 15.6x. 0.26 FLOP/clock on the OoO core;
flagships do up to 16. Full regression: `./tools/fp_regress.sh`.

## X1 (flagship build) — verified
Build switches in `build/x1_defines.txt`: `-DFX_X1 -DFX_RV64 -DFX_OOO -DFX_CACHE -DNX=4 -DNP=6 -DNE=0
-DFX_RAM_WORDS=262144 -DFX_NPU_PE=16 -DFX_GPU_W=320 -DFX_GPU_H=240`, plus `-DFX_FPU` for floating point (X1 with FP: 36/36). 4 out-of-order Prime + 6 dual-issue
Performance cores (all RV64), 32/16 KB L1s, 1 MB shared SRAM, 16x16 NPU, 320x240 GPU.
Software: `sw/link_x1.ld`, soc_test with `-DFB_W=320 -DFB_H=240` -> `build/soc_test_x1.hex`.
Results: X1 system test 25/25; Prime 173/173 (Verilator + Icarus), Perf 173/173; CoreMark Prime 5.19, Perf 3.67 /MHz;
NPU 64x64x64 in 1,297 clocks (202 MAC/clk; F3: 4,673). Fixes needed for X1: GPU 20-bit VRAM addressing and
pixel index, NPU C-buffer banks = PE and tile stride K*PE / N*PE. F3 regressions cycle-identical afterwards.
Synthesis: 64-bit dual-issue core 17,490 um2 / 1,220 ps (ASAP7); the 64-bit OoO core exceeds the ~3.5 GB
memory cap here, so its area/delay are estimated (x1.30 / x1.15 from the measured in-order 32->64 growth).

## New in F3
- **Out-of-order Super core** (`rtl/fx_ooo.v`, enabled with `-DFX_OOO`): 3-wide fetch (past not-taken branches),
  rename (64 physical registers) and commit; 32-entry ROB; 16-entry issue queue with age-matrix oldest-first select
  feeding 2 ALUs + mul/div; 16-entry load/store queue with an address unit, loads overtaking older stores to RAM
  (word disambiguation, never for device registers), stores at commit; fetch redirect at execute.
  121/121 official tests in Verilator and Icarus, 25/25 system test with 2 OoO Super cores, CoreMark 5.67 /MHz
  (rv32ima, 80 iter, validated) and 5.68 (rv32imac). ASAP7: 34,629 um2, 1,302 ps logic path.
  History: 2-wide 5.01 -> fetch past NT branches 5.09 -> 3-wide dispatch 5.12 -> 3-wide commit + LSQ16 5.36 ->
  loads pass stores 5.67. A register-read stage was tried and reverted (+6% clock, -9% IPC).
- **Clock experiments (all reverted, ABC delay on ASAP7):** without the load bypass 1,313 ps, without the third
  dispatch lane 1,313 ps, free-list rebuild deferred a cycle 1,348 ps, vs 1,302 ps for the full core. ABC's
  wire-less estimate varies about +/-3% run to run, too noisy for steps this size; place-and-route of this core
  needs far more than the 7 GB available here. Predictor size: 1K/4K/16K entries -> 355k/272k/252k mispredicts,
  16K saves only 1.4% cycles at ~40% more area when built from flip-flops, so it stays at 4K.
- **L1 caches + realistic memory** (`rtl/fx_l1i.v`, `rtl/fx_l1d.v`, build with `-DFX_CACHE`, latency `-DFX_L2LAT=12`):
  private direct-mapped I and D caches per core (16/8/4 KB each for Super/Perf/Eff), 32-byte lines, 12-clock miss
  to the shared SRAM (now the L2). Write-through D-caches; every cache snoops all crossbar writes and invalidates,
  so cores, DMA and self-modifying code stay coherent. 121/121 on all 4 core types (Verilator) and on OoO + Eff in
  Icarus; 10-core system test 25/25; CoreMark validated on every core (Eff +3.2% clocks from its 4 KB caches,
  others +0.02%). `tools/vb.sh NAME "defines"` builds any configuration.
- **RV64 (64-bit)** on the in-order cores (`fx_core` parameter XLEN, build with `-DFX_RV64`): RV64IMAC incl. RV64C,
  word ops, 64-bit mul/div, 1-3 word transfers for 8-byte accesses, doubleword atomics as locked sequences
  (`m_lock` in fx_fabric; LR/SC reservations are now doubleword-granular). Official suite: `tools/build_isa64.sh`
  -> 173 tests; 173/173 on Super/Perf/Eff (Verilator), Eff in Icarus and with caches. 10-core system test 25/25
  with every core 64-bit (test trap handler made XLEN-correct). CoreMark RV64 (lp64, medany) validated:
  3.30 / 2.27 / 1.92 per MHz (Super/Perf/Eff), 21-28% below RV32 because the crossbar is still 32 bits wide.
- **RV64 out-of-order Super core** (`fx_ooo` parameters XLEN/DW): 173/173 (Verilator, Icarus, with caches), RV32 build
  cycle-identical (CoreMark 14,119,718). 10-core chip with every core 64-bit incl. OoO: system test 25/25.
  CoreMark RV64 (80 iterations, validated): 15,408,290 clocks = 5.19 /MHz (RV32: 5.68).
- **64-bit crossbar** (`fx_fabric.v`, `fx_a32.v`): 4 SRAM banks of 64-bit doublewords, 8-byte transfers with
  byte enables; word atomics act on one half, doubleword atomics are single transfers (no lock needed). 32-bit
  masters (OoO core, RV32 cores, DMA) attach via `fx_a32` and run cycle-identically (CoreMark 14,119,718 /
  12,295,803 unchanged). L1D is 64-bit (4-transfer fills). RV64 CoreMark: 13.61M / 20.46M / 24.48M clocks
  (Super/Perf/Eff), penalty vs RV32 now +11/+12/+20% (was +23/+21/+28%). Full regression on the new bus:
  all 32/64-bit suites in Verilator and Icarus, cached builds, 3 SoC configurations 25/25.
  Bug found: 64-bit cores must send the word address on the first transfer (device registers decode bit 2).
- **Physical design** (`pnr/`): Efficiency core through OpenROAD on ASAP7 (RVT, TT): 6/6 sign-off checks
  (DRC 0 from the detailed router, antenna 0, unrouted 0, setup +2.6 ps at 1250 ps = 802 MHz, hold +47 ps,
  legal placement), 23.1 mW at 800 MHz, 86.9 x 86.9 um. `tools/render_def.py` draws `site/layout.jpg` from the DEF.
- **Vt options measured** (`pnr/vt2.tcl`, routed SPEF): RVT 801 MHz, LVT 1,025 MHz, SLVT 1,198 MHz.
- **LogicFolding model** (`tools/fold.py`, `pnr/fold_sta.tcl`): tier partitioning of the real netlist, bond
  count vs. pitch, accordion and Shrunk-2D sweeps, OpenSTA with scaled wire RC (tau = critical-path delay).
- **Scaling explorer** in the dashboard: 7 nm measured, 5/3/2 nm projected with TSMC's published factors.
- Rebuild the page: `python3 tools/pagedata.py && python3 tools/f3data.py && python3 tools/apply_f3.py`

## F2 baseline (still included)

10-core RV32IMAC SoC in Verilog: 2 dual-issue Super + 4 Performance + 4 Efficiency cores,
INT8 NPU (8x8 MAC array), GPU raster engine (160x120, Gouraud triangles), DMA,
CLINT (timer + inter-processor interrupts), 11x5 crossbar with 4 SRAM banks (256 KB).

## Results
- Official riscv-tests, 121 programs per core type (rv32ui/um/ua as plain code, the same
  compiled with compressed instructions, and rv32uc), on all 3 core types, in Verilator
  and in Icarus Verilog: **726 / 726 pass**
- 10-core system test (`sw/soc_test.c`, compressed code): **25 / 25 pass**
- CoreMark (50 iterations, GCC 13 -O2, self-validated): Super **4.42**, Performance 2.89,
  Efficiency 2.46 CoreMark/MHz (F1 single-issue Super: 2.93)
- Logic depth ≤ 61 levels on every block (Yosys); ~720k gate equivalents + 2.6 Mbit SRAM

## Layout
| Path | What |
|---|---|
| `rtl/fx_core.v` | Core v2: 3-word fetch, RV32C expansion, 6-entry circular fetch queue, 1- or 2-wide in-order issue, 4-source forwarding, gshare+RAS with repair, mul/div, atomics, misaligned access, precise traps |
| `rtl/fx_rvc.v`, `rtl/fx_dec.v`, `rtl/fx_exu.v` | Compressed-instruction expander, decoder, execution lane |
| `rtl_v1/` | Previous F1 RTL (single-issue, no C) for comparison |
| `sw/coremark/` | CoreMark port (portme files only) |
| `rtl/fx_fabric.v` | Crossbar, log-depth round-robin arbiters, 4 interleaved SRAM banks, AMO/LR/SC |
| `rtl/fx_npu.v` | Pipelined INT8 matrix engine, banked output buffer |
| `rtl/fx_gpu.v` | Triangle setup, reciprocal, micro-sequenced plane equations, add-only rasterizer |
| `rtl/fx_dma.v`, `rtl/fx_clint.v`, `rtl/fx_soc.v` | DMA, timer/IPI, top level + memory map |
| `rtl/fx_disp.v` | Display controller: 1080x2340 ARGB8888 scan-out DMA at 60 Hz |
| `rtl/fx_npx.v` | DEEPX-style NPU subsystem: LPDDR5X channel model, hardwired INT8 / FP8 GEMV, PIM (`-DPIM_SIM`) |
| `rtl/fx_i2c.v` | I2C controller + hinge-angle monitor (foldable) |
| `rtl/fx_pmu.v` | Power management unit: clock-gates idle cores, energy account |
| `sim/tb.v` | Testbench (`+hex=`, `+tohost=`, `+max=`, `+fb=`, `+panel=`, `+frames`, `+vram=`) and panel model |
| `sw/` | Boot code, linker script, system test, predictor microbenchmark |
| `tools/` | Build/run scripts: `regress.sh` runs everything, `synth.sh` synthesizes a block |
| `site/index.html` | The interactive dashboard |
| `build/results.json`, `build/soc_run.log`, `build/fb.png` | Latest results, console log, GPU frame |

## Run
Needs `verilator` (5.x), `iverilog`, `yosys`, `riscv64-unknown-elf-gcc`, and riscv-tests
cloned to `/home/claude/ext/riscv-tests` (or set `RT=`).

```
./tools/build_isa.sh          # compile the official tests
make -C sw                    # compile the system test
./tools/regress.sh            # build all configs, run everything, collect results
```

## Honest scope
This is RTL verified in simulation, not fabricated silicon. The big cores are 3-wide out of order (flagships: 8-10 wide), FP runs one operation at a time (flagships: up to
16 FLOPs/clock with vectors), and there is no MMU yet. Flagship phone chips have multi-MB caches and tens of billions of transistors.
