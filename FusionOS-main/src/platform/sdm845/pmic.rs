//! Snapdragon 845 / OnePlus 6 power-management building blocks.
//!
//! PM8998/PMI8998 peripherals are SPMI register devices, not ordinary MMIO or
//! I2C devices. This module provides checked 8-bit SPMI transactions, PMI8998
//! SMB2 charger helpers, and PMI8998 WLED4 backlight helpers. Battery telemetry
//! comes from the separate TI BQ27441 fuel gauge on I2C10 at address 0x55.
//!
//! These routines do not claim a working physical power sequence. SPMI
//! controller setup, RPMh regulators, charger IRQs, battery thermal policy,
//! panel power, and WLED string discovery remain hardware bring-up work. QEMU
//! executes the same register logic against RAM-backed SPMI and I2C mocks.
//!
//! Mainline references:
//! - `drivers/power/supply/qcom_smbx.c` (PMI8998 SMB2 charger registers)
//! - `drivers/video/backlight/qcom-wled.c` (WLED4 registers and synchronization)
//! - `drivers/power/supply/bq27xxx_battery.c` (BQ27441 register table)
//! - `arch/arm64/boot/dts/qcom/sdm845-oneplus-common.dtsi` (fuel-gauge topology)

use super::touch::{I2cBus, I2cError};

pub const PMI8998_CHARGER_USID: u8 = 2;
pub const PMI8998_CHARGER_BASE: u16 = 0x1000;
pub const PMI8998_WLED_USID: u8 = 3;
pub const PMI8998_WLED_CONTROL_BASE: u16 = 0xd800;
pub const PMI8998_WLED_SINK_BASE: u16 = 0xd900;

pub const BQ27441_I2C_BUS: u8 = 10;
pub const BQ27441_I2C_ADDRESS: u8 = 0x55;

pub const BATTERY_CHARGER_STATUS_1: u16 = 0x06;
pub const BATTERY_CHARGER_STATUS_2: u16 = 0x07;
pub const CHARGING_ENABLE_CMD: u16 = 0x42;
pub const CHGR_CFG2: u16 = 0x51;
pub const PRE_CHARGE_CURRENT_CFG: u16 = 0x60;
pub const FAST_CHARGE_CURRENT_CFG: u16 = 0x61;
pub const FLOAT_VOLTAGE_CFG: u16 = 0x70;
pub const USBIN_CURRENT_LIMIT_CFG: u16 = 0x370;

pub const USBIN_CURRENT_SCALE_MICROAMPS: u32 = 25_000;
pub const USBIN_CURRENT_LIMIT_MAX_MICROAMPS: u32 = 4_800_000;

pub const WLED_CTRL_FAULT_STATUS: u16 = 0x08;
pub const WLED_CTRL_REAL_TIME_STATUS: u16 = 0x10;
pub const WLED_CTRL_MODULE_ENABLE: u16 = 0x46;
pub const WLED_SINK_SYNC: u16 = 0x47;
pub const WLED_BRIGHTNESS_MAX: u16 = 0x0fff;
pub const WLED4_MIN_NONZERO_BRIGHTNESS: u16 =
    WLED_BRIGHTNESS_MAX * 4 / 1000;

pub const BQ27441_VOLTAGE: u8 = 0x04;
pub const BQ27441_FLAGS: u8 = 0x06;
pub const BQ27441_NOMINAL_AVAILABLE_CAPACITY: u8 = 0x08;
pub const BQ27441_REMAINING_CAPACITY: u8 = 0x0c;
pub const BQ27441_FULL_CHARGE_CAPACITY: u8 = 0x0e;
pub const BQ27441_STATE_OF_CHARGE: u8 = 0x1c;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PmicError {
    SpmiBus,
    I2c(I2cError),
    InvalidUsid,
    InvalidRegisterValue,
    CurrentOutOfRange,
    InvalidBrightness,
    InvalidString,
    InvalidStringMask,
}

impl From<I2cError> for PmicError {
    fn from(error: I2cError) -> Self {
        Self::I2c(error)
    }
}

/// Blocking SPMI byte transport with checked USIDs and read-modify-write.
/// Implementors supply only the two controller-specific primitive operations.
pub trait SpmiBus {
    fn read8(&mut self, usid: u8, address: u16) -> Result<u8, PmicError>;
    fn write8(&mut self, usid: u8, address: u16, value: u8) -> Result<(), PmicError>;

    fn read(&mut self, usid: u8, address: u16) -> Result<u8, PmicError> {
        validate_usid(usid)?;
        self.read8(usid, address)
    }

    fn write(&mut self, usid: u8, address: u16, value: u8) -> Result<(), PmicError> {
        validate_usid(usid)?;
        self.write8(usid, address, value)
    }

    fn update(
        &mut self,
        usid: u8,
        address: u16,
        mask: u8,
        value: u8,
    ) -> Result<(), PmicError> {
        let old = self.read(usid, address)?;
        self.write(usid, address, (old & !mask) | (value & mask))
    }
}

fn validate_usid(usid: u8) -> Result<(), PmicError> {
    if usid > 0x0f {
        Err(PmicError::InvalidUsid)
    } else {
        Ok(())
    }
}

const fn charger_register(offset: u16) -> u16 {
    PMI8998_CHARGER_BASE + offset
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChargeState {
    Trickle,
    PreCharge,
    FastCharge,
    FullOn,
    Taper,
    Terminated,
    Inhibited,
    Disabled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChargerStatus {
    pub state: ChargeState,
    pub input_current_limited: bool,
    pub battery_overvoltage: bool,
    pub battery_too_hot: bool,
    pub battery_too_cold: bool,
}

impl ChargerStatus {
    pub const fn is_charging(&self) -> bool {
        matches!(
            self.state,
            ChargeState::Trickle
                | ChargeState::PreCharge
                | ChargeState::FastCharge
                | ChargeState::FullOn
                | ChargeState::Taper
        )
    }

    pub const fn is_full(&self) -> bool {
        matches!(self.state, ChargeState::Terminated | ChargeState::Inhibited)
    }

    pub const fn has_fault(&self) -> bool {
        self.battery_overvoltage || self.battery_too_hot || self.battery_too_cold
    }
}

/// PMI8998 SMB2 charger operations. No initialization or enable sequence is
/// implied by construction; each operation is explicit and uses SPMI USID 2.
pub struct Smb2Charger;

impl Smb2Charger {
    pub fn status<B: SpmiBus>(bus: &mut B) -> Result<ChargerStatus, PmicError> {
        let status1 = bus.read(
            PMI8998_CHARGER_USID,
            charger_register(BATTERY_CHARGER_STATUS_1),
        )?;
        let status2 = bus.read(
            PMI8998_CHARGER_USID,
            charger_register(BATTERY_CHARGER_STATUS_2),
        )?;
        let state = match status1 & 0x07 {
            0 => ChargeState::Trickle,
            1 => ChargeState::PreCharge,
            2 => ChargeState::FastCharge,
            3 => ChargeState::FullOn,
            4 => ChargeState::Taper,
            5 => ChargeState::Terminated,
            6 => ChargeState::Inhibited,
            _ => ChargeState::Disabled,
        };
        Ok(ChargerStatus {
            state,
            input_current_limited: status2 & (1 << 7) != 0,
            battery_overvoltage: status2 & (1 << 5) != 0,
            battery_too_hot: status2 & (1 << 1) != 0,
            battery_too_cold: status2 & 1 != 0,
        })
    }

    pub fn charging_enabled<B: SpmiBus>(bus: &mut B) -> Result<bool, PmicError> {
        Ok(bus.read(PMI8998_CHARGER_USID, charger_register(CHARGING_ENABLE_CMD))? & 1 != 0)
    }

    pub fn set_charging_enabled<B: SpmiBus>(
        bus: &mut B,
        enabled: bool,
    ) -> Result<(), PmicError> {
        bus.update(
            PMI8998_CHARGER_USID,
            charger_register(CHARGING_ENABLE_CMD),
            1,
            enabled as u8,
        )
    }

    /// Select software control for the charger-enable command (CHGR_CFG2 bit 7).
    pub fn select_software_charge_enable<B: SpmiBus>(
        bus: &mut B,
    ) -> Result<(), PmicError> {
        bus.update(
            PMI8998_CHARGER_USID,
            charger_register(CHGR_CFG2),
            1 << 7,
            1 << 7,
        )
    }

    /// Set USB input current with mainline's 25,000-uA/register-unit scaling.
    /// Non-multiples are rounded down exactly as in `qcom_smbx.c`.
    pub fn set_usb_input_current_limit<B: SpmiBus>(
        bus: &mut B,
        microamps: u32,
    ) -> Result<(), PmicError> {
        if microamps > USBIN_CURRENT_LIMIT_MAX_MICROAMPS {
            return Err(PmicError::CurrentOutOfRange);
        }
        let raw = (microamps / USBIN_CURRENT_SCALE_MICROAMPS) as u8;
        bus.write(
            PMI8998_CHARGER_USID,
            charger_register(USBIN_CURRENT_LIMIT_CFG),
            raw,
        )
    }

    pub fn usb_input_current_limit<B: SpmiBus>(bus: &mut B) -> Result<u32, PmicError> {
        let raw = bus.read(
            PMI8998_CHARGER_USID,
            charger_register(USBIN_CURRENT_LIMIT_CFG),
        )?;
        Ok(raw as u32 * USBIN_CURRENT_SCALE_MICROAMPS)
    }

    pub fn set_pre_charge_current_raw<B: SpmiBus>(
        bus: &mut B,
        raw: u8,
    ) -> Result<(), PmicError> {
        if raw > 0x3f {
            return Err(PmicError::InvalidRegisterValue);
        }
        bus.update(
            PMI8998_CHARGER_USID,
            charger_register(PRE_CHARGE_CURRENT_CFG),
            0x3f,
            raw,
        )
    }

    pub fn set_fast_charge_current_raw<B: SpmiBus>(
        bus: &mut B,
        raw: u8,
    ) -> Result<(), PmicError> {
        bus.write(
            PMI8998_CHARGER_USID,
            charger_register(FAST_CHARGE_CURRENT_CFG),
            raw,
        )
    }

    pub fn set_float_voltage_raw<B: SpmiBus>(
        bus: &mut B,
        raw: u8,
    ) -> Result<(), PmicError> {
        bus.write(
            PMI8998_CHARGER_USID,
            charger_register(FLOAT_VOLTAGE_CFG),
            raw,
        )
    }
}

const fn wled_control(offset: u16) -> u16 {
    PMI8998_WLED_CONTROL_BASE + offset
}

const fn wled_sink(offset: u16) -> u16 {
    PMI8998_WLED_SINK_BASE + offset
}

const fn wled_string_enable(string: u8) -> u16 {
    wled_sink(0x50 + string as u16 * 0x10)
}

const fn wled_string_full_scale(string: u8) -> u16 {
    wled_sink(0x52 + string as u16 * 0x10)
}

const fn wled_string_brightness(string: u8) -> u16 {
    wled_sink(0x57 + string as u16 * 0x10)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WledFaults {
    pub current_limit: bool,
    pub overvoltage: bool,
    pub short_circuit: bool,
    pub real_time_overvoltage: bool,
}

/// PMI8998 WLED4 configuration for up to four hardware strings.
pub struct Wled4 {
    string_mask: u8,
}

impl Wled4 {
    pub fn new(string_mask: u8) -> Result<Self, PmicError> {
        if string_mask == 0 || string_mask & !0x0f != 0 {
            return Err(PmicError::InvalidStringMask);
        }
        Ok(Self { string_mask })
    }

    pub const fn string_mask(&self) -> u8 {
        self.string_mask
    }

    fn validate_string(&self, string: u8) -> Result<(), PmicError> {
        if string >= 4 || self.string_mask & (1 << string) == 0 {
            Err(PmicError::InvalidString)
        } else {
            Ok(())
        }
    }

    pub fn module_enabled<B: SpmiBus>(&self, bus: &mut B) -> Result<bool, PmicError> {
        Ok(bus.read(PMI8998_WLED_USID, wled_control(WLED_CTRL_MODULE_ENABLE))?
            & (1 << 7)
            != 0)
    }

    pub fn set_module_enabled<B: SpmiBus>(
        &self,
        bus: &mut B,
        enabled: bool,
    ) -> Result<(), PmicError> {
        bus.update(
            PMI8998_WLED_USID,
            wled_control(WLED_CTRL_MODULE_ENABLE),
            1 << 7,
            if enabled { 1 << 7 } else { 0 },
        )
    }

    pub fn set_string_enabled<B: SpmiBus>(
        &self,
        bus: &mut B,
        string: u8,
        enabled: bool,
    ) -> Result<(), PmicError> {
        self.validate_string(string)?;
        bus.update(
            PMI8998_WLED_USID,
            wled_string_enable(string),
            1 << 7,
            if enabled { 1 << 7 } else { 0 },
        )
    }

    pub fn set_full_scale_current_raw<B: SpmiBus>(
        &self,
        bus: &mut B,
        string: u8,
        raw: u8,
    ) -> Result<(), PmicError> {
        self.validate_string(string)?;
        if raw > 0x0f {
            return Err(PmicError::InvalidRegisterValue);
        }
        bus.update(
            PMI8998_WLED_USID,
            wled_string_full_scale(string),
            0x0f,
            raw,
        )
    }

    pub fn faults<B: SpmiBus>(&self, bus: &mut B) -> Result<WledFaults, PmicError> {
        let fault = bus.read(PMI8998_WLED_USID, wled_control(WLED_CTRL_FAULT_STATUS))?;
        let real_time =
            bus.read(PMI8998_WLED_USID, wled_control(WLED_CTRL_REAL_TIME_STATUS))?;
        Ok(WledFaults {
            current_limit: fault & 1 != 0,
            overvoltage: fault & (1 << 1) != 0,
            short_circuit: fault & (1 << 2) != 0,
            real_time_overvoltage: real_time & (1 << 1) != 0,
        })
    }

    /// Write 12-bit little-endian brightness to every configured string.
    /// WLED4 values from 1 through 15 are raised to its 0.4% lower limit.
    pub fn write_brightness<B: SpmiBus>(
        &self,
        bus: &mut B,
        mut brightness: u16,
    ) -> Result<(), PmicError> {
        if brightness > WLED_BRIGHTNESS_MAX {
            return Err(PmicError::InvalidBrightness);
        }
        if brightness > 0 && brightness < WLED4_MIN_NONZERO_BRIGHTNESS {
            brightness = WLED4_MIN_NONZERO_BRIGHTNESS;
        }
        let bytes = brightness.to_le_bytes();
        for string in 0..4u8 {
            if self.string_mask & (1 << string) != 0 {
                let register = wled_string_brightness(string);
                bus.write(PMI8998_WLED_USID, register, bytes[0])?;
                bus.write(PMI8998_WLED_USID, register + 1, bytes[1])?;
            }
        }
        Ok(())
    }

    pub fn read_brightness<B: SpmiBus>(
        &self,
        bus: &mut B,
        string: u8,
    ) -> Result<u16, PmicError> {
        self.validate_string(string)?;
        let register = wled_string_brightness(string);
        let low = bus.read(PMI8998_WLED_USID, register)?;
        let high = bus.read(PMI8998_WLED_USID, register + 1)?;
        Ok(u16::from_le_bytes([low, high]) & WLED_BRIGHTNESS_MAX)
    }

    /// Apply pending brightness by clearing then setting configured sync bits.
    pub fn synchronize<B: SpmiBus>(&self, bus: &mut B) -> Result<(), PmicError> {
        bus.update(
            PMI8998_WLED_USID,
            wled_sink(WLED_SINK_SYNC),
            self.string_mask,
            0,
        )?;
        bus.update(
            PMI8998_WLED_USID,
            wled_sink(WLED_SINK_SYNC),
            self.string_mask,
            self.string_mask,
        )
    }

    pub fn set_brightness<B: SpmiBus>(
        &self,
        bus: &mut B,
        brightness: u16,
    ) -> Result<(), PmicError> {
        self.write_brightness(bus, brightness)?;
        self.synchronize(bus)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BatteryStatus {
    pub voltage_mv: u16,
    pub flags: u16,
    pub nominal_available_capacity_mah: u16,
    pub remaining_capacity_mah: u16,
    pub full_charge_capacity_mah: u16,
    pub state_of_charge_percent: u16,
}

/// TI BQ27441 fuel gauge using little-endian 16-bit command reads.
pub struct Bq27441<B: I2cBus> {
    bus: B,
    address: u8,
}

impl<B: I2cBus> Bq27441<B> {
    pub const fn new(bus: B) -> Self {
        Self { bus, address: BQ27441_I2C_ADDRESS }
    }

    pub const fn with_address(bus: B, address: u8) -> Self {
        Self { bus, address }
    }

    pub fn state_of_charge(&mut self) -> Result<u16, PmicError> {
        self.read_word(BQ27441_STATE_OF_CHARGE)
    }

    pub fn battery_status(&mut self) -> Result<BatteryStatus, PmicError> {
        Ok(BatteryStatus {
            voltage_mv: self.read_word(BQ27441_VOLTAGE)?,
            flags: self.read_word(BQ27441_FLAGS)?,
            nominal_available_capacity_mah: self
                .read_word(BQ27441_NOMINAL_AVAILABLE_CAPACITY)?,
            remaining_capacity_mah: self.read_word(BQ27441_REMAINING_CAPACITY)?,
            full_charge_capacity_mah: self.read_word(BQ27441_FULL_CHARGE_CAPACITY)?,
            state_of_charge_percent: self.read_word(BQ27441_STATE_OF_CHARGE)?,
        })
    }

    fn read_word(&mut self, register: u8) -> Result<u16, PmicError> {
        let mut bytes = [0u8; 2];
        self.bus.write_read(self.address, &[register], &mut bytes)?;
        Ok(u16::from_le_bytes(bytes))
    }
}

struct MockSpmi {
    fail_next: bool,
    scratch: u8,
    charger_status1: u8,
    charger_status2: u8,
    charging_enable: u8,
    chgr_cfg2: u8,
    pre_charge: u8,
    fast_charge: u8,
    float_voltage: u8,
    usb_current: u8,
    wled_module: u8,
    wled_fault: u8,
    wled_real_time: u8,
    wled_sync: u8,
    wled_sync_writes: usize,
    string_enable: [u8; 4],
    full_scale: [u8; 4],
    brightness: [u16; 4],
}

impl MockSpmi {
    const fn new() -> Self {
        Self {
            fail_next: false,
            scratch: 0,
            charger_status1: 0,
            charger_status2: 0,
            charging_enable: 0,
            chgr_cfg2: 0,
            pre_charge: 0,
            fast_charge: 0,
            float_voltage: 0,
            usb_current: 0,
            wled_module: 0,
            wled_fault: 0,
            wled_real_time: 0,
            wled_sync: 0,
            wled_sync_writes: 0,
            string_enable: [0; 4],
            full_scale: [0; 4],
            brightness: [0; 4],
        }
    }

    fn fail(&mut self) -> bool {
        if self.fail_next {
            self.fail_next = false;
            true
        } else {
            false
        }
    }
}

impl SpmiBus for MockSpmi {
    fn read8(&mut self, usid: u8, address: u16) -> Result<u8, PmicError> {
        if self.fail() {
            return Err(PmicError::SpmiBus);
        }
        if usid == 0x0f && address == 0xabcd {
            return Ok(self.scratch);
        }
        if usid == PMI8998_CHARGER_USID {
            return match address {
                value if value == charger_register(BATTERY_CHARGER_STATUS_1) => {
                    Ok(self.charger_status1)
                }
                value if value == charger_register(BATTERY_CHARGER_STATUS_2) => {
                    Ok(self.charger_status2)
                }
                value if value == charger_register(CHARGING_ENABLE_CMD) => {
                    Ok(self.charging_enable)
                }
                value if value == charger_register(CHGR_CFG2) => Ok(self.chgr_cfg2),
                value if value == charger_register(PRE_CHARGE_CURRENT_CFG) => {
                    Ok(self.pre_charge)
                }
                value if value == charger_register(FAST_CHARGE_CURRENT_CFG) => {
                    Ok(self.fast_charge)
                }
                value if value == charger_register(FLOAT_VOLTAGE_CFG) => {
                    Ok(self.float_voltage)
                }
                value if value == charger_register(USBIN_CURRENT_LIMIT_CFG) => {
                    Ok(self.usb_current)
                }
                _ => Err(PmicError::SpmiBus),
            };
        }
        if usid == PMI8998_WLED_USID {
            match address {
                value if value == wled_control(WLED_CTRL_MODULE_ENABLE) => {
                    return Ok(self.wled_module);
                }
                value if value == wled_control(WLED_CTRL_FAULT_STATUS) => {
                    return Ok(self.wled_fault);
                }
                value if value == wled_control(WLED_CTRL_REAL_TIME_STATUS) => {
                    return Ok(self.wled_real_time);
                }
                value if value == wled_sink(WLED_SINK_SYNC) => return Ok(self.wled_sync),
                _ => {}
            }
            for string in 0..4usize {
                if address == wled_string_enable(string as u8) {
                    return Ok(self.string_enable[string]);
                }
                if address == wled_string_full_scale(string as u8) {
                    return Ok(self.full_scale[string]);
                }
                let brightness = wled_string_brightness(string as u8);
                if address == brightness {
                    return Ok(self.brightness[string] as u8);
                }
                if address == brightness + 1 {
                    return Ok((self.brightness[string] >> 8) as u8);
                }
            }
        }
        Err(PmicError::SpmiBus)
    }

    fn write8(&mut self, usid: u8, address: u16, value: u8) -> Result<(), PmicError> {
        if self.fail() {
            return Err(PmicError::SpmiBus);
        }
        if usid == 0x0f && address == 0xabcd {
            self.scratch = value;
            return Ok(());
        }
        if usid == PMI8998_CHARGER_USID {
            match address {
                address if address == charger_register(CHARGING_ENABLE_CMD) => {
                    self.charging_enable = value;
                }
                address if address == charger_register(CHGR_CFG2) => self.chgr_cfg2 = value,
                address if address == charger_register(PRE_CHARGE_CURRENT_CFG) => {
                    self.pre_charge = value;
                }
                address if address == charger_register(FAST_CHARGE_CURRENT_CFG) => {
                    self.fast_charge = value;
                }
                address if address == charger_register(FLOAT_VOLTAGE_CFG) => {
                    self.float_voltage = value;
                }
                address if address == charger_register(USBIN_CURRENT_LIMIT_CFG) => {
                    self.usb_current = value;
                }
                _ => return Err(PmicError::SpmiBus),
            }
            return Ok(());
        }
        if usid == PMI8998_WLED_USID {
            match address {
                address if address == wled_control(WLED_CTRL_MODULE_ENABLE) => {
                    self.wled_module = value;
                    return Ok(());
                }
                address if address == wled_sink(WLED_SINK_SYNC) => {
                    self.wled_sync = value;
                    self.wled_sync_writes += 1;
                    return Ok(());
                }
                _ => {}
            }
            for string in 0..4usize {
                if address == wled_string_enable(string as u8) {
                    self.string_enable[string] = value;
                    return Ok(());
                }
                if address == wled_string_full_scale(string as u8) {
                    self.full_scale[string] = value;
                    return Ok(());
                }
                let brightness = wled_string_brightness(string as u8);
                if address == brightness {
                    self.brightness[string] =
                        (self.brightness[string] & 0xff00) | value as u16;
                    return Ok(());
                }
                if address == brightness + 1 {
                    self.brightness[string] =
                        (self.brightness[string] & 0x00ff) | ((value as u16) << 8);
                    return Ok(());
                }
            }
        }
        Err(PmicError::SpmiBus)
    }
}

static mut MOCK_GAUGE_WORDS: [u16; 32] = [0; 32];

struct MockGauge {
    fail_next: bool,
}

impl MockGauge {
    fn new() -> Self {
        for index in 0..32 {
            unsafe {
                core::ptr::write_volatile(
                    core::ptr::addr_of_mut!(MOCK_GAUGE_WORDS).cast::<u16>().add(index),
                    0,
                )
            };
        }
        Self { fail_next: false }
    }

    fn set(&mut self, register: u8, value: u16) {
        unsafe {
            core::ptr::write_volatile(
                core::ptr::addr_of_mut!(MOCK_GAUGE_WORDS)
                    .cast::<u16>()
                    .add(register as usize),
                value,
            )
        };
    }
}

impl I2cBus for MockGauge {
    fn write(&mut self, _address: u8, _bytes: &[u8]) -> Result<(), I2cError> {
        Err(I2cError::Bus)
    }

    fn write_read(
        &mut self,
        address: u8,
        bytes: &[u8],
        read: &mut [u8],
    ) -> Result<(), I2cError> {
        if self.fail_next {
            self.fail_next = false;
            return Err(I2cError::Bus);
        }
        if address != BQ27441_I2C_ADDRESS || bytes.len() != 1 || read.len() != 2 {
            return Err(I2cError::Bus);
        }
        let register = bytes[0] as usize;
        if register >= 32 {
            return Err(I2cError::Bus);
        }
        let value = unsafe {
            core::ptr::read_volatile(
                core::ptr::addr_of!(MOCK_GAUGE_WORDS).cast::<u16>().add(register),
            )
        };
        read.copy_from_slice(&value.to_le_bytes());
        Ok(())
    }
}

/// Verify charger, WLED4, SPMI, and fuel-gauge logic entirely against RAM.
/// No physical charging, backlight, SPMI, or I2C hardware is enabled.
pub fn test_mock() {
    let mut spmi = MockSpmi::new();
    assert_eq!(spmi.read(0x10, 0), Err(PmicError::InvalidUsid));
    spmi.write(0x0f, 0xabcd, 0x5a).expect("SPMI mock write");
    spmi.update(0x0f, 0xabcd, 0x0f, 0x03).expect("SPMI mock RMW");
    assert_eq!(spmi.read(0x0f, 0xabcd), Ok(0x53));

    spmi.charger_status1 = 2;
    spmi.charger_status2 = 0xa3;
    let charger = Smb2Charger::status(&mut spmi).expect("charger status");
    assert_eq!(charger.state, ChargeState::FastCharge);
    assert!(charger.is_charging());
    assert!(!charger.is_full());
    assert!(charger.has_fault());
    assert!(charger.input_current_limited);
    assert!(charger.battery_overvoltage);
    assert!(charger.battery_too_hot);
    assert!(charger.battery_too_cold);

    spmi.charging_enable = 0xaa;
    Smb2Charger::set_charging_enabled(&mut spmi, true).expect("charger enable");
    assert_eq!(spmi.charging_enable, 0xab);
    assert_eq!(Smb2Charger::charging_enabled(&mut spmi), Ok(true));
    Smb2Charger::set_charging_enabled(&mut spmi, false).expect("charger disable");
    assert_eq!(spmi.charging_enable, 0xaa);
    spmi.chgr_cfg2 = 0x01;
    Smb2Charger::select_software_charge_enable(&mut spmi).expect("software enable");
    assert_eq!(spmi.chgr_cfg2, 0x81);

    Smb2Charger::set_usb_input_current_limit(&mut spmi, 1_000_001)
        .expect("quantized USB current");
    assert_eq!(spmi.usb_current, 40);
    assert_eq!(Smb2Charger::usb_input_current_limit(&mut spmi), Ok(1_000_000));
    assert_eq!(
        Smb2Charger::set_usb_input_current_limit(&mut spmi, 4_800_001),
        Err(PmicError::CurrentOutOfRange)
    );
    spmi.pre_charge = 0xc0;
    Smb2Charger::set_pre_charge_current_raw(&mut spmi, 0x3f).expect("pre-charge raw");
    assert_eq!(spmi.pre_charge, 0xff);
    Smb2Charger::set_fast_charge_current_raw(&mut spmi, 0x5a).expect("fast-charge raw");
    Smb2Charger::set_float_voltage_raw(&mut spmi, 0xa5).expect("float-voltage raw");
    assert_eq!((spmi.fast_charge, spmi.float_voltage), (0x5a, 0xa5));

    assert!(matches!(Wled4::new(0), Err(PmicError::InvalidStringMask)));
    assert!(matches!(Wled4::new(0x10), Err(PmicError::InvalidStringMask)));
    let wled = Wled4::new(0b0101).expect("two WLED strings");
    spmi.wled_module = 0x01;
    wled.set_module_enabled(&mut spmi, true).expect("WLED module enable");
    assert_eq!(spmi.wled_module, 0x81);
    assert_eq!(wled.module_enabled(&mut spmi), Ok(true));
    spmi.string_enable[0] = 0x01;
    wled.set_string_enabled(&mut spmi, 0, true).expect("WLED string enable");
    assert_eq!(spmi.string_enable[0], 0x81);
    spmi.full_scale[0] = 0xf0;
    wled.set_full_scale_current_raw(&mut spmi, 0, 0x0a).expect("WLED full scale");
    assert_eq!(spmi.full_scale[0], 0xfa);
    assert_eq!(
        wled.set_string_enabled(&mut spmi, 1, true),
        Err(PmicError::InvalidString)
    );

    spmi.wled_fault = 0x07;
    spmi.wled_real_time = 0x02;
    assert_eq!(
        wled.faults(&mut spmi),
        Ok(WledFaults {
            current_limit: true,
            overvoltage: true,
            short_circuit: true,
            real_time_overvoltage: true,
        })
    );
    spmi.wled_sync = 0x0a;
    wled.set_brightness(&mut spmi, 0x0abc).expect("WLED brightness");
    assert_eq!(wled.read_brightness(&mut spmi, 0), Ok(0x0abc));
    assert_eq!(wled.read_brightness(&mut spmi, 2), Ok(0x0abc));
    assert_eq!(spmi.brightness[1], 0);
    assert_eq!(spmi.wled_sync, 0x0f);
    assert_eq!(spmi.wled_sync_writes, 2);
    wled.set_brightness(&mut spmi, 1).expect("WLED lower limit");
    assert_eq!(wled.read_brightness(&mut spmi, 0), Ok(WLED4_MIN_NONZERO_BRIGHTNESS));
    assert_eq!(
        wled.set_brightness(&mut spmi, WLED_BRIGHTNESS_MAX + 1),
        Err(PmicError::InvalidBrightness)
    );

    spmi.fail_next = true;
    assert_eq!(spmi.read(0x0f, 0xabcd), Err(PmicError::SpmiBus));

    {
        let mut mock = MockGauge::new();
        mock.fail_next = true;
        let mut gauge = Bq27441::new(mock);
        assert_eq!(gauge.state_of_charge(), Err(PmicError::I2c(I2cError::Bus)));
    }
    {
        let mut mock = MockGauge::new();
        mock.set(BQ27441_VOLTAGE, 3800);
        mock.set(BQ27441_FLAGS, 0x0200);
        mock.set(BQ27441_NOMINAL_AVAILABLE_CAPACITY, 3000);
        mock.set(BQ27441_REMAINING_CAPACITY, 2610);
        mock.set(BQ27441_FULL_CHARGE_CAPACITY, 3050);
        mock.set(BQ27441_STATE_OF_CHARGE, 87);
        let mut gauge = Bq27441::new(mock);
        assert_eq!(gauge.state_of_charge(), Ok(87));
        assert_eq!(
            gauge.battery_status(),
            Ok(BatteryStatus {
                voltage_mv: 3800,
                flags: 0x0200,
                nominal_available_capacity_mah: 3000,
                remaining_capacity_mah: 2610,
                full_charge_capacity_mah: 3050,
                state_of_charge_percent: 87,
            })
        );
    }
}
