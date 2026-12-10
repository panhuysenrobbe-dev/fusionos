# fusionOS development handoff

**Handoff date:** 2026-11-24

**Release branch:** `main`

**Pre-handoff `main`:** `95fdeb9b21b55b45732766c251112ef39eb9920f`

**Development state:** paused pending physical OnePlus 6 bring-up; the device is expected on 2026-12-03.

## 1. Validation summary

GitHub Actions is disabled for billing. Local `make test` is the required pre-commit gate; do not trigger or rely on GitHub Actions. Commit only after the local suite passes, and preserve the real VirtIO agent-note write, unmount/remount, restore, and network checks.

| Target | Command | Current total | Latest accepted result | Evidence boundary |
| --- | --- | ---: | --- | --- |
| x86_64 VGA text | `make test` | 288 | `FUSION-TESTS: PASS 288 FAIL 0` | Rerun locally at the final nine-mode Maps revision; real VirtIO-net HTTP passed. |
| x86_64 desktop framebuffer + VirtIO disk/net | `make test-fb` | 293 | `FUSION-TESTS: PASS 293 FAIL 0` | Last full passing gate at A2 Commit 1. The current total is the 288 common tests plus four framebuffer tests and the conditional real VirtIO-disk test. Not rerun at the final Maps revision. |
| x86_64 QEMU phone, 1080×2340 | `make test-phone` | 294 | `FUSION-TESTS: PASS 294 FAIL 0` | Last full passing gate at A2 Commit 1. The current total adds the phone-only real-pixel test to the framebuffer suite. Not rerun at the final Maps revision. |

The final local Maps run also reported:

```text
make test: ALL TESTS PASSED (real VirtIO-net HTTP verified)
```

`Cargo.lock` is generated during checks but must be removed afterward. It is absent at handoff.

### Validation limits

- QEMU results do not establish physical-phone, physical-car, bare-metal-laptop, or OnePlus 6 support.
- The 1080×2340 QEMU phone target is not the OnePlus 6 panel profile.
- No physical OnePlus 6 has booted fusionOS. The SDM845 image has build and structural validation only.
- The `a2-tls-2` branch is unmerged and not accepted. Its last pushed source, `e1981d726cd30670a5151277a733c03adf20f40f`, contains unfinished TLS work and temporary heap, scheduler, and storage diagnostics. Do not merge or push it to `main` as validated code.

## 2. Browser, Maps, and AI layer commits

All commits below are ancestors of `main`.

### Browser

| Change | Source commit | Merge commit |
| --- | --- | --- |
| Native Browser integration | `f808e67d6111a5efd852f1f298afef636c63a313` | `8e95275ef1328e457db82834ba06312eea3cba43` |
| Browser 3c neutral HTTPS-only shell | `920b1bcb735cfd6f8480a1310a20eda18270ea1f` | `2e902948ebbf24494e3d4250cc28c0cfb7dff2ee` |
| Wire v1 `navigate_to` parity fix | `0036d340f6c750a76bb44dea384408eeb23e3113` | `b147528abe174ad87079866a4d1192c3c6d320d1` |
| Browser contract and Suna documentation | `1754f885cad8e6e1715815c085bde728b828905a` | `4e2a8bf4f91166e3e7f91113f1d378bb6999ca27` |

### Maps / ATLAS

| Change | Source commit | Merge commit |
| --- | --- | --- |
| Nine-mode Map Render Pipeline | `f71bf80c03147688ff3ba47f039e47b8f87c3b4f` | `a4e4b60b39fd2312f123d7da785891179bcd41d6` |
| Map UI and A* Routing Engine; latest Maps source change | `95d601e9bb049ef00d0321203e2b8142350c69db` | `c48ffa404fde3d81d70ada7349b87ffbe0939396` |

The renderer provides Vector, Satellite, Hybrid, Terrain, City 3D, Night, Globe, Indoor, and Photoreal Exploration modes. Schematic imagery, display-only building heights, and unavailable indoor/photoreal data remain explicitly disclosed in source; they are not claims of sourced imagery or measured geometry.

### AI model and agent layer

| Change | Source commit | Merge commit |
| --- | --- | --- |
| Correct AI model stack and declare screen awareness | `01600fcab5c1b43a6f605a464baf93ae2138e717` | `2d109173ce7f14f563d52089688d46cce96d362d` |
| Complete AI model handoff documentation | `79a0b9c4bfd13bd9c396d418cef1f2dafc6a6c84` | `44a3caa10716bdebc5b7c51dd9f17bddcd027a97` |
| Latest `src/agent` source change: Wire v1 `navigate_to` parity | `0036d340f6c750a76bb44dea384408eeb23e3113` | `b147528abe174ad87079866a4d1192c3c6d320d1` |

See `docs/ai-models.md` and `docs/screen-awareness.md` for model-role and perception boundaries. Model metadata and mocks do not establish local model execution or physical-device perception.

## 3. Exact OnePlus 6 bring-up profile

This profile targets the **OnePlus 6, codename `enchilada`**, not the OnePlus 6T.

| Property | Target value |
| --- | --- |
| SoC | Qualcomm Snapdragon 845 / SDM845 |
| Panel resolution | **1080×2280**, portrait, 19:9 |
| Pixel coordinates | X `0..=1079`; Y `0..=2279` |
| Target scanout | 32-bit X8R8G8B8/XRGB8888 when firmware supplies a compatible simple framebuffer |
| Tightly packed stride | 4,320 bytes per row (`1080 × 4`); honor firmware stride if different |
| Tightly packed frame size | 9,849,600 bytes (`1080 × 2280 × 4`) |
| Touch controller | Synaptics S3706B-compatible RMI4 |
| Touch transport | I2C12, address `0x20`; interrupt GPIO125 |
| Touch clipping | X high `1079`; Y high `2279` |
| Experimental DT RAM | 2 GiB at physical `0x80000000`; this is a bring-up limit, not a statement of installed RAM capacity |
| Android image | Header version 1, 4096-byte pages, empty ramdisk, no second-stage image, DTB appended to the raw kernel |
| Kernel base/entry | Base `0x80000000`; kernel offset `0x00080000`; entry/load address `0x80080000` |
| Tags offset | `0x00000100` |
| Debug-UART hint | `qcom,msm-uartdm` at `0x091a0000`, `115200n8`; requested and unverified |

The display, touch, UART, and power-management modules are bring-up building blocks. QUP I2C, SPMI, RPMh, clocks, pinctrl, power domains, DSI PHY, panel initialization, and production firmware-DTB handling remain incomplete or unverified. The experimental DTS is not a replacement for the production firmware DTB.

## 4. Build and temporary boot with `fastboot boot`

Run from the repository root on a Linux computer with Android platform-tools and the AArch64 build prerequisites documented in `docs/sdm845-oneplus6.md`.

### Build and structurally verify

```bash
git checkout main
git pull --ff-only origin main
make sdm845-image
make test-sdm845-image
test -f fusionos-sdm845-boot.img
```

The only image for this procedure is:

```text
fusionos-sdm845-boot.img
```

Do not substitute the AArch64 QEMU kernel or an x86_64 ISO.

### Enter the bootloader and record the slot

```bash
adb devices
adb reboot bootloader
fastboot devices
fastboot getvar current-slot
```

Before unlocking, back up all required data and retain stock boot images matching the installed firmware and both A/B slots. **`fastboot oem unlock` erases user data.** If the bootloader is already unlocked, do not repeat the unlock command.

If unlocking is required:

```bash
fastboot oem unlock
```

Confirm on the device, allow the erase and reboot, return to the bootloader, and reconnect:

```bash
adb reboot bootloader
fastboot devices
fastboot getvar current-slot
```

If ADB is unavailable after the erase, use the device's bootloader controls to re-enter fastboot mode, then run the two `fastboot` commands above.

### Temporarily boot fusionOS without flashing a partition

```bash
fastboot boot fusionos-sdm845-boot.img
```

This is the exact temporary-boot command. It does not intentionally replace either slot's boot partition. Do not substitute `fastboot flash boot` for this first physical experiment, do not flash both slots, and do not add a VBMeta-disable command reflexively.

A successful file transfer or bootloader command is not proof of kernel execution. Until serial output and the DTB handoff are observed, treat the attempt as an unverified experiment with no guaranteed UART, display, touch, storage, shell, or recovery path inside fusionOS. Use the retained stock images and the device's normal slot/recovery facilities for recovery.

## 5. Repository and resume notes

- Never force-push `main`. Staging branches may be amended only with an explicit `--force-with-lease`.
- Keep specification deviations in source comments and commit messages.
- Preserve the pre-existing local `docs/browser.md` deletion and the four untracked `.ci-phone-failure-2.log`, `.ci-phone-failure.log`, `.ci-phone-jobs.json`, and `.ci-phone-run.json` diagnostics unless their owner explicitly resolves them. Their presence means the local working tree is not clean even though they are not release changes.
- Resume TLS only by isolating and fixing the allocator failure and removing temporary diagnostics; earlier isolated HTTPS and certificate-rejection successes are not a full-suite pass.
- On or after the physical device's arrival, begin with structural/image verification and the temporary `fastboot boot` procedure above. Record actual UART/DTB results before changing any hardware-support claim.
