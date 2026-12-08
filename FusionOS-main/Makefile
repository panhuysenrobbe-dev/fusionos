# fusionOS build (run inside WSL on Windows, or any Linux with the toolchains)
#
#   make run      — x86_64 kernel + ISO in QEMU (interactive, VGA text)
#   make test     — x86_64 headless VGA self-tests
#   make test-fb  — x86_64 framebuffer tests + real virtio-blk persistence
#   make run-phone — x86_64 1080x2340 phone framebuffer in QEMU
#   make run-arm  — minimal AArch64 kernel in QEMU virt (interactive)
#   make test-arm — AArch64 headless PL011 boot-marker gate
#   make run-arm-fb — AArch64 simple-framebuffer + ramfb in QEMU virt
#   make test-arm-fb — AArch64 DTB/mapping/real-pixel framebuffer gate
#   make sdm845-image — Android header-v1 OnePlus 6 experimental boot image
#   make test-sdm845-image — SDM845 ELF/DTB/boot-image structural gate
#   make clean    — remove all build artifacts

# The repo-root cargo.exe is a 6-line stub: a bare `cargo` on PATH can resolve to
# it, and every child cargo spawns (build-std) inherits PATH and fails with
# "Toegang geweigerd (os error 5)". Resolve the real cargo portably — rustup's
# per-user install first, then PATH, then the repo-root wrapper — and export it
# so children inherit it.
override CARGO := $(firstword \
	$(wildcard $(if $(CARGO_HOME),$(CARGO_HOME)/bin/cargo)) \
	$(wildcard $(if $(HOME),$(HOME)/.cargo/bin/cargo)) \
	$(wildcard $(if $(USERPROFILE),$(USERPROFILE)/.cargo/bin/cargo)) \
	$(shell command -v cargo 2>/dev/null) \
	./cargo.exe)
export CARGO

ASM      := nasm
ASMFLAGS := -f elf64
KERNEL   := target/x86_64-unknown-none/debug/fusionos

AARCH64_ASM     := aarch64-linux-gnu-as
AARCH64_OBJCOPY := aarch64-linux-gnu-objcopy
AARCH64_DTC     := dtc
AARCH64_TARGET  := aarch64-unknown-none
AARCH64_BOOT    := boot/aarch64-boot.o
AARCH64_VECTORS := boot/aarch64-vectors.o
AARCH64_CONTEXT := boot/aarch64-context.o
AARCH64_KERNEL  := target/$(AARCH64_TARGET)/debug/fusionos-aarch64
AARCH64_IMAGE   := $(AARCH64_KERNEL).bin
AARCH64_LOG     := arm64-boot.log
AARCH64_QEMU_FLAGS := -M virt -cpu cortex-a53 -nographic -monitor none
AARCH64_FB_DTS  := boot/arm64-framebuffer.dts
AARCH64_FB_DTB  := boot/arm64-framebuffer.dtb
AARCH64_FB_LOG  := arm64-framebuffer.log
AARCH64_FB_QEMU_FLAGS := -M virt -cpu cortex-a53 -monitor none -device ramfb -dtb $(AARCH64_FB_DTB)

# SDM845 uses an independent target directory, link address, and early RAM
# mapping. None of these artifacts replace or contaminate the QEMU build.
SDM845_ENTRY      := 0x80080000
SDM845_TARGET_DIR := target/sdm845
SDM845_BOOT       := boot/aarch64-sdm845-boot.o
SDM845_KERNEL     := $(SDM845_TARGET_DIR)/$(AARCH64_TARGET)/debug/fusionos-aarch64
SDM845_BINARY     := $(SDM845_KERNEL).bin
SDM845_DTS        := boot/sdm845-oneplus-enchilada.dts
SDM845_DTB        := boot/sdm845-oneplus-enchilada.dtb
SDM845_PAYLOAD    := $(SDM845_TARGET_DIR)/fusionos-sdm845-kernel-dtb.bin
SDM845_IMAGE      := fusionos-sdm845-boot.img
# GNU ld processes --defsym in command-line order: it must precede -T so the
# script's DEFINED() expression sees the override while assigning KERNEL_PHYS.
SDM845_RUSTFLAGS  := RUSTFLAGS="-C link-arg=--defsym=FUSIONOS_KERNEL_PHYS=$(SDM845_ENTRY) -C link-arg=-Tlinker-aarch64.ld -C link-arg=$(SDM845_BOOT) -C link-arg=$(AARCH64_VECTORS) -C link-arg=$(AARCH64_CONTEXT)"

# Part 8.5: framebuffer runs exercise the real virtio-blk PCI/DMA path.
# This is a generated scratch disk, safe to format during storage bring-up.
DISK_IMAGE := disk.img
DISK_ARGS  := -drive file=$(DISK_IMAGE),format=raw,if=virtio

$(DISK_IMAGE):
	dd if=/dev/zero of=$@ bs=1M count=1 status=none

# A2 Commit 1: every x86_64 headless gate exercises real QEMU user networking.
# No NIC flags are added to AArch64 targets or interactive-only run targets.
NET_ARGS := -netdev user,id=net0 -device virtio-net-pci,netdev=net0

# The boot object is passed to rust-lld via target-scoped rustflags. The
# framebuffer variant must REPLACE config.toml's rustflags, and modern cargo
# APPENDS CARGO_TARGET_<TRIPLE>_RUSTFLAGS instead of overriding — which would
# link boot.o AND boot-fb.o (duplicate `boot` symbol). Plain RUSTFLAGS is the
# only mechanism that fully replaces config rustflags.
FB_RUSTFLAGS := RUSTFLAGS="-C link-args=boot/boot-fb.o"
PHONE_RUSTFLAGS := RUSTFLAGS="-C link-args=boot/boot-phone.o --cfg fusionos_phone"
# Interactive images use a separate Cargo directory: the same source can be
# built with or without the boot-time self-test harness without stale artifacts
# or cross-contaminating the CI kernels above.
INTERACTIVE_DIR := target/interactive
INTERACTIVE_KERNEL := $(INTERACTIVE_DIR)/x86_64-unknown-none/debug/fusionos
FB_INTERACTIVE_RUSTFLAGS := RUSTFLAGS="-C link-args=boot/boot-fb.o --cfg fusionos_interactive"
PHONE_INTERACTIVE_RUSTFLAGS := RUSTFLAGS="-C link-args=boot/boot-phone.o --cfg fusionos_phone --cfg fusionos_interactive"
# GRUB's VBE list has no 1080x2340 mode; the phone-only BGA path programs
# and verifies it after boot. Sixteen MiB holds the 32-bpp 1080x2340 panel.
PHONE_QEMU_FLAGS := -m 256M -vga none -device VGA,xres=1080,yres=2340,vgamem_mb=16

all: iso

FUSION ?= ../fusion
RV64_TARGET := riscv64gc-unknown-none-elf
RV64_ELF := $(abspath target/$(RV64_TARGET)/release/fusionos-riscv64)

.PHONY: kernel-rv64 rv64-sim
kernel-rv64:
	RUSTFLAGS="-C link-arg=-Tlinker-rv64.ld" $(CARGO) build --release --target $(RV64_TARGET) --target-dir target --bin fusionos-riscv64 --features riscv64-p1

rv64-sim: kernel-rv64
	bash "$(FUSION)/tools/run_os.sh" "$(RV64_ELF)" --panel

WEB_WASM := target/wasm32-unknown-unknown/release/fusionos_web.wasm

.PHONY: web web-clean
web:
	$(CARGO) build --manifest-path web/Cargo.toml --release --target wasm32-unknown-unknown --target-dir target
	mkdir -p build/web
	printf '%s\n' '<!doctype html>' '<html lang="en">' '<head>' '<meta charset="utf-8">' '<title>FusionOS</title>' '<style>html,body{margin:0;height:100%;background:#000000;color:#FFFFFF;font-family:sans-serif}canvas{display:block;width:100vw;height:100vh}pre{margin:8px}</style>' '</head>' '<body>' '<canvas id="screen"></canvas>' '<pre id="status">booting</pre>' '<script>' > build/web/index.html
	printf '%s' 'const B64 = "' >> build/web/index.html
	base64 $(WEB_WASM) | tr -d '[:space:]' >> build/web/index.html
	printf '%s\n' '";' 'const bytes = Uint8Array.from(atob(B64), function (c) { return c.charCodeAt(0); });' 'const canvas = document.getElementById("screen");' 'const status = document.getElementById("status");' 'function fit() { canvas.width = canvas.clientWidth; canvas.height = canvas.clientHeight; }' 'WebAssembly.instantiate(bytes, {}).then(function (result) {' '  const x = result.instance.exports;' '  fit();' '  x.fusionos_init(canvas.width, canvas.height);' '  window.addEventListener("resize", function () { fit(); x.fusionos_resize(canvas.width, canvas.height); });' '  let last = performance.now();' '  function loop(now) {' '    x.fusionos_tick(Math.max(0, Math.round(now - last)));' '    last = now;' '    status.textContent = "frame " + x.fusionos_frame() + "  t=" + x.fusionos_time_ms() + "ms  " + x.fusionos_width() + "x" + x.fusionos_height();' '    requestAnimationFrame(loop);' '  }' '  requestAnimationFrame(loop);' '});' '</script>' '</body>' '</html>' >> build/web/index.html
	@if grep -q 'const B64 = "$$' build/web/index.html; then echo "make web: B64 literal is split across lines"; exit 1; fi

web-clean:
	python3 -c "import shutil; shutil.rmtree('build/web', ignore_errors=True)"

boot/boot.o: boot/boot.asm
	$(ASM) $(ASMFLAGS) $< -o $@

boot/boot-fb.o: boot/boot.asm
	$(ASM) $(ASMFLAGS) -DFRAMEBUFFER $< -o $@

boot/boot-phone.o: boot/boot.asm
	$(ASM) $(ASMFLAGS) -DFRAMEBUFFER -DFB_WIDTH=1080 -DFB_HEIGHT=2340 $< -o $@

$(AARCH64_BOOT): src/arch/aarch64/boot.s
	$(AARCH64_ASM) $< -o $@

$(SDM845_BOOT): src/arch/aarch64/boot.s
	$(AARCH64_ASM) --defsym SDM845=1 $< -o $@

$(AARCH64_VECTORS): src/arch/aarch64/vectors.s
	$(AARCH64_ASM) $< -o $@

$(AARCH64_CONTEXT): src/arch/aarch64/context.s
	$(AARCH64_ASM) $< -o $@

$(AARCH64_FB_DTB): $(AARCH64_FB_DTS)
	$(AARCH64_DTC) -I dts -O dtb -o $@ $<

$(SDM845_DTB): $(SDM845_DTS)
	$(AARCH64_DTC) -I dts -O dtb -o $@ $<

kernel: boot/boot.o
	$(CARGO) build

kernel-arm: $(AARCH64_BOOT) $(AARCH64_VECTORS) $(AARCH64_CONTEXT)
	$(CARGO) build --target $(AARCH64_TARGET) --bin fusionos-aarch64 --features aarch64-p1
	$(AARCH64_OBJCOPY) -O binary $(AARCH64_KERNEL) $(AARCH64_IMAGE)

# Plain RUSTFLAGS replaces the QEMU target flags. The SDM845 image is linked at
# its own physical entry and uses the boot object with the 0x80000000 RAM bank.
kernel-sdm845: $(SDM845_BOOT) $(AARCH64_VECTORS) $(AARCH64_CONTEXT)
	CARGO_TARGET_DIR=$(SDM845_TARGET_DIR) $(SDM845_RUSTFLAGS) $(CARGO) build --target $(AARCH64_TARGET) --bin fusionos-aarch64 --features aarch64-p1
	$(AARCH64_OBJCOPY) -O binary $(SDM845_KERNEL) $(SDM845_BINARY)

# Image.gz-dtb-style payload: the experimental DTB immediately follows the raw
# kernel. Whether OnePlus firmware selects and hands over this DTB is unverified.
$(SDM845_PAYLOAD): kernel-sdm845 $(SDM845_DTB)
	cat $(SDM845_BINARY) $(SDM845_DTB) > $@

# OnePlus SDM845 firmware uses Android boot header v1 with 4096-byte pages.
# kernel_offset 0x00080000 makes the header's load address match ELF _start at
# 0x80080000. The standard-library packager writes an empty ramdisk, no second
# image, and no separate DTB partition; CI needs no external mkbootimg package.
sdm845-image: $(SDM845_PAYLOAD) scripts/package_sdm845_image.py
	python3 scripts/package_sdm845_image.py --kernel $(SDM845_PAYLOAD) --output $(SDM845_IMAGE)

iso: kernel
	mkdir -p iso/boot/grub
	cp $(KERNEL) iso/boot/kernel.bin
	cp grub.cfg iso/boot/grub/
	grub-mkrescue -o fusionos.iso iso

run: iso
	qemu-system-x86_64 -cdrom fusionos.iso

# QEMU's raw-kernel direct-boot path enters at 0x40080000 and passes its
# generated DTB in x0. The generic ELF loader does not provide that handoff.
run-arm: kernel-arm
	qemu-system-aarch64 $(AARCH64_QEMU_FLAGS) -kernel $(AARCH64_IMAGE)

# QEMU's ramfb device has no DTB node of its own. The explicit DTB describes
# reserved RAM; the kernel maps it and publishes the same geometry via fw_cfg.
run-arm-fb: kernel-arm $(AARCH64_FB_DTB)
	qemu-system-aarch64 $(AARCH64_FB_QEMU_FLAGS) -kernel $(AARCH64_IMAGE) -serial stdio

# Framebuffer variant: same kernel image layout, but boot-fb.o carries the
# extra Multiboot2 framebuffer request tag.
kernel-fb: boot/boot-fb.o
	$(FB_RUSTFLAGS) $(CARGO) build

iso-fb: kernel-fb
	mkdir -p iso/boot/grub
	cp $(KERNEL) iso/boot/kernel.bin
	cp grub.cfg iso/boot/grub/
	grub-mkrescue -o fusionos-fb.iso iso

kernel-fb-interactive: boot/boot-fb.o
	CARGO_TARGET_DIR=$(INTERACTIVE_DIR) $(FB_INTERACTIVE_RUSTFLAGS) $(CARGO) build

iso-fb-interactive: kernel-fb-interactive
	mkdir -p iso/boot/grub
	cp $(INTERACTIVE_KERNEL) iso/boot/kernel.bin
	cp grub.cfg iso/boot/grub/
	grub-mkrescue -o fusionos-fb-interactive.iso iso

run-fb: iso-fb-interactive $(DISK_IMAGE)
	qemu-system-x86_64 -cdrom fusionos-fb-interactive.iso $(DISK_ARGS)

# Phone variant: the Multiboot2 tag states the 19.5:9 preference; the active
# mode and pitch come from BGA hardware readback after exact mode selection.
kernel-phone: boot/boot-phone.o
	$(PHONE_RUSTFLAGS) $(CARGO) build

iso-phone: kernel-phone
	mkdir -p iso/boot/grub
	cp $(KERNEL) iso/boot/kernel.bin
	cp grub.cfg iso/boot/grub/
	grub-mkrescue -o fusionos-phone.iso iso

kernel-phone-interactive: boot/boot-phone.o
	CARGO_TARGET_DIR=$(INTERACTIVE_DIR) $(PHONE_INTERACTIVE_RUSTFLAGS) $(CARGO) build

iso-phone-interactive: kernel-phone-interactive
	mkdir -p iso/boot/grub
	cp $(INTERACTIVE_KERNEL) iso/boot/kernel.bin
	cp grub.cfg iso/boot/grub/
	grub-mkrescue -o fusionos-phone-interactive.iso iso

run-phone: iso-phone-interactive $(DISK_IMAGE)
	qemu-system-x86_64 $(PHONE_QEMU_FLAGS) -cdrom fusionos-phone-interactive.iso $(DISK_ARGS)

# Exercise the actual run images, not merely their compilation. Both must
# reach the production Home marker without printing a test summary or focusing
# the old demo window. This is still QEMU validation, not phone-hardware proof.
test-interactive: iso-fb-interactive iso-phone-interactive $(DISK_IMAGE)
	@echo "make test-interactive: booting interactive framebuffer and phone images..."
	@rm -f serial-interactive.log
	@qemu-system-x86_64 -cdrom fusionos-fb-interactive.iso -display none -serial file:serial-interactive.log $(DISK_ARGS) & \
	QPID=$$!; \
	for i in $$(seq 1 120); do \
		if grep -q "Agent Home and App Grid ready" serial-interactive.log 2>/dev/null; then break; fi; \
		if ! kill -0 $$QPID 2>/dev/null; then break; fi; \
		sleep 0.5; \
	done; \
	kill $$QPID 2>/dev/null || true; \
	if ! grep -Eq "\[ ok \] UI live: compositor owns [0-9]+x[0-9]+, Agent Home and App Grid ready" serial-interactive.log || \
		grep -qE "FUSION-TESTS:|hello-window focused" serial-interactive.log; then \
		echo "make test-interactive: framebuffer boot failed — serial log follows:"; \
		cat serial-interactive.log; exit 1; \
	fi
	@rm -f serial-interactive.log
	@qemu-system-x86_64 $(PHONE_QEMU_FLAGS) -cdrom fusionos-phone-interactive.iso -display none -serial file:serial-interactive.log $(DISK_ARGS) & \
	QPID=$$!; \
	for i in $$(seq 1 120); do \
		if grep -q "Agent Home and App Grid ready" serial-interactive.log 2>/dev/null; then break; fi; \
		if ! kill -0 $$QPID 2>/dev/null; then break; fi; \
		sleep 0.5; \
	done; \
	kill $$QPID 2>/dev/null || true; \
	if ! grep -Eq "\[ ok \] UI live: compositor owns 1080x2340, Agent Home and App Grid ready" serial-interactive.log || \
		grep -qE "FUSION-TESTS:|hello-window focused" serial-interactive.log; then \
		echo "make test-interactive: phone boot failed — serial log follows:"; \
		cat serial-interactive.log; exit 1; \
	fi
	@grep -E "framebuffer:|UI live:" serial-interactive.log
	@echo "make test-interactive: INTERACTIVE AGENT HOME BOOT PASSED (QEMU only)"

# Boots the kernel with the fault-demo feature: deliberately page-faults
# after the self-tests to exercise the #PF handler.
run-fault-demo: boot/boot.o
	$(CARGO) build --features fault-demo
	mkdir -p iso/boot/grub
	cp $(KERNEL) iso/boot/kernel.bin
	cp grub.cfg iso/boot/grub/
	grub-mkrescue -o fusionos.iso
	qemu-system-x86_64 -cdrom fusionos.iso

# Headless test run: serial goes to a log file, we poll for the summary line
# (up to 300 s), then kill QEMU and judge the result. Exits 0 iff the kernel
# printed "FUSION-TESTS: PASS <n> FAIL 0"; nonzero on failure, panic, or hang.
test: iso
	@echo "make test: running headless (300 s timeout)..."
	@rm -f serial-test.log
	@qemu-system-x86_64 -cdrom fusionos.iso -display none -serial file:serial-test.log $(NET_ARGS) & \
	QPID=$$!; \
	for i in $$(seq 1 600); do \
		if grep -q "FUSION-TESTS:" serial-test.log 2>/dev/null; then break; fi; \
		if ! kill -0 $$QPID 2>/dev/null; then break; fi; \
		sleep 0.5; \
	done; \
	kill $$QPID 2>/dev/null || true; \
	if grep -qE "FUSION-TESTS: PASS [0-9]+ FAIL 0" serial-test.log && \
		grep -Fq "[ ok ] virtio-net: real example.com HTTP body verified" serial-test.log; then \
		grep -E "FUSION-TESTS:|\[measure\]|virtio-net:" serial-test.log; \
		echo "make test: ALL TESTS PASSED (real VirtIO-net HTTP verified)"; \
	else \
		echo "make test: FAILED or timed out — serial log follows:"; \
		cat serial-test.log; \
		exit 1; \
	fi

# Same headless gate, but booted with the framebuffer request tag: the fb
# console self-tests (glyph read-back, scroll) only run in this mode.
# The 300 s bound accommodates the expanded Phase 3 suite without skipping tests.
test-fb: iso-fb $(DISK_IMAGE)
	@echo "make test-fb: running headless with virtio-blk (300 s timeout)..."
	@rm -f serial-test.log
	@qemu-system-x86_64 -cdrom fusionos-fb.iso -display none -serial file:serial-test.log $(DISK_ARGS) $(NET_ARGS) & \
	QPID=$$!; \
	for i in $$(seq 1 600); do \
		if grep -q "FUSION-TESTS:" serial-test.log 2>/dev/null; then break; fi; \
		if ! kill -0 $$QPID 2>/dev/null; then break; fi; \
		sleep 0.5; \
	done; \
	kill $$QPID 2>/dev/null || true; \
	if grep -qE "FUSION-TESTS: PASS [0-9]+ FAIL 0" serial-test.log && \
		grep -q "\[ ok \] virtio-blk: real agent-note remount verified" serial-test.log && \
		grep -Fq "[ ok ] virtio-net: real example.com HTTP body verified" serial-test.log; then \
		grep -E "FUSION-TESTS:|\[measure\]|virtio-blk:|virtio-net:" serial-test.log; \
		echo "make test-fb: ALL TESTS PASSED (real VirtIO persistence + HTTP verified)"; \
	else \
		echo "make test-fb: FAILED or timed out — serial log follows:"; \
		cat serial-test.log; \
		exit 1; \
	fi

# Full phone gate: real 1080x2340 pixels, dynamic widget readback, every
# architecture-neutral test, and the same real VirtIO persistence proof.
# The 180 s bound accommodates the expanded Phase 3 suite without skipping tests.
test-phone: iso-phone $(DISK_IMAGE)
	@echo "make test-phone: running 1080x2340 headless (180 s timeout)..."
	@rm -f serial-phone.log
	@qemu-system-x86_64 $(PHONE_QEMU_FLAGS) -cdrom fusionos-phone.iso -display none -serial file:serial-phone.log $(DISK_ARGS) $(NET_ARGS) & \
	QPID=$$!; \
	for i in $$(seq 1 360); do \
		if grep -q "FUSION-TESTS:" serial-phone.log 2>/dev/null; then break; fi; \
		if ! kill -0 $$QPID 2>/dev/null; then break; fi; \
		sleep 0.5; \
	done; \
	kill $$QPID 2>/dev/null || true; \
	if grep -qE "FUSION-TESTS: PASS [0-9]+ FAIL 0" serial-phone.log && \
		grep -Fq "[info] framebuffer: 1080x2340x32" serial-phone.log && \
		grep -Fq "[ ok ] phone UI: 1080x2340 dynamic layout and real pixels verified" serial-phone.log && \
		grep -Fq "[ ok ] virtio-blk: real agent-note remount verified" serial-phone.log && \
		grep -Fq "[ ok ] virtio-net: real example.com HTTP body verified" serial-phone.log; then \
		grep -E "FUSION-TESTS:|framebuffer:|phone UI:|virtio-blk:|virtio-net:" serial-phone.log; \
		echo "make test-phone: ALL TESTS PASSED (real 1080x2340 UI + VirtIO disk/net verified)"; \
	else \
		echo "make test-phone: FAILED or timed out — serial log follows:"; \
		cat serial-phone.log; \
		exit 1; \
	fi

# AArch64 P3: require memory/paging proofs, independent context stacks, a real
# EL0 SVC-yield round trip, and the original synchronous-abort diagnostics.
test-arm: kernel-arm
	@echo "make test-arm: running QEMU virt headless (60 s timeout)..."
	@rm -f $(AARCH64_LOG)
	@qemu-system-aarch64 $(AARCH64_QEMU_FLAGS) -kernel $(AARCH64_IMAGE) > $(AARCH64_LOG) 2>&1 < /dev/null & \
	QPID=$$!; \
	for i in $$(seq 1 120); do \
		if grep -Eq "ARM64 synchronous abort captured|ARM64 synchronous abort test did not fault|ARM64 kernel panic|ARM64 unexpected exception|ARM64 synchronous exception was not an abort" $(AARCH64_LOG) 2>/dev/null; then break; fi; \
		if ! kill -0 $$QPID 2>/dev/null; then break; fi; \
		sleep 0.5; \
	done; \
	kill $$QPID 2>/dev/null || true; \
	wait $$QPID 2>/dev/null || true; \
	if grep -Fq "[ ok ] ARM64 boot successful" $(AARCH64_LOG) && \
		grep -Fq "[info] ARM64 serial backend: QEMU PL011 mock/fallback" $(AARCH64_LOG) && \
		grep -Fq "[info] SDM845 mock: no enabled qcom,msm-uartdm DTB node; using QEMU PL011" $(AARCH64_LOG) && \
		grep -Fq "[ ok ] SDM845 display DT selection and bounded MMIO mock verified" $(AARCH64_LOG) && \
		grep -Fq "[ ok ] SDM845 touch RMI4 F12 events and I2C paging mock verified" $(AARCH64_LOG) && \
		grep -Fq "[ ok ] SDM845 PMIC charger, WLED4, and BQ27441 mocks verified" $(AARCH64_LOG) && \
		grep -Eq "\[info\] DTB address: 0x[0-9a-f]*[1-9a-f][0-9a-f]*" $(AARCH64_LOG) && \
		grep -Fq "[ ok ] ARM64 VBAR_EL1 installed at" $(AARCH64_LOG) && \
		grep -Fq "[info] ARM64 DTB RAM[0]:" $(AARCH64_LOG) && \
		grep -Fq "[ ok ] ARM64 DTB memory map parsed" $(AARCH64_LOG) && \
		grep -Fq "[info] ARM64 frame allocation probe:" $(AARCH64_LOG) && \
		grep -Fq "[ ok ] ARM64 frame allocator verified" $(AARCH64_LOG) && \
		grep -Fq "[info] TTBR0_EL1:" $(AARCH64_LOG) && \
		grep -Fq "[info] TTBR1_EL1:" $(AARCH64_LOG) && \
		grep -Fq "[info] MAIR_EL1:" $(AARCH64_LOG) && \
		grep -Fq "[info] TCR_EL1:" $(AARCH64_LOG) && \
		grep -Fq "[ ok ] ARM64 MMU enabled: SCTLR_EL1=" $(AARCH64_LOG) && \
		grep -Fq "[info] ARM64 execution addresses: kernel_main=0xffff" $(AARCH64_LOG) && \
		grep -Fq "sp=0xffff" $(AARCH64_LOG) && \
		grep -Fq "[ ok ] ARM64 higher-half kernel execution verified" $(AARCH64_LOG) && \
		grep -Fq "[ ok ] ARM64 kernel identity map removed" $(AARCH64_LOG) && \
		grep -Fq "[ ok ] ARM64 higher-half direct map read/write verified" $(AARCH64_LOG) && \
		grep -Fq "[info] ARM64 context counters: task0=8 task1=8" $(AARCH64_LOG) && \
		grep -Fq "[info] ARM64 context stacks:" $(AARCH64_LOG) && \
		grep -Fq "[ ok ] ARM64 AAPCS64 context switch verified" $(AARCH64_LOG) && \
		grep -Fq "[info] ARM64 SVC tasks: syscalls=2 next-runs=2" $(AARCH64_LOG) && \
		grep -Fq "[info] ARM64 SVC user mappings: code=0x4000 stack=0x8000" $(AARCH64_LOG) && \
		grep -Fq "[info] ARM64 SVC privilege round trip: marker=0x5a5a" $(AARCH64_LOG) && \
		grep -Fq "[info] ARM64 SVC arguments: x0..x7 and x8 verified" $(AARCH64_LOG) && \
		grep -Fq "[ ok ] ARM64 SYS_YIELD EL0 round trip verified" $(AARCH64_LOG) && \
		grep -Fq "[info] ESR_EL1:" $(AARCH64_LOG) && \
		grep -Fq "[info] FAR_EL1:" $(AARCH64_LOG) && \
		grep -Fq "[info] ELR_EL1:" $(AARCH64_LOG) && \
		grep -Fq "[info] SPSR_EL1:" $(AARCH64_LOG) && \
		grep -Fq "[ ok ] ARM64 synchronous abort captured" $(AARCH64_LOG); then \
		grep -E "ARM64 boot successful|serial backend|SDM845 mock|SDM845 display|SDM845 touch|SDM845 PMIC|DTB address|DTB size|DTB RAM|firmware reservations|DTB memory map parsed|frame allocator|frame allocation probe|TTBR0_EL1|TTBR1_EL1|MAIR_EL1|TCR_EL1|MMU enabled|execution addresses|higher-half|identity map|context counters|context stacks|AAPCS64|SVC|SYS_YIELD|VBAR_EL1|ESR_EL1|FAR_EL1|ELR_EL1|SPSR_EL1|synchronous abort captured" $(AARCH64_LOG); \
		echo "make test-arm: ARM64 BOOT PASSED"; \
	else \
		echo "make test-arm: FAILED or timed out — UART log follows:"; \
		cat $(AARCH64_LOG); \
		ELR=$$(sed -n 's/.*\[info\] ELR_EL1: //p' $(AARCH64_LOG) | tail -n 1); \
		if [ -n "$$ELR" ]; then \
			echo "make test-arm: saved ELR symbolization:"; \
			aarch64-linux-gnu-addr2line -f -C -e $(AARCH64_KERNEL) "$$ELR"; \
		fi; \
		exit 1; \
	fi

# ARM64 display gate: the DTB node, RAM reservation, higher-half device mapping,
# fw_cfg ramfb setup, real pixel readback, and final dark-gray fill are mandatory.
# The original UART-only test-arm remains an independent baseline gate.
test-arm-fb: kernel-arm $(AARCH64_FB_DTB)
	@echo "make test-arm-fb: running QEMU ramfb headless (60 s timeout)..."
	@rm -f $(AARCH64_FB_LOG)
	@qemu-system-aarch64 $(AARCH64_FB_QEMU_FLAGS) -display none -serial stdio -kernel $(AARCH64_IMAGE) > $(AARCH64_FB_LOG) 2>&1 < /dev/null & \
	QPID=$$!; \
	for i in $$(seq 1 120); do \
		if grep -Eq "ARM64 synchronous abort captured|ARM64 synchronous abort test did not fault|ARM64 kernel panic|ARM64 unexpected exception|ARM64 synchronous exception was not an abort" $(AARCH64_FB_LOG) 2>/dev/null; then break; fi; \
		if ! kill -0 $$QPID 2>/dev/null; then break; fi; \
		sleep 0.5; \
	done; \
	kill $$QPID 2>/dev/null || true; \
	wait $$QPID 2>/dev/null || true; \
	if grep -Fq "[info] ARM64 serial backend: QEMU PL011 mock/fallback" $(AARCH64_FB_LOG) && \
		grep -Fq "[info] SDM845 mock: no enabled qcom,msm-uartdm DTB node; using QEMU PL011" $(AARCH64_FB_LOG) && \
		grep -Fq "[info] SDM845 display: DPU/DSI DT topology absent or incomplete; using simple-framebuffer fallback" $(AARCH64_FB_LOG) && \
		grep -Fq "[ ok ] SDM845 display DT selection and bounded MMIO mock verified" $(AARCH64_FB_LOG) && \
		grep -Fq "[ ok ] SDM845 touch RMI4 F12 events and I2C paging mock verified" $(AARCH64_FB_LOG) && \
		grep -Fq "[ ok ] SDM845 PMIC charger, WLED4, and BQ27441 mocks verified" $(AARCH64_FB_LOG) && \
		grep -Fq "[info] ARM64 simple-framebuffer: 640x480 stride=2560 size=0x200000" $(AARCH64_FB_LOG) && \
		grep -Fq "[info] ARM64 framebuffer mapping: physical=0x47000000 virtual=0xffff" $(AARCH64_FB_LOG) && \
		grep -Fq "[ ok ] ARM64 framebuffer higher-half device mapping verified" $(AARCH64_FB_LOG) && \
		grep -Fq "[ ok ] ARM64 QEMU ramfb fw_cfg XRGB8888 scanout configured" $(AARCH64_FB_LOG) && \
		grep -Fq "[ ok ] ARM64 framebuffer pixel write/readback verified" $(AARCH64_FB_LOG) && \
		grep -Fq "[ ok ] ARM64 solid dark-gray screen verified" $(AARCH64_FB_LOG) && \
		grep -Fq "[ ok ] ARM64 AAPCS64 context switch verified" $(AARCH64_FB_LOG) && \
		grep -Fq "[ ok ] ARM64 SYS_YIELD EL0 round trip verified" $(AARCH64_FB_LOG) && \
		grep -Fq "[ ok ] ARM64 boot successful" $(AARCH64_FB_LOG) && \
		grep -Fq "[ ok ] ARM64 synchronous abort captured" $(AARCH64_FB_LOG); then \
		grep -E "serial backend|SDM845 mock|SDM845 display|SDM845 touch|SDM845 PMIC|simple-framebuffer|framebuffer mapping|higher-half device|ramfb|pixel write|dark-gray|AAPCS64|SYS_YIELD|ARM64 boot successful|synchronous abort captured" $(AARCH64_FB_LOG); \
		echo "make test-arm-fb: ARM64 FRAMEBUFFER PASSED"; \
	else \
		echo "make test-arm-fb: FAILED or timed out — UART log follows:"; \
		cat $(AARCH64_FB_LOG); \
		ELR=$$(sed -n 's/.*\[info\] ELR_EL1: //p' $(AARCH64_FB_LOG) | tail -n 1); \
		if [ -n "$$ELR" ]; then \
			echo "make test-arm-fb: saved ELR symbolization:"; \
			aarch64-linux-gnu-addr2line -f -C -e $(AARCH64_KERNEL) "$$ELR"; \
		fi; \
		exit 1; \
	fi

# Structural validation only: this never runs the image on a OnePlus 6 and
# therefore cannot establish UART, DTB-handoff, display, or hardware support.
test-sdm845-image: sdm845-image
	python3 scripts/verify_sdm845_image.py \
		--image $(SDM845_IMAGE) \
		--elf $(SDM845_KERNEL) \
		--kernel $(SDM845_BINARY) \
		--dtb $(SDM845_DTB)
	@echo "make test-sdm845-image: SDM845 ANDROID BOOT IMAGE STRUCTURE PASSED"

clean:
	$(CARGO) clean
	rm -rf iso fusionos.iso fusionos-fb.iso fusionos-phone.iso \
		boot/boot.o boot/boot-fb.o boot/boot-phone.o $(INTERACTIVE_DIR) \
		fusionos-fb-interactive.iso fusionos-phone-interactive.iso \
		$(AARCH64_BOOT) $(SDM845_BOOT) $(AARCH64_VECTORS) $(AARCH64_CONTEXT) \
		$(AARCH64_IMAGE) $(AARCH64_FB_DTB) $(SDM845_DTB) $(SDM845_TARGET_DIR) \
		$(SDM845_IMAGE) serial-test.log serial-phone.log serial-interactive.log $(AARCH64_LOG) \
		$(AARCH64_FB_LOG) $(DISK_IMAGE)

.PHONY: all kernel kernel-arm kernel-sdm845 kernel-fb kernel-phone kernel-fb-interactive kernel-phone-interactive iso iso-fb iso-phone iso-fb-interactive iso-phone-interactive run run-arm run-arm-fb run-fb run-phone run-fault-demo test test-fb test-phone test-interactive test-arm test-arm-fb sdm845-image test-sdm845-image clean