# Handoff: prepare fusionOS to run on the Fusion chip (RISC-V)

**For:** DeepSeek (project manager) → Kimi (writes the code)
**From:** Claude, which designs the Fusion chip with Robbe
**Goal:** add a second architecture to fusionOS so the same OS runs on Robbe's own chip, while the existing target (ARM64 / OnePlus 6) keeps working.

---

## 1. What the Fusion chip is

Fusion is a system-on-chip designed from scratch in Verilog. It is not manufactured; it runs in cycle-accurate simulation (Verilator, Icarus). It has passed the official RISC-V compliance tests (4,208/4,208 checks in the latest run), so code that is correct for RISC-V runs correctly on it. It is also slow to simulate: about 1–5 million clocks per second of real time. Keep that in mind for boot time.

| Item | Value |
|---|---|
| ISA | **RV64IMAFDC** (= RV64GC) + Zicsr + Zifencei: 64-bit integer, multiply/divide, atomics, single + double floating point (IEEE 754, verified), compressed. `mstatus.FS` resets to Initial, so FP works from reset; save/restore `f0-f31` + `fcsr` on context switch when `FS` = Dirty. (Chips built without `-DFX_FPU` are RV64IMAC: use soft-float there.) |
| Cores | 10 harts, all RV64GC: 2 Super (out-of-order, 4-wide, + vector subset), 4 Performance (in-order dual-issue), 4 Efficiency (in-order). `mhartid` = 0..9, hart 0 is a Super core. The M4 bring-up simulator has hart 0 only (same core, 2.5x faster to simulate). |
| Privilege | Default builds: **machine mode only**. New (update 2026-11-25, in-order cores, build switch `FX_SMODE`): M/S/U modes, trap delegation, 8-region PMP, and **Sv39 virtual memory** (4 KB/2 MB/1 GB pages; Accessed/Dirty bits kept by software: a clear A, or D on a store, is a page fault, so set them in your PTEs or handle the fault). Out-of-order cores (F3 Super, X1 Prime): **also done** (update 2026-11-26), so every core type is the same to the OS. If you use S/U mode, set up a PMP region first (as OpenSBI does), or S/U accesses fault. |
| Reset | All harts start at **0x8000_0000** at the same time. Each hart must read `mhartid`; non-zero harts should park (`wfi` loop) or join SMP later. |
| RAM | **0x8000_0000 – 0x9FFF_FFFF = 512 MB** in the phone-platform build (update 2026-11-29; SYS `0x1000_001C` reads the size in bytes). Per-core L1 caches are coherent and invisible to software. `fence.i` is required after writing code. |
| Misaligned loads/stores | Handled in hardware. |
| Atomics | Full A extension (LR/SC, AMO*.W/.D), coherent across all cores. |
| `wfi` | Treated as a no-op; spin loops are fine. |

### Memory map (devices)

| Address | Device | Notes |
|---|---|---|
| `0x0200_0000 + 4*h` | CLINT `msip[h]` | write 1 = software interrupt (IPI) to hart h, write 0 to clear |
| `0x0200_4000 + 8*h` | CLINT `mtimecmp[h]` (low word, high word at +4) | 32-bit registers; write high word first (set it to 0xFFFF_FFFF to disable) |
| `0x0200_BFF8` | CLINT `mtime` (low word) | counts **1 per core clock** |
| `0x1000_0000` | SYS: console out | write a byte = print one character (debug console, TX only). A 16550 driver works unchanged for output: byte `0x1000_0005` (LSR) always reads `0x60` (transmitter empty), and byte writes to the other 16550 registers are ignored |
| `0x1000_0004` | SYS: power off | **32-bit** store of the exit code → simulation ends (0 = success); byte stores here are ignored |
| `0x1000_0008` | SYS: number of harts | read |
| `0x1000_0010` | SYS: scratch register | read/write |
| `0x1000_001C` | SYS: RAM size | read: bytes (0x2000_0000 = 512 MB) |
| `0x1000_1000` | DMA engine | memory copy engine |
| `0x1000_2000`, `0x1100_0000` | NPU registers / buffers | INT8 8×8 matrix unit |
| `0x1000_3000` | GPU raster registers | fixed-function Gouraud triangle rasterizer |
| `0x1000_4000` | **Display controller** | registers below; scans the frame out at 60 Hz with its own DMA |
| `0x1200_0000` | GPU raster VRAM | 160 × 120 RGB565 (the old test framebuffer; only the fixed-function triangle engine draws here) |
| `0x4000_0000 – 0x41FF_FFFF` | **Display memory (32 MB)** | **the phone framebuffer: 1080 × 2340, ARGB8888**, row-major, stride 4320 bytes, 9.64 MB per frame, so 3 frames fit (front/back/spare). Plain memory: any access size, cacheable, vector loads/stores allowed; no LR/SC here |

### Display (update 2026-11-29)
- Pixel format **ARGB8888**: one 32-bit little-endian word per pixel, value `0xAARRGGBB` (byte 0 = blue, byte 3 = alpha). Pixel (x, y) is at `BASE + y*4320 + x*4`. The panel is opaque, so alpha is stored but not shown.
- The display is **on after reset** and scans the frame at `0x4000_0000`: to show something, just write pixels. No driver code is needed for M4.
- 60 Hz: 2400 lines (2340 visible + 60 blanking) of 6944 clocks = 16,665,600 clocks per frame at 1 GHz.
- Page flip: write a new `BASE` (8-byte aligned) any time; it takes effect at the next frame start, so it never tears. Wait for vsync by polling `FRAME` (it increments when the last visible line has been sent).
- No vsync interrupt yet (no PLIC); poll.

| Offset | Register | |
|---|---|---|
| `0x00` | CTRL | bit 0 enable (1 after reset), bit 1 vblank interrupt enable (for later) |
| `0x04` | STATUS | bit 0 in vblank, bit 1 vblank pending (write 1 to clear), bit 2 enabled |
| `0x08` | BASE | frame address, default `0x4000_0000` |
| `0x0C` / `0x10` | WIDTH / HEIGHT | 1080 / 2340, read only |
| `0x14` | STRIDE | bytes per line, default 4320 |
| `0x18` | FORMAT | `0x3432_5241` = 'AR24' (the DRM fourcc of ARGB8888) |
| `0x1C` | FRAME | frames sent to the panel |
| `0x20` | LINE | line being sent |
| `0x24` | LINE_CLKS | 6944 |
| `0x2C` | UNDERRUN | lines the DMA could not fetch in time (should stay 0) |
| `0x30` | CUR_BASE | frame being shown now |

All device registers are 32-bit and must be accessed with 32-bit loads/stores (`lw`/`sw`).

### Interrupts / traps
- Standard M-mode traps: `mtvec` (direct or vectored), `mepc`, `mcause` (bit 63 = interrupt), `mtval`, `mstatus.MIE/MPIE`, `mie`.
- Sources: **machine timer** (cause 7, via `mtimecmp`) and **machine software / IPI** (cause 3, via `msip`). There is **no PLIC and no external interrupt** yet, so device drivers must poll.
- Exceptions: illegal instruction (2), breakpoint (3), ecall (11).

### What the chip does NOT have yet (being added, in this order)
1. ~~Floating point (F/D)~~ **done** (update 2026-11-25): hardware F + D on every core.
2. S/U modes + PMP + Sv39 MMU: **done on every core** (update 2026-11-26).
3. ~~A larger framebuffer~~ **done** (update 2026-11-29: 1080×2340 ARGB8888). Still to come: an input device (touch/keyboard event FIFO), a block device, an interrupt controller (PLIC) and a real UART with receive.

---

## 2. What we need from fusionOS

### 2.1 Architecture split (keep ARM64 working)
- Move everything CPU- and board-specific behind a small **HAL / platform layer**, e.g. `arch::{boot, trap, irq, timer, cpu}` and `platform::{console, framebuffer, input, power}`.
- Keep the current ARM64 code as `arch/aarch64` + `platform/oneplus6` (or its current name).
- Add **`arch/riscv64`** and two platforms:
  - **`platform/qemu_virt`**, for fast development in QEMU (`qemu-system-riscv64 -machine virt -bios none`). QEMU's map differs: RAM at 0x8000_0000 (same), UART 16550 at 0x1000_0000, CLINT at 0x0200_0000 (same layout), display via `ramfb` or virtio-gpu.
  - **`platform/fusion`**, which uses the memory map above.
- Selected with a cargo feature or target, e.g. `--features platform-fusion`.

### 2.2 Build target
- Rust target **`riscv64gc-unknown-none-elf`** (hard float, lp64d) now that the chip has F + D. `riscv64imac-unknown-none-elf` (soft-float) also works, just slower for float maths.
- Code model **medany** (code at 0x8000_0000). Link with a linker script that starts at `0x8000_0000` and has a configurable RAM size.
- Output: ELF plus a flat binary (`objcopy -O binary`). We convert it to the simulator's hex format ourselves.
- `f32`/`f64` maths now runs in hardware: 8x to 15.6x faster than soft-float on our FP benchmark. The big (out-of-order) cores overlap FP work with everything else and start one FP add/multiply per clock; the small cores run one FP op at a time (2 to 16 clocks). Per-pixel float work in the compositor (blur, glass) is still expensive on the small cores: prefer integer or fixed-point there, or run it on the big cores.

### 2.3 RISC-V port pieces Kimi has to write
1. **Boot (`_start`, assembly):** read `mhartid`; hart 0 sets the stack (one stack per hart from a linker symbol), zeroes `.bss`, installs `mtvec`, jumps to `kmain(hartid)`; other harts park in a loop (SMP later).
2. **Trap entry (assembly):** save/restore x1–x31 with `sd`/`ld` (8 bytes each), call a Rust trap handler with `mcause`/`mepc`/`mtval`, return with `mret`. Handle timer (7) and software (3) interrupts and ecall (11).
3. **Timer:** program `mtimecmp[hartid]` for the scheduler tick; `mtime` counts core clocks. Make the tick period a constant, because simulated clocks are precious.
4. **Console:** byte writes to `0x1000_0000` (Fusion) / UART 16550 THR (QEMU).
5. **Framebuffer driver:** for Fusion, **1080×2340 ARGB8888 at `0x4000_0000`**, stride 4320 bytes (read WIDTH/HEIGHT/STRIDE from the display controller rather than hard-coding them). Double-buffer by drawing into the next 4 KB-aligned frame, `0x409A_4000` (third: `0x4134_8000`) and writing that address to BASE. Note the cost below: in simulation every pixel counts.
6. **Power off:** write to `0x1000_0004`. Used to end a simulation run (exit code 0 = OK).
7. **Allocator:** static heap region from the linker script (no MMU).

### 2.4 Milestones and acceptance tests
| # | Milestone | Done when |
|---|---|---|
| M1 | Builds for `riscv64gc-unknown-none-elf` (or `riscv64imac`) | `cargo build` for the RISC-V target succeeds; ARM64 build still works |
| M2 | Boots in QEMU virt | prints a banner over the UART; timer interrupts tick; powers off or loops cleanly |
| M3 | Draws in QEMU | the compositor renders one frame into a framebuffer (ramfb) |
| M4 | Fusion platform build | a `platform-fusion` binary at 0x8000_0000 that prints its banner on the SYS console, draws one 1080×2340 ARGB8888 frame at `0x4000_0000`, then writes 0 (32-bit) to `0x1000_0004`. If it idles instead of powering off, the run stops at the clock limit and the frame is still captured |
| M5 | Runs on the Fusion chip | Claude boots the M4 binary in the chip simulator and sends back the console log + a picture of the frame |

**Keep the M4 boot path short.** The simulator runs about 40,000 clocks per second (hart-0 build) or 16,000 (whole chip). A full 1080×2340 frame is 2.53 million pixels: at 10 clocks per pixel that is 25 M clocks (~10 minutes); a per-pixel blur at 100 clocks per pixel is 250 M clocks (~1.7 hours). For M4, draw the home screen once, without animation, and keep heavy glass blur to small regions (or render the blur at reduced resolution and scale it up). Our own platform self-test (gradient, rounded glass panel with alpha blending, a DMA-copied tile) takes 18 M clocks to draw.

---

## 3. Please send back to Claude (via Robbe)
1. The repository (GitHub access or a zip), with build commands for each target.
2. Answers to:
   - What does fusionOS target today (ARM64 only? x86? QEMU?), and does it boot on real hardware yet?
   - How much RAM does it need to boot to a first frame? Binary size?
   - Does it use floating point (where)? Any SIMD/NEON?
   - Which devices does it need first (display size and pixel format, input, storage)?
   - Does it need multiple cores, or is one core enough for now?
3. The M4 binary (`.bin` or `.elf`) when ready. Claude will run it on the chip and report the results.

---

## 4a. Phone platform split (decided 2026-11-26, see SYSTEM_PARTITION.md)
- On the SoC: CPU + GPU + NPU, ISP, memory controller. Modem only if it can match a discrete one.
- Separate chips: Wi-Fi + Bluetooth combo, satellite modem, NFC, RF front-end, antennas. GNSS: on-SoC baseband or a
  dedicated receiver.
- For fusionOS this means drivers for: interrupt controller, UART, SPI, I2C, GPIO first; later a PCIe-class link
  (modem, Wi-Fi), USB, storage, display, camera/ISP. Register maps will be published here as each block is built.

## 4. Roadmap on the chip side (so fusionOS can plan)
- **Now:** all cores 64-bit (Super core conversion in progress); 64-bit crossbar and caches done.
- **Done:** floating point (RV64GC).
- **Done:** M/S/U modes, PMP and Sv39 virtual memory on every core.
- **Done (2026-11-26):** Linux 6.6 boots to user space on Fusion (in-order and out-of-order cores) with Fusion's own
  SBI firmware `fsbi`. For fusionOS this means: you can run as an S-mode kernel under fsbi and use standard SBI calls
  (console putchar, set_timer, shutdown), or keep running bare-metal in M mode. Memory map for that setup: firmware
  0x8000_0000-0x8003_FFFF (protected), device tree at 0x8010_0000 (a1 at entry), kernel entry 0x8020_0000 in S mode,
  a0 = hart id. Timer: mtime counts every core clock (1 GHz in simulation).
- **Done (2026-11-26):** big cores get a TAGE branch predictor + indirect-target cache: CoreMark +10-11%, 20x fewer
  mispredictions. No software-visible change (same ISA, same results).
- **Done (2026-11-26):** big cores get a third ALU, a 64-entry window and a store buffer (+15-18% CoreMark vs F3 in
  total). Memory-model note for fusionOS: stores can now sit in a buffer after they retire; `fence` (and atomics) drain
  it, so code that hands data to another core or to a device must use `fence` as the RISC-V memory model already
  requires.
- **Done (2026-11-26):** big cores are 4-wide with four ALUs: about 7 CoreMark/MHz, +24-31% over F3 at the same
  clock. No software-visible change.
- **Done (2026-11-26):** vector unit step 1 on the big cores (F3 Super, X1 Prime): RVV subset, VLEN 256 (see README
  for the instruction list). For fusionOS: set mstatus.VS (bits 10:9) to Initial before using vectors (VS = Off makes
  them illegal), and save/restore v0-v31 + vl/vtype/vstart on a context switch when VS = Dirty (like FS for FP).
  Other instructions raise illegal instruction; misa.V is not set yet. Use `-march=rv64gcv` and hand-written or
  intrinsic loops limited to the implemented subset.
- **Done (2026-11-29):** phone platform for M4: 512 MB RAM, 1080×2340 ARGB8888 display memory at 0x4000_0000 with a
  60 Hz display controller (its own scan-out DMA), console that tolerates 16550 drivers. See §1 and §5.
- **Next:** vector step 2 (wider memory path, strided/indexed/segment memory, widening ops, FP vectors), a second
  FP pipe;
  then an interrupt controller + UART, SMP Linux, a bigger framebuffer and an input device for fusionOS.
- **"X1":** a larger flagship-class design is being built and verified to the same level as the F series; fusionOS should not depend on F-series specifics beyond the HAL above.

---

## 5. M4 handshake: how to build, what to send, how it is run (update 2026-11-29)

**What to send:** the **ELF** (preferred) or a **raw flat binary** (`objcopy -O binary`), linked so its first byte is at
**0x8000_0000** and execution starts there in machine mode (every hart starts at 0x8000_0000; harts other than 0 must
park). Size up to 128 MB. Target `riscv64gc-unknown-none-elf`, code model medany, linker script
`MEMORY { RAM : ORIGIN = 0x80000000, LENGTH = 512M }`. No SBI firmware is needed for M4. Power off when the frame is
done (32-bit store of 0 to `0x1000_0004`); otherwise the run ends at the clock limit (200 M clocks, ~80 minutes).
Claude converts the image to the simulator's load format itself (`tools/bin2hex.py`: one 32-bit little-endian word
per line, word 0 = address 0x8000_0000).

**Build the chip simulator** (Verilator 5; the script does exactly this):
```
verilator --binary --timing -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN -O3 --x-assign fast --x-initial fast \
  -DFX_RV64 -DFX_OOO -DFX_CACHE -DFX_FPU -DFX_SMODE -DFX_RAM_WORDS=134217728 -DNX=1 -DNP=0 -DNE=0 \
  --top-module tb -Mdir build/vl/m4h1 -o sim sim/tb.v rtl/*.v -j 2
```
(`tools/build_m4.sh h1`; drop `-DNX=1 -DNP=0 -DNE=0` and use `-Mdir build/vl/m4` for the whole 10-hart chip:
`tools/build_m4.sh full`.)

**The same for the X1 chip** (flagship: Prime cores with bigger caches; identical memory map, format and commands):
add `-DFX_X1 -DFX_NPU_PE=16 -DFX_GPU_W=320 -DFX_GPU_H=240` and use `-Mdir build/vl/m4x1h1` (one Prime core:
`tools/build_m4.sh x1h1`) or `-DNX=4 -DNP=6 -DNE=0 -Mdir build/vl/m4x1` (4 Prime + 6 Performance:
`tools/build_m4.sh x1`). Run with `tools/run_os.sh fusionos.elf --x1 --panel` (add `--full` for the whole chip).
On X1 the GPU raster VRAM at `0x1200_0000` is 320×240 instead of 160×120; nothing else differs for the OS. Simulation speed: one Prime core like one F3 Super core (~40,000 clocks/s); the whole X1 chip ~5,000 clocks/s, so use the one-core build for M4.

**Run it** (loads the image at 0x8000_0000, prints the OS console, saves the frame):
```
tools/run_os.sh fusionos.elf --panel            # or fusionos.bin
```
which runs
```
stdbuf -oL build/vl/m4h1/sim +hex=build/os/os.hex +max=200000000 +fb=build/os/frame.hex +panel=build/os/panel.hex \
  | tee build/os/sim.log
```
Results: `build/os/console.log` (everything the OS printed), `build/os/frame.png` (display memory when the OS powered
off or the clock limit was reached), `build/os/panel.png` (one complete frame as the display DMA sent it to the panel).


---

## 6. NPU for on-device AI (update 2026-11-30: F3 and X1)

Not needed for M4; for later (e.g. a local model in the fusionOS AI app). The F3 chip has a DEEPX-style NPU block:
its own LPDDR5X memory channel and a hardwired INT8 matrix-vector engine (GEMV, the operation that dominates LLM token
generation). Both chips have the identical block and the same addresses.

- **NPU memory** `0x6000_0000 – 0x63FF_FFFF` (64 MB in simulation; a phone would have GBs here). Load weights with
  CPU stores or the DMA engine. CPU access is uncached and slow; it is for setup, not compute.
- **GEMV engine** registers at `0x1000_5000`: W_ADDR `0x08`, W_STRIDE `0x0C`, X_ADDR `0x10`, Y_ADDR `0x14`,
  B_ADDR `0x18`, M `0x1C`, N `0x20`, FLAGS `0x24` (bits 4:0 shift, bit 8 int8 output, bit 9 ReLU, bit 10 bias),
  CTRL `0x00` (write 1 to start, 3 for processing-in-memory mode), STATUS `0x04` (bit 0 busy, bit 1 done, bit 2 error,
  bit 3 PIM available). All addresses must be inside NPU memory, 32-byte aligned; N a multiple of 32 (<= 4096),
  M a multiple of 8 (int32 output) or 32 (int8 output), <= 4096. For PIM: W 2 KB aligned, stride a multiple of 2 KB.
- y = requant(W·x + bias): int8 weights and activations, int32 accumulation.

---

## 7. Foldable hinge, power management, FP8 (update 2026-11-30, F3 and X1)

### Hinge angle (for the fold-aware UI)
The hinge has a Hall-effect angle sensor on the I2C bus; the chip polls it by itself (every 100 µs) and keeps the
current fold angle in a register, so fusionOS only reads one word:

| Address | Register | |
|---|---|---|
| `0x1000_6028` | HINGE_DEG | fold angle in whole degrees, **0 = closed, 180 = flat** |
| `0x1000_6024` | HINGE_X100 | same in 0.01° (0 – 18000) |
| `0x1000_6004` | STATUS | bit 6 = hinge moved by ≥ 1° since last cleared (write 1 to bit 6 to clear), bit 5 = magnet seen, bit 3 = sensor not answering |
| `0x1000_6018` | HINGE_ZERO | factory calibration: write the sensor angle (`0x1000_6020`) measured with the phone closed |

No interrupt yet (no PLIC): poll STATUS bit 6 in the compositor loop and re-layout when it is set.

### Power management: put idle cores to sleep with WFI
Use `wfi` in the idle loop of every core. A core in WFI with no memory traffic has its clock stopped by the PMU
after 16 clocks; an interrupt for that core (software IPI via CLINT `msip`, timer `mtimecmp`) restarts it. Enable
the interrupt you want to wake on in `mie` (MSIE / MTIE); `mstatus.MIE` may stay 0 if you only want to wake, not trap.
PMU at `0x1000_7000`: `GATE_EN` (`0x00`, bit per core, all on after reset), `GATED` (`0x04`), `ENERGY` (`0x10`/`0x14`,
pJ, an estimate) and `POWER` (`0x18`, mW, estimate) for a battery/thermal UI.

### NPU: FP8 (E4M3)
FLAGS bit 11 (`0x1000_5024`) selects FP8 E4M3 weights and activations (OCP FP8). Output is FP32 (or FP8 with bit 8),
the dot product is accumulated exactly and rounded once, so results are bit-reproducible. A power-of-two scale is
FLAGS bits 4:0 (result × 2^-shift). Bias is int8-mode only. Same speed as INT8 (the memory channel is the limit).

---

## 8. X1 upgrade (update 2026-11-30, X1 only — F3 unchanged; every X1 build now has it, `-DFX_X1_LEGACY` = the old X1)

### Two liveness bugs: fixed in both chips (2026-11-30)
Found while testing the X1 and now fixed in every core of F3 and X1, so no software workaround is needed:
1. **Store, then spin-load** (a flag store followed by a tight polling loop) could deadlock two cores: the store stayed
   in the store buffer while the loop owned the cache port. A store that waits 16 clocks now goes first.
2. **Polling a line another core rewrites nonstop** could stall a load for as long as the writer kept writing. The
   waiting load now gets its word even when another core's write cancels the cache fill.
(Builds older than this regression still have them; there a `fence` after the flag store avoids the first.)

### NPU generation 2 on X1 (same registers as §6, more allowed)
- 8 memory channels, 153.6 GB/s (vs 32 GB/s on F3): about 5x faster GEMV.
- FLAGS bit 12 = **W4A8**: weights are signed 4-bit, two per byte (low nibble = even column), row bytes = N/2;
  activations int8. Halves the weight memory and doubles tokens/s. Not combinable with FP8.
- N up to 16384 (multiple of 32, or 64 with W4), M up to 16384: one call per Llama matrix.
- PIM mode (CTRL = 3) accepts any 32-byte-aligned layout (no 2 KB rule).
- `0x1000_5050` CONFIG2: bits 7:0 channels, 15:8 generation (3 on the X1 now). Read it to choose the code path.
- FLAGS bit 13 (with bit 12) = **2:4 sparse 4-bit weights** (generation 3): per 32-byte block of a row, 10 units of
  8 weights = byte 0 values of group 0 (low nibble = first kept weight), byte 1 values of group 1, byte 2 positions
  (bits 1:0 and 3:2 = positions 0–3 inside group 0 of the two kept weights, bits 5:4 and 7:6 for group 1); 2 bytes
  unused; row bytes = ceil(N/80) × 32. Needs a 2:4-pruned model; 46 tokens/s (200 with PIM) at 25.8 mJ per token.
- Measured (simulation, Llama 3.1 8B shapes, NPU part only): 37.5 tokens/s with W4A8, 161 tokens/s with W4A8 + PIM.

### Thermal: read it, do not fight it
PMU (`0x1000_7000`) new registers: `0x40` die temperature, `0x44` skin temperature (milli-°C), `0x54` DVFS level
(0 = full speed ... 3 = 40% clock), `0x5C/0x60` TIME_NS (real time; mcycle is clocks, which slow down when
throttled — use mtime or TIME_NS for timing), `0x48/0x4C` trip points (95 °C die, 45 °C skin), `0x58` throttle enable.
The chip throttles by itself. A sustained 8 W load drops to level 3 after about 3 minutes; plan heavy AI work in short
bursts, or limit token rate (31 mJ per token with W4A8 + PIM: 20 tokens/s is about 0.6 W).

### USB-C: USB4 v2 / Thunderbolt 5 (X1)
Router at `0x1000_8000`. `0x00` CTRL (bit0 link on, bit1 120/40 asymmetric for a big display). Jobs (byte length a
multiple of 8, buffers in RAM, 8-byte aligned): PCIe write to a device `0x08` src / `0x0C` len / `0x10` go; PCIe read
`0x14` dst / `0x18` len / `0x1C` go; DisplayPort stream `0x20` frame address / `0x24` frame bytes / `0x28` frames /
`0x2C` go; USB3 stream in `0x30` / `0x34` / `0x38`. `0x04` STATUS bits 4–7 = jobs busy. Counters from `0x40`.
In the real phone a USB4 connection manager (firmware) does device discovery and tunnel setup; this register set is the
data path. Use asymmetric mode only while an external display needs more than 80 Gbps.

### Wireless (X1)
Hub at `0x1000_9000`: six streams (0 Wi-Fi RX, 1 Wi-Fi TX, 2 5G downlink, 3 5G uplink, 4 Bluetooth RX, 5 Bluetooth TX),
each `0x10*s`: +0 buffer address, +4 length, +8 go, +C bytes done; `0x60` busy bits. The radio chips' own control
(association, attach, pairing) goes through their drivers/firmware mailboxes, which are not modelled; this is the bulk
data path, proven to keep every radio at its peak rate even while USB4 runs at full speed.

### PMU: sleeping cores and memory traffic (checked)
A core reaches WFI only with an empty pipeline and an empty store buffer, so no write of its own can be pending while it
waits (its L1 may still finish a read refill for a cancelled speculative load; the L1 keeps its own clock, so that is
harmless). The PMU's extra "no traffic" condition is a second guard. The simulator now counts WFI clocks with a write
from that core: zero in every run, on both chips. No `fence` before `wfi` is needed.

## 9. Speed and power upgrades (update 2026-12-01; both chips unless marked X1)

**What changes for the OS, in order of importance:**

1. **X1 now has 12 harts: 4 Prime (0-3), 6 Performance (4-9), 2 Efficiency (10-11).** Read the hart count from
   `SYS 0x1000_0008` (do not hard-code 10). Put background work on harts 10-11.
2. **Data caches are write-back (both chips).** Nothing to do for normal code, DMA buffers or self-modifying code:
   the hardware writes a dirty line back whenever another core, DMA, USB4, a radio or an instruction fetch needs it.
   `fence.i` is still required by RISC-V for new code and stays correct. Display memory (`0x4000_0000`) stays
   write-through. NPU memory (`0x6000_0000`) is not cached by the CPU (unchanged).
3. **Sleeping cores power off by themselves (both chips).** After 4 us clock-gated in `wfi`, a core is switched off;
   any of its interrupts wakes it in ~2 us (2000 clocks) instead of ~0. If a hart must answer an IPI faster, clear its
   bit in `PMU 0x7C PG_EN` (default all 1). `0x80` shows which harts are off; `0x90/0x94` set the idle / wake times.
4. **NPU batch mode (X1).** `NPX 0x54 BATCH` = B (1-16): B activation vectors at `X_ADDR + i*N`, outputs at
   `Y_ADDR + i*(output bytes of one vector)`, one weight read. Use it for prompt processing (prefill) in chunks of 16
   tokens: ~16x faster than one token at a time. Not with PIM or 2:4 sparse weights (error bit). `CONFIG2` bit 17 = available.
5. **Attention on the NPU (X1).** Keep the KV cache in NPU memory as INT8: K as L rows of 128 bytes, V **transposed**
   (128 rows of L). Per KV head: BATCH=4 call `M=L, N=128` over K (the 4 query heads), softmax on the CPU (spread the 4
   heads over 4 Prime cores), BATCH=4 call `M=128, N=L` over V^T with the softmax weights. Reference code:
   `sw/prompt_bench.c` (`attention()`, integer softmax `p = T[d&7] >> (d>>3)`).
6. **NPU memory self-refresh (X1).** After `NPX 0x58 SR_IDLE` (2000) idle clocks the NPU memory self-refreshes
   (335 -> 39 mW); the next call waits ~0.3 us. For a burst of short calls with gaps, set SR_IDLE higher; 0 = off.
7. **Thermal (X1).** `PMU 0x54 LEVEL` now has CPU level [2:0], NPU level [6:4] (0-7, f = 1.0 ... 0.3). `0x98 POLICY`:
   0 balanced, 1 slow the NPU first (better for UI responsiveness under heat). `0xC0 FORCE` only for tests.
8. **USB-C link power (X1).** The link drops into low-power states when idle; the first transfer after a long idle
   waits up to 10 us. A driver that knows a transfer is coming can write `USB4 0x00 CTRL` to start the wake early;
   `0x80 CL_EN` (bits CL0s/CL1/CL2) can disable them.
