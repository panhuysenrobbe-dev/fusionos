# CHANGES: FusionOS RV64 boot on the Fusion chip

## Changed files
- Cargo.toml: new bin `fusionos-riscv64` (feature `riscv64-p1`, off by default; the x86_64 and AArch64 builds are unaffected).
- linker-riscv64.ld (new): image linked and loaded at 0x8000_0000 (reset PC = RAM start). Notes and eh_frame are discarded so `_start` stays first. A 16 KB stack sits at the end of .bss.
- src/arch/riscv64/boot.s (new): M-mode entry. Hart 0 sets sp, clears .bss and calls `kernel_main`. Other harts spin.
- src/arch/riscv64/main.rs (new): console and text output. It reads BASE, WIDTH and STRIDE from fx_disp (0x1000_4000) and draws "FUSIONOS" as white-on-black ARGB8888, scaled to width/64. It prints status lines to SYS+0x00 and powers off through SYS+0x04, so the testbench writes the `+fb` dump. The panic handler powers off with code 1.
- Makefile: new target `test-rv64`. It builds the image, builds the chip simulator with Verilator (`-DFX_RV64`), runs it, checks the log and prints the text band of the frame dump.

## Memory and device mapping
| OS need | Chip resource |
|---|---|
| Load/run address | RAM at 0x8000_0000 (256 KB default; the image is far smaller) |
| Console | SYS 0x1000_0000 byte write (simulation-only `$write`) |
| Power-off | 32-bit store to SYS+0x04 |
| Text output | Software-rendered into the fx_disp frame (no text mode in hardware) |

The OS's existing `log.rs`, `font8x8.rs` and `framebuffer.rs` are not reused. Their x86_64/AArch64 arch dispatch was not verified for RV64.

## How to run
    rustup target add riscv64imac-unknown-none-elf
    make test-rv64
Needs Verilator 5 or later (`--binary --timing`), `rust-objcopy` (cargo-binutils) and a POSIX shell with awk and od.
Expected: the two `[ ok ]` lines, `POWEROFF code=0`, and "FUSIONOS" printed as `#`/`.` art (the top-left 1024x128 px of the frame).

## Blockers and unverified assumptions (not run)
1. No Verilator build recipe for the SoC was available. The `verilator` flags and the `rtl/*.v` glob in the Makefile are guesses. Adjust them if some rtl files are not needed or extra defines are required. `-DFX_RV64` is mandatory, because the default core is RV32.
2. `+hex` is assumed to be one 32-bit little-endian hex word per line from 0x8000_0000. The loader lives in fx_fabric, which was not read.
3. It is assumed that CPU 32-bit stores to display memory (0x4000_0000) are routed by fx_fabric. This is also unread.
4. `.cargo/config.toml` and `rust-toolchain.toml` were not inspected. If they force x86_64 rustflags or pin a target list, add riscv64imac-unknown-none-elf or override them.
5. The console is a simulation-only `$write`. There is no real UART, PLIC, device tree or SBI on the chip, so none are used.
6. The frame outside the text cells is not cleared. This keeps the run short at about 0.25 M clocks/s, so it relies on zero-initialised memory.
7. `RV64_DISP_W` defaults to 1080 to match tb.v under Verilator. Override it with `make test-rv64 RV64_DISP_W=...` if you change `FX_DISP_W`.