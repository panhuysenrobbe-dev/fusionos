# Experimental OnePlus 6 (SDM845) image

**Status: build and image-structure validation only. No physical OnePlus 6 has
booted this image.** QEMU tests exercise the existing PL011 fallback, not the
Qualcomm UARTDM, OnePlus bootloader, appended-DTB handoff, panel, touchscreen,
storage, or any other phone peripheral. This document is a bring-up procedure,
not a claim of hardware support.

## Build

Install the AArch64 binutils, device-tree compiler, Python 3, Rust nightly
toolchain, and `rust-src`. On Debian/Ubuntu, the additional build packages are:

```bash
sudo apt-get update
sudo apt-get install -y binutils-aarch64-linux-gnu device-tree-compiler python3
```

The Android header-v1 packager uses only Python's standard library, so no
external `mkbootimg` package or download is required. Its empty-ramdisk layout
and image identifier follow the AOSP `mkbootimg` format.

Build and structurally verify the image from the repository root:

```bash
make sdm845-image
make test-sdm845-image
```

The flashable output is:

```text
fusionos-sdm845-boot.img
```

The normal `make kernel-arm` QEMU artifact is separate. Do not flash the QEMU
binary: it is linked for `0x40080000`, whereas the SDM845 image is linked and
packaged for `0x80080000`.

## Image layout

The image uses Android boot header version 1 and 4096-byte pages. Its important
fields are:

| Field | Value |
| --- | --- |
| Base | `0x80000000` |
| Kernel offset | `0x00080000` |
| Kernel/load entry | `0x80080000` |
| Tags offset | `0x00000100` |
| Ramdisk/second load addresses | `0x0` (both absent) |
| Ramdisk | Empty |
| Second-stage image | Absent |
| DTB | Appended directly to the raw kernel payload |

The verifier checks the AArch64 ELF entry and first load address, every required
header field, page alignment, exact raw-kernel bytes, appended-DTB bytes, and
the empty ramdisk layout. A passing result establishes file structure only.

`boot/sdm845-oneplus-enchilada.dts` is an experimental 2 GiB bring-up
description, not a replacement for the production firmware DTB. Whether the
OnePlus bootloader selects and passes this appended DTB in `x0` is unverified.
The `qcom,msm-uartdm` address `0x091a0000` remains a requested debug-UART hint;
firmware clock, pinctrl, power-domain, baud-rate, and electrical-UART setup are
also unverified.

## Before unlocking

1. Confirm that the device is a OnePlus 6 (`enchilada`), not a OnePlus 6T.
2. Back up everything you need. **`fastboot oem unlock` erases user data,
   including internal storage.**
3. Download and retain stock boot images matching the installed firmware and
   both A/B slots. Do not use an unrelated Android build as a recovery image.
4. Enable Android's **OEM unlocking** developer option if the installed
   firmware provides it, and ensure the device has adequate battery charge.
5. Be prepared for the selected slot to stop booting. This experiment does not
   have a proven display, shell, or recovery path inside fusionOS.

## Unlock and flash

These commands use Android platform-tools from a computer connected by USB.
First enter the bootloader and record the current slot:

```bash
adb devices
adb reboot bootloader
fastboot devices
fastboot getvar current-slot
```

Unlocking is destructive and may require confirmation on the device:

```bash
fastboot oem unlock
```

Allow the device to erase and reboot. Re-enter the bootloader after the reset;
if Android and ADB are available, `adb reboot bootloader` is the command path.
Then confirm the connection and active slot again:

```bash
fastboot devices
fastboot getvar current-slot
```

Flash **only the current A/B slot**. On fastboot implementations with A/B
support, `boot` resolves to the current slot's boot partition; do not flash
both slots, because preserving the other slot retains a recovery option.

```bash
fastboot flash boot fusionos-sdm845-boot.img
fastboot reboot
```

No VBMeta-disable command is included. Do not add one reflexively: verified
boot requirements depend on the installed firmware and have not been
established by this build-only phase.

## Restore the current slot

After re-entering fastboot, check which slot is active and restore a matching
stock boot image to that current slot. Replace the example filename with the
actual saved stock image:

```bash
fastboot devices
fastboot getvar current-slot
fastboot flash boot stock-boot-enchilada.img
fastboot reboot
```

If the other slot still contains a working installation, the device's normal
slot-selection/recovery facilities may provide another recovery path. Do not
overwrite that remaining known-good slot during bring-up.

## Validation boundary

The required CI gates remain the x86_64 VGA, desktop-framebuffer, and
1080x2340 framebuffer suites, including real VirtIO agent-note remount checks,
plus both ARM64 QEMU tests. The additional `make test-sdm845-image` gate checks
only the ELF and Android image structure. Until serial output and handoff are
observed on the physical device, a flash attempt must be treated as an
unverified experiment with no guaranteed UART or visual diagnostics.
