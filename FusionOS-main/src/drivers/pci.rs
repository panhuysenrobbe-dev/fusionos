//! Minimal PCI configuration-space access for virtio-pci discovery.
//!
//! Only the x86 PCI type-1 mechanism lives here. VirtIO drivers consume
//! architecture-neutral values (vendor IDs, BAR addresses, capabilities).
//!
//! A2 deviation record: the requested `src/arch/x86_64/pci.rs` did not exist;
//! this established PCI module is extended instead of creating a second PCI
//! configuration-space implementation.

use crate::arch::x86_64::io::{inl, outl};
use crate::vfs::Error;

const CONFIG_ADDRESS: u16 = 0x0cf8;
const CONFIG_DATA: u16 = 0x0cfc;

pub const VIRTIO_VENDOR: u16 = 0x1af4;
pub const VIRTIO_BLOCK_MODERN: u16 = 0x1042;
pub const VIRTIO_BLOCK_TRANSITIONAL: u16 = 0x1001;
pub const VIRTIO_NET_MODERN: u16 = 0x1041;
pub const VIRTIO_NET_TRANSITIONAL: u16 = 0x1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciAddress {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

impl PciAddress {
    pub const fn new(bus: u8, device: u8, function: u8) -> Self {
        Self {
            bus,
            device,
            function,
        }
    }

    fn selector(self, offset: u8) -> u32 {
        0x8000_0000
            | ((self.bus as u32) << 16)
            | ((self.device as u32) << 11)
            | ((self.function as u32) << 8)
            | ((offset & 0xfc) as u32)
    }
}

pub fn read32(address: PciAddress, offset: u8) -> u32 {
    // SAFETY: configuration reads do not mutate device state. The selector
    // targets exactly one bus/device/function and a DWORD-aligned register.
    unsafe {
        outl(CONFIG_ADDRESS, address.selector(offset));
        inl(CONFIG_DATA)
    }
}

pub fn write32(address: PciAddress, offset: u8, value: u32) {
    // SAFETY: callers only write standard command/BAR registers belonging to
    // the device they have enumerated.
    unsafe {
        outl(CONFIG_ADDRESS, address.selector(offset));
        outl(CONFIG_DATA, value);
    }
}

pub fn read16(address: PciAddress, offset: u8) -> u16 {
    let shift = (offset & 2) * 8;
    (read32(address, offset) >> shift) as u16
}

pub fn read8(address: PciAddress, offset: u8) -> u8 {
    let shift = (offset & 3) * 8;
    (read32(address, offset) >> shift) as u8
}

pub fn write16(address: PciAddress, offset: u8, value: u16) {
    let aligned = offset & !3;
    let shift = (offset & 2) * 8;
    let mask = !(0xffffu32 << shift);
    let old = read32(address, aligned);
    write32(address, aligned, (old & mask) | ((value as u32) << shift));
}

pub fn identity(address: PciAddress) -> Option<(u16, u16)> {
    let id = read32(address, 0);
    if id == 0xffff_ffff {
        None
    } else {
        Some((id as u16, (id >> 16) as u16))
    }
}

fn find_virtio(wanted: impl Fn(u16) -> bool) -> Option<PciAddress> {
    for bus in 0..=255u16 {
        for device in 0..32u8 {
            let first = PciAddress::new(bus as u8, device, 0);
            if identity(first).is_none() {
                continue;
            }
            let header_type = read8(first, 0x0e);
            let functions = if header_type & 0x80 != 0 { 8 } else { 1 };
            for function in 0..functions {
                let address = PciAddress::new(bus as u8, device, function);
                let Some((vendor, device_id)) = identity(address) else {
                    continue;
                };
                if vendor == VIRTIO_VENDOR && wanted(device_id) {
                    return Some(address);
                }
            }
        }
    }
    None
}

pub fn find_virtio_block() -> Option<PciAddress> {
    find_virtio(|id| matches!(id, VIRTIO_BLOCK_MODERN | VIRTIO_BLOCK_TRANSITIONAL))
}

/// Find modern or transitional PCI IDs. Both must subsequently negotiate the
/// modern VirtIO 1.x interface; the legacy I/O-port protocol is never used.
pub fn find_virtio_net() -> Option<PciAddress> {
    find_virtio(|id| matches!(id, VIRTIO_NET_MODERN | VIRTIO_NET_TRANSITIONAL))
}

pub fn find_capability(address: PciAddress, wanted: u8) -> Option<u8> {
    if read16(address, 0x06) & (1 << 4) == 0 {
        return None;
    }
    let mut offset = read8(address, 0x34) & !3;
    // A malformed list must not loop forever. PCI configuration space has at
    // most 64 DWORD-aligned capability positions.
    for _ in 0..64 {
        if offset == 0 {
            return None;
        }
        let id = read8(address, offset);
        let next = read8(address, offset + 1) & !3;
        if id == wanted {
            return Some(offset);
        }
        if next == offset {
            return None;
        }
        offset = next;
    }
    None
}

/// Return a memory BAR's physical base. I/O-port BARs are deliberately not
/// accepted: the modern driver maps device memory into the kernel MMIO window.
pub fn memory_bar(address: PciAddress, index: u8) -> Result<u64, Error> {
    if index > 5 {
        return Err(Error::Unsupported);
    }
    let offset = 0x10 + index * 4;
    let low = read32(address, offset);
    if low & 1 != 0 {
        return Err(Error::Unsupported);
    }
    let mut base = (low & 0xffff_fff0) as u64;
    if low & 0x06 == 0x04 {
        if index == 5 {
            return Err(Error::Unsupported);
        }
        base |= (read32(address, offset + 4) as u64) << 32;
    }
    if base == 0 {
        Err(Error::Unsupported)
    } else {
        Ok(base)
    }
}

pub fn enable_memory_and_bus_master(address: PciAddress) {
    let command = read16(address, 0x04);
    write16(address, 0x04, command | (1 << 1) | (1 << 2));
}
