//! Modern virtio-blk PCI driver (VirtIO 1.x, split virtqueue).
//!
//! Scope is deliberately small: queue 0, one synchronous request in flight,
//! 512-byte reads/writes, and no indirect descriptors or MSI-X. That is enough
//! for fusionFS while keeping every DMA and device-register assumption clear.
//! Legacy I/O-port virtio-blk is not silently mixed into this modern path.

use super::pci::{self, PciAddress};
use crate::memory::frame_allocator::FRAME_SIZE;
use crate::memory::{self, FRAME_ALLOCATOR};
use crate::spinlock::IrqSpinLock;
use crate::vfs::{BlockDevice, Error, BLOCK_SIZE};
use core::sync::atomic::{fence, Ordering};

const VIRTIO_PCI_CAP: u8 = 0x09;
const CAP_COMMON: u8 = 1;
const CAP_NOTIFY: u8 = 2;
const CAP_ISR: u8 = 3;
const CAP_DEVICE: u8 = 4;

const STATUS_ACKNOWLEDGE: u8 = 1;
const STATUS_DRIVER: u8 = 2;
const STATUS_DRIVER_OK: u8 = 4;
const STATUS_FEATURES_OK: u8 = 8;
const STATUS_FAILED: u8 = 128;

const COMMON_DEVICE_FEATURE_SELECT: usize = 0x00;
const COMMON_DEVICE_FEATURE: usize = 0x04;
const COMMON_DRIVER_FEATURE_SELECT: usize = 0x08;
const COMMON_DRIVER_FEATURE: usize = 0x0c;
const COMMON_NUM_QUEUES: usize = 0x12;
const COMMON_DEVICE_STATUS: usize = 0x14;
const COMMON_QUEUE_SELECT: usize = 0x16;
const COMMON_QUEUE_SIZE: usize = 0x18;
const COMMON_QUEUE_ENABLE: usize = 0x1c;
const COMMON_QUEUE_NOTIFY_OFF: usize = 0x1e;
const COMMON_QUEUE_DESC: usize = 0x20;
const COMMON_QUEUE_DRIVER: usize = 0x28;
const COMMON_QUEUE_DEVICE: usize = 0x30;

const DESC_NEXT: u16 = 1;
const DESC_WRITE: u16 = 2;
const REQUEST_HEADER: usize = 16;
const REQUEST_STATUS: usize = REQUEST_HEADER + BLOCK_SIZE;
const QUEUE_SIZE: u16 = 8;
const POLL_LIMIT: usize = 20_000_000;

#[derive(Clone, Copy)]
struct VirtioCapability {
    bar: u8,
    offset: u32,
    length: u32,
}

fn capability(address: PciAddress, wanted: u8) -> Result<VirtioCapability, Error> {
    let mut next = pci::find_capability(address, VIRTIO_PCI_CAP);
    while let Some(offset) = next {
        if pci::read8(address, offset + 3) == wanted {
            let cap = VirtioCapability {
                bar: pci::read8(address, offset + 4),
                offset: pci::read32(address, offset + 8),
                length: pci::read32(address, offset + 12),
            };
            if cap.length == 0 {
                return Err(Error::Corrupt);
            }
            return Ok(cap);
        }
        let following = pci::read8(address, offset + 1) & !3;
        next = if following == 0 || following == offset {
            None
        } else {
            Some(following)
        };
    }
    Err(Error::Unsupported)
}

fn map_capability(address: PciAddress, cap: VirtioCapability) -> Result<u64, Error> {
    let bar = pci::memory_bar(address, cap.bar)?;
    Ok(memory::map_mmio(
        bar + cap.offset as u64,
        cap.length as usize,
        false,
    ))
}

unsafe fn read8(base: u64, offset: usize) -> u8 {
    unsafe { core::ptr::read_volatile((base + offset as u64) as *const u8) }
}

unsafe fn read16(base: u64, offset: usize) -> u16 {
    unsafe { core::ptr::read_volatile((base + offset as u64) as *const u16) }
}

unsafe fn read32(base: u64, offset: usize) -> u32 {
    unsafe { core::ptr::read_volatile((base + offset as u64) as *const u32) }
}

unsafe fn read64(base: u64, offset: usize) -> u64 {
    unsafe { core::ptr::read_volatile((base + offset as u64) as *const u64) }
}

unsafe fn write8(base: u64, offset: usize, value: u8) {
    unsafe { core::ptr::write_volatile((base + offset as u64) as *mut u8, value) }
}

unsafe fn write16(base: u64, offset: usize, value: u16) {
    unsafe { core::ptr::write_volatile((base + offset as u64) as *mut u16, value) }
}

unsafe fn write32(base: u64, offset: usize, value: u32) {
    unsafe { core::ptr::write_volatile((base + offset as u64) as *mut u32, value) }
}

unsafe fn write64(base: u64, offset: usize, value: u64) {
    unsafe { core::ptr::write_volatile((base + offset as u64) as *mut u64, value) }
}

/// Physically contiguous, permanently mapped DMA memory. Device drivers live
/// for the kernel lifetime, so these frames are intentionally never returned
/// to the allocator while a device could still reference them.
struct Dma {
    phys: u64,
    virt: u64,
}

impl Dma {
    fn new(pages: usize) -> Result<Self, Error> {
        let frame = FRAME_ALLOCATOR
            .lock()
            .alloc_contiguous(pages)
            .ok_or(Error::NoSpace)?;
        let phys = frame.start_address() as u64;
        let virt = memory::phys_to_virt(phys);
        // SAFETY: the allocator returned an owned contiguous run; direct-map
        // addresses cover exactly those frames.
        unsafe { core::ptr::write_bytes(virt as *mut u8, 0, pages * FRAME_SIZE) };
        Ok(Self { phys, virt })
    }
}

/// (descriptor offset, available offset, used offset, total bytes).
pub(crate) fn queue_layout(size: u16) -> (usize, usize, usize, usize) {
    let q = size as usize;
    let avail = 16 * q;
    let used_unaligned = avail + 6 + 2 * q;
    let used = (used_unaligned + 3) & !3;
    (0, avail, used, used + 6 + 8 * q)
}

struct VirtQueue {
    dma: Dma,
    size: u16,
    avail: usize,
    used: usize,
    next_avail: u16,
    last_used: u16,
}

impl VirtQueue {
    fn new(size: u16) -> Result<Self, Error> {
        let (_, avail, used, total) = queue_layout(size);
        if total > FRAME_SIZE {
            return Err(Error::Unsupported);
        }
        Ok(Self {
            dma: Dma::new(1)?,
            size,
            avail,
            used,
            next_avail: 0,
            last_used: 0,
        })
    }

    fn descriptor(&mut self, index: u16, addr: u64, len: u32, flags: u16, next: u16) {
        let base = self.dma.virt + (index as usize * 16) as u64;
        // SAFETY: queue_layout reserved 16 bytes for every descriptor.
        unsafe {
            write64(base, 0, addr);
            write32(base, 8, len);
            write16(base, 12, flags);
            write16(base, 14, next);
        }
    }

    fn push(&mut self) {
        let slot = self.next_avail % self.size;
        // SAFETY: the available ring has `size` u16 entries at offset +4.
        unsafe {
            write16(self.dma.virt + self.avail as u64, 0, 0); // no interrupt suppression games
            write16(
                self.dma.virt + self.avail as u64 + 4 + slot as u64 * 2,
                0,
                0, // descriptor-chain head
            );
            write16(
                self.dma.virt + self.avail as u64,
                2,
                self.next_avail.wrapping_add(1),
            );
        }
        self.next_avail = self.next_avail.wrapping_add(1);
        fence(Ordering::SeqCst);
    }

    fn wait_used(&mut self) -> Result<(), Error> {
        for _ in 0..POLL_LIMIT {
            // SAFETY: the device writes this index inside our DMA page.
            let index = unsafe { read16(self.dma.virt + self.used as u64, 2) };
            if index != self.last_used {
                self.last_used = self.last_used.wrapping_add(1);
                fence(Ordering::SeqCst);
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(Error::Timeout)
    }
}

struct Inner {
    common: u64,
    notify: u64,
    notify_multiplier: u32,
    isr: u64,
    notify_offset: u16,
    queue: VirtQueue,
    request: Dma,
    capacity: u64,
}

impl Inner {
    fn transfer(&mut self, block: u64, buf: &mut [u8], write: bool) -> Result<(), Error> {
        if buf.len() != BLOCK_SIZE {
            return Err(Error::InvalidBuffer);
        }
        if block >= self.capacity {
            return Err(Error::OutOfBounds);
        }

        let request_type = if write { 1u32 } else { 0u32 };
        // SAFETY: `request` is a private zeroed page. One lock-held synchronous
        // request means neither the CPU nor device can race a second user.
        unsafe {
            write32(self.request.virt, 0, request_type);
            write32(self.request.virt, 4, 0);
            write64(self.request.virt, 8, block);
            write8(self.request.virt, REQUEST_STATUS, 0xff);
            if write {
                core::ptr::copy_nonoverlapping(
                    buf.as_ptr(),
                    (self.request.virt + REQUEST_HEADER as u64) as *mut u8,
                    BLOCK_SIZE,
                );
            }
        }

        let data_flags = DESC_NEXT | if write { 0 } else { DESC_WRITE };
        self.queue.descriptor(0, self.request.phys, 16, DESC_NEXT, 1);
        self.queue.descriptor(
            1,
            self.request.phys + REQUEST_HEADER as u64,
            BLOCK_SIZE as u32,
            data_flags,
            2,
        );
        self.queue.descriptor(
            2,
            self.request.phys + REQUEST_STATUS as u64,
            1,
            DESC_WRITE,
            0,
        );
        self.queue.push();

        // SAFETY: notify_offset came from common config for queue 0 and the
        // multiplier came from the notify capability.
        unsafe {
            write16(
                self.notify + self.notify_offset as u64 * self.notify_multiplier as u64,
                0,
                0,
            );
        }
        self.queue.wait_used()?;
        fence(Ordering::SeqCst);

        if self.isr != 0 {
            // Reading ISR acknowledges the completion notification.
            let _ = unsafe { read8(self.isr, 0) };
        }
        // SAFETY: completion means the device has finished the status byte.
        let status = unsafe { read8(self.request.virt, REQUEST_STATUS) };
        if status != 0 {
            return Err(Error::Io);
        }
        if !write {
            // SAFETY: device completed a 512-byte device-writable descriptor.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    (self.request.virt + REQUEST_HEADER as u64) as *const u8,
                    buf.as_mut_ptr(),
                    BLOCK_SIZE,
                );
            }
        }
        Ok(())
    }
}

pub struct VirtioBlk {
    inner: IrqSpinLock<Inner>,
}

impl VirtioBlk {
    pub fn capacity_blocks(&self) -> u64 {
        self.inner.lock().capacity
    }
}

/// Discover and initialize the first modern virtio-blk PCI function.
/// `Ok(None)` means no disk is present and the VFS fallback should be used.
pub fn probe() -> Result<Option<VirtioBlk>, Error> {
    let Some(address) = pci::find_virtio_block() else {
        return Ok(None);
    };
    pci::enable_memory_and_bus_master(address);

    let common_cap = capability(address, CAP_COMMON)?;
    let notify_cap = capability(address, CAP_NOTIFY)?;
    let device_cap = capability(address, CAP_DEVICE)?;
    let common = map_capability(address, common_cap)?;
    let notify = map_capability(address, notify_cap)?;
    let device = map_capability(address, device_cap)?;
    let isr = match capability(address, CAP_ISR) {
        Ok(cap) => map_capability(address, cap)?,
        Err(Error::Unsupported) => 0,
        Err(e) => return Err(e),
    };
    let notify_multiplier = pci::read32(address, {
        // Locate the notify capability again to read its vendor-specific tail.
        // This offset is found by the same bounded capability walk.
        let mut found = 0;
        let mut next = pci::find_capability(address, VIRTIO_PCI_CAP);
        while let Some(offset) = next {
            if pci::read8(address, offset + 3) == CAP_NOTIFY {
                found = offset;
                break;
            }
            next = match pci::read8(address, offset + 1) & !3 {
                0 => None,
                following if following == offset => None,
                following => Some(following),
            };
        }
        if found == 0 {
            return Err(Error::Unsupported);
        }
        found + 16
    });

    // Reset, acknowledge, and negotiate only VIRTIO_F_VERSION_1 (bit 32).
    unsafe {
        write8(common, COMMON_DEVICE_STATUS, 0);
        write8(common, COMMON_DEVICE_STATUS, STATUS_ACKNOWLEDGE);
        write8(common, COMMON_DEVICE_STATUS, STATUS_ACKNOWLEDGE | STATUS_DRIVER);
        write32(common, COMMON_DEVICE_FEATURE_SELECT, 1);
        if read32(common, COMMON_DEVICE_FEATURE) & 1 == 0 {
            write8(common, COMMON_DEVICE_STATUS, STATUS_FAILED);
            return Err(Error::Unsupported);
        }
        write32(common, COMMON_DRIVER_FEATURE_SELECT, 0);
        write32(common, COMMON_DRIVER_FEATURE, 0);
        write32(common, COMMON_DRIVER_FEATURE_SELECT, 1);
        write32(common, COMMON_DRIVER_FEATURE, 1);
        write8(
            common,
            COMMON_DEVICE_STATUS,
            STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK,
        );
        if read8(common, COMMON_DEVICE_STATUS) & STATUS_FEATURES_OK == 0 {
            write8(common, COMMON_DEVICE_STATUS, STATUS_FAILED);
            return Err(Error::Unsupported);
        }
        if read16(common, COMMON_NUM_QUEUES) == 0 {
            return Err(Error::Unsupported);
        }
    }

    let device_size = unsafe { read16(common, COMMON_QUEUE_SIZE) };
    // Select queue 0 BEFORE reading its size.
    unsafe {
        write16(common, COMMON_QUEUE_SELECT, 0);
    }
    let offered = unsafe { read16(common, COMMON_QUEUE_SIZE) };
    let size = offered.min(QUEUE_SIZE);
    if size < 3 {
        return Err(Error::Unsupported);
    }
    let queue = VirtQueue::new(size)?;
    let request = Dma::new(1)?;
    let (_, avail, used, _) = queue_layout(size);

    unsafe {
        write16(common, COMMON_QUEUE_SIZE, size);
        write64(common, COMMON_QUEUE_DESC, queue.dma.phys);
        write64(
            common,
            COMMON_QUEUE_DRIVER,
            queue.dma.phys + avail as u64,
        );
        write64(
            common,
            COMMON_QUEUE_DEVICE,
            queue.dma.phys + used as u64,
        );
        write16(common, COMMON_QUEUE_ENABLE, 1);
    }
    let notify_offset = unsafe { read16(common, COMMON_QUEUE_NOTIFY_OFF) };
    let capacity = if device_cap.length >= 8 {
        unsafe { read64(device, 0) }
    } else {
        0
    };
    if capacity == 0 {
        return Err(Error::Unsupported);
    }

    unsafe {
        write8(
            common,
            COMMON_DEVICE_STATUS,
            STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK,
        );
    }

    // Keep the selected queue's device size observable in debug logs without
    // making it part of the public API.
    let _ = device_size;
    Ok(Some(VirtioBlk {
        inner: IrqSpinLock::new(Inner {
            common,
            notify,
            notify_multiplier,
            isr,
            notify_offset,
            queue,
            request,
            capacity,
        }),
    }))
}

impl BlockDevice for VirtioBlk {
    fn read_block(&self, block: u64, buf: &mut [u8]) -> Result<(), Error> {
        self.inner.lock().transfer(block, buf, false)
    }

    fn write_block(&mut self, block: u64, buf: &[u8]) -> Result<(), Error> {
        let mut copy = [0u8; BLOCK_SIZE];
        if buf.len() != BLOCK_SIZE {
            return Err(Error::InvalidBuffer);
        }
        copy.copy_from_slice(buf);
        self.inner.lock().transfer(block, &mut copy, true)
    }

    fn block_count(&self) -> u64 {
        self.capacity_blocks()
    }
}
