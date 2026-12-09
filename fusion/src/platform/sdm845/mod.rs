//! Snapdragon 845 platform support.
//!
//! The hardware layer contains polling UARTDM output, DT-selected display,
//! Synaptics RMI4 touch, and PMI8998/BQ27441 power-management protocols. QUP
//! I2C, SPMI, RPMh, clocks, pinctrl, power domains, DSI-PHY, panel, and board
//! setup remain explicit bring-up boundaries until physical-device testing.

pub mod display;
pub mod pmic;
pub mod touch;
pub mod uart;

/// Requested SDM845 debug-UART default, retained as a platform hint only.
///
/// A driver instance must use the address from an enabled DTB node instead of
/// speculatively accessing this address. No enabled Qualcomm UART node selects
/// the QEMU PL011 mock/fallback backend. The OnePlus 6 address and bootloader
/// UART configuration remain unverified until hardware bring-up.
pub const DEFAULT_DEBUG_UART_PHYSICAL_BASE: u64 = 0x091a_0000;
