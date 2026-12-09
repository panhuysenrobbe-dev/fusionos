# Fusion phone platform: what goes on the SoC and what stays separate

Decided by Robbe on 2026-11-26. This fixes the shape of the X1 phone chip and the I/O it must provide.

| Component | Choice | What it means for the Fusion SoC | Status today | Buildable in this project? |
|---|---|---|---|---|
| CPU + GPU + NPU | Integrated SoC | Already the core of F3/X1 | Done (verified RTL, 7 nm layout of one core) | Yes |
| ISP (camera image processor) | Integrated SoC | New block: raw sensor data in (MIPI CSI-2), pipeline: black level, demosaic, white balance, colour matrix, denoise, tone map, scale; output to memory for the NPU/GPU/display | Not started | Yes, as RTL checked against a Python reference pipeline on real raw images. Sensor PHY is analog: not buildable here |
| Display controller | Integrated SoC (added 2026-11-29) | Scan-out engine with its own DMA: 1080x2340 ARGB8888 at 60 Hz from display memory at 0x4000_0000, tear-free page flips, underrun counter | Done in RTL: verified pixel-exact against a reference frame. Panel link (MIPI DSI PHY) and composition layers/scaler: not yet | Controller: yes. DSI PHY: no (analog) |
| NPU memory channel | Integrated SoC (added 2026-11-29, DEEPX-style) | Dedicated LPDDR5X x32 channel (34 GB/s) for the NPU, with a hardwired INT8 GEMV engine and optional processing-in-memory | Behavioural controller + DRAM timing model, F3 now, X1 in phase 2; no PHY | Controller: yes. PHY and DRAM: no |
| Hinge angle sensor | Separate (I2C), added 2026-11-30 | Hall-effect magnetic angle sensor on the hinge; the SoC's I2C controller polls it and keeps the fold angle in a register | Controller in RTL; sensor is a board model | Controller: yes |
| Power management (clock gating) | Integrated SoC, added 2026-11-30 | PMU stops the clock of cores idle in WFI, wakes them on interrupts, keeps an energy account | Clock gating in RTL; power gating and DVFS not yet | Yes |
| Memory controller | Integrated SoC | Replace the on-chip-only RAM with an LPDDR5X-class controller: command scheduler, bank/row tracking, refresh, QoS between CPU/GPU/NPU/ISP | On-chip SRAM only | Controller logic: yes, verified against a DRAM timing model. PHY (analog, high-speed I/O): no |
| 5G/6G modem | Integrated if competitive | Decision rule: integrate only if it matches a discrete modem. Until then the SoC gets a high-speed link (PCIe-class) and shared-memory mailbox for an external modem | Not started | A competitive modem is not achievable here (3GPP DSP, RF, protocol stack, carrier certification). The interface is |
| Wi-Fi + Bluetooth | Integrated connectivity chip (separate combo chip) | SoC side: PCIe-class link for Wi-Fi, UART/PCM for Bluetooth audio and control | Not started | Interfaces: yes. The radios: no |
| GNSS | Integrated or dedicated receiver | Either a GNSS baseband block on the SoC (correlators, tracking) with an external RF front-end, or a dedicated receiver on UART/I2C | Not started | Baseband correlator block: possible later. RF: no |
| Satellite modem | Separate | UART/PCIe + GPIO wake lines | n/a | Interface only |
| NFC | Separate | I2C/SPI + interrupt line | n/a | Interface only |
| RF front-end | Separate | Controlled by the modem (MIPI RFFE), not by the SoC directly | n/a | No |
| Antennas | Separate | Board design | n/a | No |

## What this adds to the chip roadmap
1. **Peripheral and I/O set** (needed anyway for Linux step 5): interrupt controller (PLIC), UART, SPI, I2C, GPIO,
   then a PCIe-class link controller (modem, Wi-Fi), USB, storage (UFS-class), display out (MIPI DSI-class),
   camera in (MIPI CSI-2-class). Digital controller logic only; the high-speed PHYs are analog.
2. **ISP block**, verified against a software reference pipeline.
3. **LPDDR memory controller**, verified against a DRAM timing model, with QoS for camera/display real-time traffic.
4. **Modem decision point**: compare an integrated design honestly against discrete modems before committing area.

Order relative to the current plan: the three big-core points (faster cores, vector, FP throughput) first, as
agreed; then Linux step 5 (interrupt controller + UART + SMP) which starts the I/O set above; then memory controller
and ISP.
