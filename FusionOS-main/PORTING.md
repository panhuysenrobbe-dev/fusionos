# fusionOS ARM64 Porting Audit

**Target:** `aarch64-unknown-none`, first on QEMU `virt`, then on Snapdragon 845 / OnePlus 6.  
**Audit snapshot:** Part 7 complete, x86_64 CI green at 145 VGA / 148 framebuffer tests.  
**Status:** architecture audit only. This document intentionally adds no ARM64 implementation.

## 1. Scope and non-goals

The port must preserve fusionOS's kernel-side models, microkernel syscall boundary, agent-first UI, compositor semantics, task isolation, and CI discipline. It must not fork those systems into an ARM-specific UI or agent implementation.

The first ARM64 milestone is a single-core EL1 kernel on QEMU `virt`, using a Device Tree Blob (DTB), a PL011 UART, the ARM Generic Timer, GICv3, and a linear framebuffer. The OnePlus 6 comes only after that platform is stable. Phone bring-up additionally requires an unlocked boot path, Android boot-image/AVB handling, the phone's DTB, and device-specific display, touch, storage, and power drivers; none of those are assumed to work merely because QEMU boots.

Non-goals for the initial port:

- SMP, big.LITTLE scheduling, CPU idle, thermal management, and power management.
- AArch32 compatibility, EL2 hypervisor support, or secure-world/TrustZone integration.
- Arbitrary 16 KiB/64 KiB page-granule support. Start with the ARM64 4 KiB granule and four-level, 48-bit virtual addresses.
- A native Android application runtime. Existing fusionOS apps remain separate user tasks behind the same syscall ABI.

## 2. Architectural split to introduce before porting

Keep portable code outside architecture modules and put the ISA-facing implementation behind one small internal API:

```text
src/
  arch/
    mod.rs                 # selects exactly one target implementation
    x86_64/               # current GDT/IDT/CR3/SYSCALL/APIC/PIT code
    aarch64/              # future vectors/TTBR/SVC/GIC/generic-timer code
  boot/
    mod.rs                # BootInfo contract consumed by portable code
    multiboot2.rs         # current PC boot protocol
    dtb.rs                # future QEMU/phone boot protocol
  platform/
    mod.rs                # console, timer, IRQ controller, input, display
  apps/                   # portable kernel-side models
  ui/                     # portable except app launch/blob emission
  memory/                 # frame allocator/heap + arch-specific VM backend
```

`src/arch/mod.rs` should expose operations, not register names: initialize exception handling, enable/disable local IRQs, wait for an interrupt, switch address spaces, switch task contexts, enter user mode, and flush the required translation/cache state. Portable code must not import `gdt`, `apic`, `pic`, or x86 paging symbols directly.

Use `#[cfg(target_arch = "x86_64")]` and `#[cfg(target_arch = "aarch64")]` at module boundaries. Do not scatter target cfgs through compositor, agent, settings, or app-model functions.

## 3. Complete x86 assembly inventory

The following files contain `asm!`, `global_asm!`, naked entry stubs, or standalone x86 assembly. Each needs an ARM64 replacement or an architecture-independent rewrite.

| Current file | x86_64 responsibility | ARM64 replacement |
|---|---|---|
| `boot/boot.asm` | NASM Multiboot2 header; 32-bit protected-mode entry; bootstrap GDT; PAE/long mode; PML4/PDPT/PD setup; CR0/CR3/CR4 and EFER writes; higher-half jump; initial stack; `_start` call | AArch64 reset/kernel entry in assembly; preserve the DTB pointer; establish EL1 and a known stack; clear BSS if the loader did not; build early L0–L3 tables; program `MAIR_EL1`, `TCR_EL1`, `TTBR0_EL1`/`TTBR1_EL1`, then `SCTLR_EL1.M`; branch to the higher-half alias and call Rust. No NASM, Multiboot header, segmentation, PAE, or EFER. |
| `src/gdt.rs` | `lgdt`, far return, segment-register loads, `ltr`; GDT selectors; TSS; RSP0; IST stacks | ARM64 has no GDT/TSS segmentation. Use EL0/EL1, `SP_EL0`/`SP_EL1`, and a per-task kernel-stack pointer reached through a current-task pointer such as `TPIDR_EL1`. `VBAR_EL1` belongs to exception setup, not a GDT replacement table. Critical handlers switch to dedicated stacks in software where required. |
| `src/interrupts.rs` | IDT descriptors; `lidt`; x86-interrupt ABI; exception/IRQ stubs; `iretq`; catch-all vector block; CR2/#PF decoding | Install a 16-entry AArch64 exception vector table through `VBAR_EL1`. Write stubs for synchronous, IRQ, FIQ, and SError entries from EL1/EL0. Save registers explicitly; use `ELR_EL1`, `SPSR_EL1`, `ESR_EL1`, and `FAR_EL1`; return with `eret`. Page faults become instruction/data aborts, classified from `ESR_EL1`. |
| `src/io.rs` | `in`/`out` port I/O; `rdmsr`/`wrmsr`; GS-base MSR constants; `rdtsc` | Replace port I/O with volatile MMIO plus appropriate ARM barriers. Replace MSRs with `mrs`/`msr` system-register accessors. Replace TSC measurement with the generic counter (`CNTPCT_EL0` or `CNTVCT_EL0`, using `CNTFRQ_EL0` for units). Per-task scratch moves to `TPIDR_EL1` or an explicit scheduler field. |
| `src/main.rs` | `hlt`, `sti`; `abi_x86_interrupt`; x86-specific boot order and test machine-code fixtures | Use `wfi` for idle and PSTATE.DAIF masking for interrupt control. Remove the x86 interrupt feature. Boot from a generic `BootInfo`, initialize the selected interrupt controller, and keep portable tests separate from ISA-specific fixtures. |
| `src/memory/paging.rs` | `invlpg`; CR3 reads/writes; x86 page-table bit layout and TLB rules | Replace with TTBR register access and ARM TLB maintenance (`tlbi` with the correct scope/ASID, followed by required `dsb`/`isb`). Implement ARM descriptor bits, access flag, shareability, memory attributes, AP permissions, and PXN/UXN rather than translating x86 flag numbers. |
| `src/scheduler.rs` | CR3 switching; RFLAGS/GS/MSR manipulation; inline address-space and entry-path assumptions | Switch the user address space through `TTBR0_EL1`; keep the kernel in `TTBR1_EL1`. Save/restore the current-task pointer and per-task stack metadata. Replace CR3 diagnostics with architecture-neutral address-space-switch counters. |
| `src/spinlock.rs` | `pushfq`/`cli` and RFLAGS restoration in IRQ-safe locking | Save/mask PSTATE.DAIF interrupt bits and restore the previous state. Keep Rust `Acquire`/`Release` atomics; audit handwritten assembly and MMIO separately because ARM is weakly ordered. `core::hint::spin_loop()` is already portable. |
| `src/syscall.rs` | SYSCALL/SYSRET MSRs (`EFER.SCE`, `STAR`, `LSTAR`, `FMASK`); `swapgs`; register-frame assembly; ring-3 return | Enter with `svc #0`; decode the synchronous exception and return with `eret`. A sensible blob ABI is syscall number in `x8`, arguments in `x0..x5`, result in `x0`. Keep the existing numeric syscall table and errno semantics, but replace every register-frame and stack-switch detail. |
| `src/task.rs` | `switch_context`; SysV callee-saved frame; task trampolines; timer IRQ stub; `swapgs`; `iretq` user entry | Implement an AAPCS64 context with `x19..x29`, `x30`/LR, SP, and required PSTATE state. Exception frames additionally save general registers, `ELR_EL1`, `SPSR_EL1`, and user SP. Enter EL0 through a constructed exception frame and `eret`. Save SIMD/FP state too if kernel or user tasks are allowed to use it. |

`src/user_emit.rs` contains no inline assembly, but it is just as architecture-specific: it manually emits x86_64 opcodes for every bundled ring-3 application. It needs a separate AArch64 encoder; see section 7.

## 4. Firmware, boot, build, and CI inventory

| File | Current PC dependency | Required ARM64 direction |
|---|---|---|
| `x86_64-unknown-none.json` | x86 data layout, `-mmx,-sse,+soft-float`, large code model, x86 linker script | Add/select an `aarch64-unknown-none` target. Do not copy x86 feature flags. Decide explicitly whether kernel FP/SIMD is forbidden (soft-float) or fully context-switched. |
| `.cargo/config.toml` | Default x86 JSON target; links `boot/boot.o`; builds core/alloc/compiler_builtins | Make target and boot object target-specific. Continue building `core`, `alloc`, and `compiler_builtins`; retain no-external-crate and panic=abort policies. |
| `linker.ld` | `elf64-x86-64`, 1 MiB PC load address, Multiboot header placement, x86 higher-half VMA/LMA layout | Use an AArch64 ELF linker script and the loader's actual physical base. Preserve a deliberate higher-half/direct-map layout and explicit LMA/VMA handling. Do not assume the PC 1 MiB address. |
| `Makefile` | NASM, GRUB ISO, `qemu-system-x86_64`, PC serial log | Add an AArch64 toolchain path and `qemu-system-aarch64 -M virt` job with PL011 serial. Package a raw/ELF kernel as required by QEMU; phone packaging is a later target. Keep x86 jobs as regression gates. |
| `grub.cfg` / ISO layout | GRUB Multiboot2 loading | Not used by the initial QEMU `virt` or Android-phone boot path. A UEFI boot option may be added later, but it is a different protocol from Multiboot2. |
| `src/multiboot.rs` | Multiboot2 tags for RAM, framebuffer, ELF sections, and ACPI RSDP | Replace at the boot boundary with validated DTB parsing. Produce generic `MemoryRegion`, `FramebufferInfo`, kernel-range, and firmware-data records so the allocator and UI do not learn DTB details. Reserve DTB, kernel, initramfs, and firmware-reserved ranges. |
| `src/acpi.rs` | Legacy RSDP scan and MADT parsing for LAPIC/IOAPIC routing | Use DTB `memory`, `reserved-memory`, `chosen`, GIC, timer, UART, and device interrupt properties on the phone/QEMU platform. ARM ACPI support is unnecessary for this target. |
| `.github/workflows/*` | x86_64 build and both x86 QEMU test modes | Add an ARM64 build immediately when implementation starts, then a QEMU `virt` test job. Require the exact `FUSION-TESTS: PASS n FAIL 0` line; architecture-specific test counts may differ only when explicitly accounted for. |

## 5. Interrupt controller, timer, and PC device inventory

| Current file | x86/PC hardware assumption | ARM64 / Snapdragon 845 replacement |
|---|---|---|
| `src/apic.rs` | LAPIC/IOAPIC MMIO, IA32_APIC_BASE MSR, LVT timer, fixed vectors, EOI model | GICv3 on Snapdragon 845: GICD + per-CPU GICR and the GIC CPU-interface system registers (`ICC_*_EL1`). Parse SPI/PPI/SGI IDs, trigger, and routing from DTB. Acknowledge and EOI through GIC registers. Do not preserve x86 vector numbers as hardware IDs. |
| `src/pic.rs` | Dual 8259 PICs, I/O ports, IRQ0..15 remapping and masks | Delete from ARM builds. GIC distributor/redistributor and CPU-interface priority/mask controls replace it. |
| `src/timer.rs` | PIT channel 0 at 1.193182 MHz, ports 0x40/0x43, 100 Hz periodic IRQ | ARM Generic Timer: read `CNTFRQ_EL0`, program `CNTP_TVAL_EL0`/`CNTP_CTL_EL0` (or the selected EL1 timer), route its PPI through GIC. Preserve `ticks()`, `uptime_ms()`, tick hooks, and `frame_clock` semantics. The clock source may change; the UI deadline API must not. |
| `src/serial.rs` | 16550 UART at COM1 I/O port 0x3F8 | PL011 MMIO UART on QEMU `virt`; a platform-specific debug UART on the phone. Keep the `fmt::Write`/log-router interface and bounded transmit waits. Do not assume a OnePlus 6 debug UART is user-accessible. |
| `src/keyboard.rs` | PS/2 IRQ1, port 0x60, scancode set 1 | VirtIO-input or another QEMU input device; I2C-attached touch/keys on the phone. Keep only the pure decoder if a PC target still needs it. Feed semantic key events into the unchanged UI input router. |
| `src/mouse.rs` | PS/2 controller ports and relative 3-byte packets | Absolute touchscreen events on the phone, or VirtIO-input on QEMU. Map contact down/move/up to the existing tap/long-press/gesture layer; do not emulate touch by accumulating PS/2-style relative motion. |
| `src/rtc.rs` | CMOS RTC at ports 0x70/0x71, BCD/status registers | PMIC/device RTC described by DTB, with a clearly defined UTC/time-source policy. Keep `RtcTime` and the Clock/World Clock models independent of the register interface. Monotonic alarms continue to use the generic timer, never wall-clock jumps. |
| `src/vga_buffer.rs` | VGA text memory at physical 0xB8000, 80x25 cells | No equivalent on QEMU `virt` or the phone. Compile it only for x86. Use serial plus framebuffer logging during ARM bring-up. |
| `src/framebuffer.rs` | Multiboot2 framebuffer tag and PC display mode | Obtain base, pitch, dimensions, and pixel format from simplefb/DTB or UEFI GOP. On the phone, initially reuse a bootloader-provided continuous-splash framebuffer; a native Snapdragon display driver is a separate major project. |
| `src/log.rs` | Fans out to VGA, serial, and framebuffer | Keep the router, but make sinks optional platform backends. Early ARM boot must not call a VGA sink. |

## 6. Memory-management audit

### 6.1 What is portable

- `src/memory/frame_allocator.rs`: the bitmap algorithm, frame ownership, contiguous allocation, and accounting are architecture-independent. Change only its boot-memory input and reservation policy.
- `src/memory/heap.rs`: the free-list algorithm is portable. Its fixed higher-half heap address must come from a shared virtual-layout definition, and its mappings must use the architecture-neutral page-permission API.
- `memory::phys_to_virt` and a higher-half direct map remain valid design choices on ARM64; they are not inherently x86-specific.
- The existing `FRAME_SIZE` users in scheduler, syscall, heap, and app surfaces are preferable to scattered byte arithmetic and should be retained.

### 6.2 What must be rewritten

- `src/memory/paging.rs`: x86 canonical-address checks, P4/P3/P2/P1 index shifts, `ADDRESS_MASK`, entry flags, NXE, huge-page rules, CR3, and `invlpg` are ISA-specific.
- `src/memory/mod.rs`: EFER.NXE, CR3 handoff, PML4-slot layout, Multiboot reservations, the legacy 1 MiB reservation, and x86 cache policy need replacement or isolation.
- `linker.ld` and `boot/boot.asm`: early map construction and the higher-half transition are architecture-specific even though the resulting layout can remain similar.

For the initial ARM64 VM backend, map the concepts as follows:

| x86_64 | ARM64, 4 KiB granule / 48-bit VA |
|---|---|
| P4 / PML4 | Level 0 table, indexed by VA bits 47:39 |
| P3 / PDPT | Level 1 table, VA bits 38:30; may hold a 1 GiB block |
| P2 / PD | Level 2 table, VA bits 29:21; may hold a 2 MiB block |
| P1 / PT | Level 3 table, VA bits 20:12; 4 KiB page descriptors |
| CR3 for all translations | `TTBR0_EL1` for user/lower half and `TTBR1_EL1` for kernel/higher half |
| EFER.NXE + NX bit | `SCTLR_EL1` MMU setup plus descriptor PXN/UXN permission bits |
| Global pages / future PCID | ARM ASIDs in TTBRs/TCR, with correctly scoped TLB invalidation |
| `invlpg` | `tlbi` plus the required completion/instruction barriers |

The numeric PTE formats are not compatible. Introduce semantic permissions such as read/write/execute, user/kernel, device/normal memory, cacheability, and shareability; let each backend encode them. Account for ARM's Access Flag and dirty-state policy instead of assuming x86 accessed/dirty behavior.

### 6.3 4 KiB assumptions: what to abstract now

A 4 KiB page is also a supported ARM64 granule, so the first port should **not** pretend that page size is already variable. It should remove hidden ISA coupling while keeping one explicit 4 KiB policy:

1. Keep one page/frame-size definition and make paging, frame allocation, user stacks, surfaces, and blob allocation consume it.
2. Replace hardcoded `0xFFF`, `0x...F000`, 512-entry, 48-bit-canonical, and PML4-slot logic inside the VM backend rather than exposing those details to users.
3. Move `PHYS_OFFSET`, heap base, MMIO window, app-surface KVA window, and user ranges into an architecture virtual-layout module.
4. Keep huge-page sizes behind constants/capabilities; do not let UI code infer them.
5. Defer 16 KiB/64 KiB granules until the 4 KiB ARM64 backend passes the same functional tests.

## 7. UI, compositor, and application audit

### 7.1 Portable code that should remain unchanged in behavior

The following layers have no inherent x86 dependency:

- `src/ui/compositor.rs`: windows, overview, home, palette, focus, damage, and repaint policy.
- `src/ui/surface.rs`: clipped 32-bit software surfaces and pixel operations.
- `src/ui/theme.rs`, `src/ui/font_ui.rs`: semantic tokens, palette, typography, and text layout.
- `src/ui/gestures.rs`, `src/ui/input.rs`: semantic routing after drivers produce key/pointer/touch events.
- `src/ui/frame_clock.rs`: animation and one-shot deadlines, provided `timer` keeps the same monotonic tick contract.
- `src/ui/home.rs`, `src/ui/agent_ui.rs`, `src/agent/*`: conversation, tools, settings, intent handling, and shell presentation.
- `src/apps/*_model.rs`: Terminal, Settings, Calculator, Clock, and Notes state machines. Their ktests should transfer directly.

The design invariants remain binding: no allocation in the frame draw path, no printing from IRQ context, semantic color tokens only, reduced-motion behavior, one shared Notes store, and apps communicating through syscalls rather than kernel pointers.

### 7.2 Actual architecture coupling in the UI layer

| Location | Coupling | Abstraction action |
|---|---|---|
| `src/ui/app.rs` registry and every `*_code` builder | All apps are emitted as x86_64 machine code; blobs use x86 registers, `rep stosd`, relative branches, and `syscall` | Separate app semantics/blob programs from the instruction encoder. Initially provide an AArch64 `Emit` with the same high-level operations, not transliterated opcodes. Longer term, replace hand-emitted machine code with a small architecture-neutral bytecode/interpreter or AOT-compiled EL0 images. |
| `src/user_emit.rs` | Fixed x86 opcode bytes and SysV register discipline | Create an ISA backend with AAPCS64 register rules, fixed-width AArch64 instructions, `movz`/`movk` immediate construction, ARM branch-range patching, and `svc #0`. Test encodings independently. |
| `src/ui/app.rs` surface allocation | Uses `FRAME_SIZE`, x86 `Mapper`/`PageFlags`, boot P4, and a KVA window described as PML4 slot 289 | Keep the surface ownership/lifetime design, but map through the generic VM interface and an arch-defined KVA layout. No compositor changes should be needed. |
| `scheduler::spawn_user_task` and `SYS_UI_SURFACE` | One-page code-blob limit, user P4 cloning, x86 ring-3 entry and aliases | Preserve separate user address spaces and shared surface frames. Implement TTBR0 user roots, EL0 mappings, and ARM execute permissions. |
| `src/framebuffer.rs` + compositor handoff | Fast path assumes 32-bpp XRGB8888 (`0x00RRGGBB`) | Keep the software surface format, but add explicit framebuffer format conversion or reject unsupported formats visibly. Pixel format is a display-device property, not an ISA property. |
| `src/ui/app.rs` / syscall text ABI | Fixed buffer sizes and printable-ASCII runs | Portable; no page-size or ISA change required. Keep these records naturally aligned and explicitly little-endian only if they ever cross persistent/wire boundaries. |

### 7.3 ARM-specific user-code correctness

Writing instruction bytes into a page is not sufficient on ARM. Before newly written app code executes at EL0, the launch path must perform the required data-cache cleaning to the Point of Unification, instruction-cache invalidation, and synchronization barriers. The mapping must enforce user execute only for code and no execute for stacks/surfaces; writable aliases must not silently create a W^X bypass.

The current one-4-KiB-page blob limit can remain an initial constraint, but AArch64 code density and immediate/branch encodings differ. Measure each emitted app and fail launch deterministically on overflow; never truncate a blob.

The x86 target's soft-float choice must not be dropped casually. AArch64 hardware FP/SIMD is common, but using it in the kernel creates additional context-switch state. Either keep kernel code soft-float or implement and test the complete FP/SIMD save/restore policy before enabling it.

## 8. Concurrency and driver-contract audit

ARM64's weaker memory ordering makes this more than an instruction translation:

- Rust atomic `Acquire`/`Release` operations in `SpinLock` remain the correct semantic base.
- Handwritten unlock/entry/exit sequences need explicit review; do not rely on x86 TSO behavior.
- MMIO needs the appropriate device memory attributes and barriers. A volatile access alone does not supply every required ordering guarantee.
- Interrupt masking changes from RFLAGS.IF to PSTATE.DAIF; nested IRQ-safe lock guards must restore the previous mask, never unconditionally unmask.
- Preserve the existing rule that IRQ handlers update minimal state, perform no allocation, and never print.
- Keep interrupt-controller EOI outside drivers where possible, but express it through the platform IRQ interface rather than `apic::eoi`/`pic` calls.

## 9. Recommended implementation order

Each phase must end with a green build and test run. Do not start the phone port while an earlier QEMU phase is unstable.

1. **P0 — isolate, without changing x86 behavior.** Introduce `arch`, `boot`, and platform interfaces; move x86 files behind them; centralize virtual-layout constants. Run both existing CI targets after each mechanical move.
2. **P1 — compile an AArch64 skeleton.** Add target/linker/boot plumbing, EL1 entry, BSS/stack setup, DTB handoff, and PL011 logging. No UI yet.
3. **P2 — exceptions and early memory.** Install `VBAR_EL1`, report synchronous aborts with ESR/FAR, parse DTB memory/reservations, and bring up the bitmap allocator.
4. **P3 — paging and heap.** Implement the 4 KiB four-level backend, TTBR0/TTBR1, direct map, MMIO mappings, TLB maintenance, and heap. Reuse portable allocator/heap tests.
5. **P4 — interrupts and time.** Add GICv3 and the ARM Generic Timer; preserve 100 Hz/tick APIs initially. Validate IRQ-safe locking, uptime, delays, and frame-clock deadlines.
6. **P5 — tasks and syscalls.** Add AAPCS64 context switching, EL0 entry, SVC dispatch, address-space switching, and user-fault handling. Prove the same task isolation and lifecycle tests before launching UI apps.
7. **P6 — user apps.** Implement/test the AArch64 emitter or replace blobs with portable bytecode. Add cache maintenance and W^X mappings, then port Hello Window before the five Part 7 apps.
8. **P7 — framebuffer and UI.** Supply simplefb/another linear framebuffer, input events, and RTC backend. Run the compositor, agent, Settings, Calculator, Clock, Notes, and Terminal gates on ARM QEMU.
9. **P8 — OnePlus 6 platform bring-up.** Package the boot image, consume the phone DTB, establish logging and a safe framebuffer path, then add touch/RTC/storage drivers one at a time. Keep QEMU as the deterministic CI oracle.

## 10. Work worth doing now, before ARM64 code

These changes reduce future risk without requiring phone hardware:

1. Move direct `gdt`, `apic`, `pic`, CR3, and x86 `PageFlags` references out of portable modules.
2. Introduce a generic `BootInfo` so frame allocation no longer accepts `MultibootInfo` directly.
3. Separate app-surface ownership from x86 P4/KVA terminology and the app registry from machine-code emission.
4. Define the user syscall ABI in architecture-neutral records and constants; put register mapping in `arch`.
5. Rename CR3-specific scheduler diagnostics and make tests assert address-space behavior, not a register implementation.
6. Keep the 4 KiB policy explicit and centralized; remove stray page masks/slot arithmetic from callers.
7. Add a display-format boundary instead of allowing XRGB8888 assumptions to spread beyond the framebuffer handoff.
8. Preserve pure model tests for Calculator, Clock, Notes, Terminal, Settings, input decoding, and agent tools; they become the fastest cross-architecture regression suite.

## 11. Port acceptance criteria

The ARM64 port is not “done” when a banner prints. It is ready for phone-specific work only when QEMU `virt` demonstrates all of the following:

- DTB-validated memory reservations and correct frame accounting.
- EL1 higher-half execution, working heap, and no accidental identity-map dependency.
- Diagnosable synchronous aborts, IRQ handling, GIC EOI, and monotonic generic-timer deadlines.
- Preemptive tasks, independent TTBR0 user spaces, SVC dispatch, and user-fault termination without kernel corruption.
- Correct instruction-cache maintenance and no executable stacks/surfaces.
- All app/agent/tool behavior and the 14 Part 7 acceptance gates, adapted only at driver and ISA boundaries.
- Green x86 VGA/framebuffer regression runs **and** a green ARM64 QEMU run, with exact PASS/FAIL counts recorded for each.

The central porting rule is: **translate mechanisms at the architecture boundary; do not translate or duplicate product behavior.** The UI, agent, models, and syscall semantics are the stable core. Boot protocol, exception frames, descriptor formats, cache/TLB maintenance, interrupt routing, and device drivers are the replaceable edge.
