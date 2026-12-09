//! Power/battery interface (Part 7.5).
//!
//! QEMU exposes no battery to the guest. The v1 backend therefore returns an
//! explicitly simulated full battery, while keeping the hardware-independent
//! status type that a real PMIC driver can populate later. Callers must use
//! `source` to avoid presenting the mock as a physical measurement.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatterySource {
    /// Deterministic development value; not read from hardware.
    Mock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryStatus {
    pub level_percent: u8,
    pub source: BatterySource,
}

/// Read the current battery status. A future hardware backend can replace
/// this function without changing the agent tool or its response shaping.
pub fn battery_status() -> BatteryStatus {
    BatteryStatus {
        level_percent: 100,
        source: BatterySource::Mock,
    }
}
