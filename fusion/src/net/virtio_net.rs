//! VirtIO 1.x modern-PCI network device with polling split virtqueues.
//!
//! Queue 0 receives and queue 1 transmits. Every queue and packet buffer is
//! backed by permanently owned frames from the kernel frame allocator. Legacy
//! I/O-port devices, indirect descriptors, MSI-X, and offload features are
//! deliberately outside this initial driver.

use super::NetError;
use crate::drivers::pci::{self, PciAddress};
use crate::memory::frame_allocator::FRAME_SIZE;
use crate::memory::{self, FRAME_ALLOCATOR};
use alloc::vec::Vec;
use core::sync::atomic::{fence, Ordering};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::time::Instant;
use smoltcp::wire::EthernetAddress;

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

const DESC_WRITE: u16 = 2;
const QUEUE_SIZE: u16 = 8;
const BUFFER_SIZE: usize = 2048;
// Modern VirtIO 1.x always includes num_buffers in the 12-byte header. Only
// the legacy interface shortens it to 10 when MRG_RXBUF is not negotiated.
const PACKET_HEADER: usize = 12;
const MAX_FRAME: usize = 1514; // Ethernet header + 1500-byte IP MTU.
const POLL_LIMIT: usize = 20_000_000;

#[derive(Clone, Copy)]
struct VirtioCapability {
    bar: u8,
    offset: u32,
    length: u32,
}

fn capability(address: PciAddress, wanted: u8) -> Result<(VirtioCapability, u8), NetError> {
    let mut next = pci::find_capability(address, VIRTIO_PCI_CAP);
    while let Some(offset) = next {
        if pci::read8(address, offset + 3) == wanted {
            let cap = VirtioCapability {
                bar: pci::read8(address, offset + 4),
                offset: pci::read32(address, offset + 8),
                length: pci::read32(address, offset + 12),
            };
            if cap.length == 0 {
                return Err(NetError::Device);
            }
            return Ok((cap, offset));
        }
        let following = pci::read8(address, offset + 1) & !3;
        next = if following == 0 || following == offset {
            None
        } else {
            Some(following)
        };
    }
    Err(NetError::Unsupported)
}

fn map_capability(address: PciAddress, cap: VirtioCapability) -> Result<u64, NetError> {
    let bar = pci::memory_bar(address, cap.bar).map_err(|_| NetError::Unsupported)?;
    Ok(memory::map_mmio(
        bar + cap.offset as u64,
        cap.length as usize,
        false,
    ))
}

// SAFETY: callers supply a mapped MMIO base and an in-range register offset.
unsafe fn read8(base: u64, offset: usize) -> u8 {
    // SAFETY: upheld by this function's caller contract.
    unsafe { core::ptr::read_volatile((base + offset as u64) as *const u8) }
}

// SAFETY: callers supply a mapped MMIO base and an aligned in-range offset.
unsafe fn read16(base: u64, offset: usize) -> u16 {
    // SAFETY: upheld by this function's caller contract.
    unsafe { core::ptr::read_volatile((base + offset as u64) as *const u16) }
}

// SAFETY: callers supply a mapped MMIO base and an aligned in-range offset.
unsafe fn read32(base: u64, offset: usize) -> u32 {
    // SAFETY: upheld by this function's caller contract.
    unsafe { core::ptr::read_volatile((base + offset as u64) as *const u32) }
}

// SAFETY: callers supply a mapped MMIO base and an aligned in-range offset.
unsafe fn write8(base: u64, offset: usize, value: u8) {
    // SAFETY: upheld by this function's caller contract.
    unsafe { core::ptr::write_volatile((base + offset as u64) as *mut u8, value) }
}

// SAFETY: callers supply a mapped MMIO base and an aligned in-range offset.
unsafe fn write16(base: u64, offset: usize, value: u16) {
    // SAFETY: upheld by this function's caller contract.
    unsafe { core::ptr::write_volatile((base + offset as u64) as *mut u16, value) }
}

// SAFETY: callers supply a mapped MMIO base and an aligned in-range offset.
unsafe fn write32(base: u64, offset: usize, value: u32) {
    // SAFETY: upheld by this function's caller contract.
    unsafe { core::ptr::write_volatile((base + offset as u64) as *mut u32, value) }
}

// SAFETY: callers supply a mapped MMIO base and an aligned in-range offset.
unsafe fn write64(base: u64, offset: usize, value: u64) {
    // SAFETY: upheld by this function's caller contract.
    unsafe { core::ptr::write_volatile((base + offset as u64) as *mut u64, value) }
}

struct Dma {
    phys: u64,
    virt: u64,
}

impl Dma {
    fn new(pages: usize) -> Result<Self, NetError> {
        let frame = FRAME_ALLOCATOR
            .lock()
            .alloc_contiguous(pages)
            .ok_or(NetError::NoMemory)?;
        let phys = frame.start_address() as u64;
        let virt = memory::phys_to_virt(phys);
        // SAFETY: this owned contiguous allocation is direct-mapped and covers
        // exactly `pages * FRAME_SIZE` writable bytes.
        unsafe { core::ptr::write_bytes(virt as *mut u8, 0, pages * FRAME_SIZE) };
        Ok(Self { phys, virt })
    }
}

fn queue_layout(size: u16) -> (usize, usize, usize, usize) {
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
    fn new(size: u16) -> Result<Self, NetError> {
        let (_, avail, used, total) = queue_layout(size);
        if total > FRAME_SIZE || size == 0 {
            return Err(NetError::Unsupported);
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

    fn descriptor(&mut self, index: u16, addr: u64, len: u32, flags: u16) {
        let base = self.dma.virt + index as u64 * 16;
        // SAFETY: queue_layout reserved one complete 16-byte descriptor per
        // index; callers use indices below the negotiated queue size.
        unsafe {
            write64(base, 0, addr);
            write32(base, 8, len);
            write16(base, 12, flags);
            write16(base, 14, 0);
        }
    }

    fn push(&mut self, head: u16) {
        let slot = self.next_avail % self.size;
        // SAFETY: the available ring has `size` entries beginning at offset 4.
        unsafe {
            write16(self.dma.virt + self.avail as u64, 0, 0);
            write16(
                self.dma.virt + self.avail as u64 + 4 + slot as u64 * 2,
                0,
                head,
            );
        }
        fence(Ordering::SeqCst);
        // SAFETY: the available index is the u16 at ring offset 2.
        unsafe {
            write16(
                self.dma.virt + self.avail as u64,
                2,
                self.next_avail.wrapping_add(1),
            );
        }
        self.next_avail = self.next_avail.wrapping_add(1);
    }

    fn used_index(&self) -> u16 {
        // SAFETY: the device writes only the used index within our DMA page.
        unsafe { read16(self.dma.virt + self.used as u64, 2) }
    }

    fn used_element(&self, index: u16) -> (u32, u32) {
        let slot = index % self.size;
        let base = self.dma.virt + self.used as u64 + 4 + slot as u64 * 8;
        fence(Ordering::SeqCst);
        // SAFETY: a published used index makes this complete used element
        // visible; the element remains owned by the driver until requeued.
        unsafe {
            (
                core::ptr::read_volatile(base as *const u32),
                read32(base, 4),
            )
        }
    }
}

pub struct VirtioNet {
    common: u64,
    notify: u64,
    notify_multiplier: u32,
    isr: u64,
    rx_notify: u16,
    tx_notify: u16,
    rx: VirtQueue,
    tx: VirtQueue,
    rx_buffers: Dma,
    tx_buffers: Dma,
    tx_head: u16,
    mac: EthernetAddress,
    rx_packets: u64,
    tx_packets: u64,
    fault: Option<NetError>,
}

impl VirtioNet {
    pub fn mac(&self) -> EthernetAddress {
        self.mac
    }

    pub fn take_fault(&mut self) -> Option<NetError> {
        self.fault.take()
    }

    pub fn packet_counts(&self) -> (u64, u64) {
        (self.rx_packets, self.tx_packets)
    }

    fn notify(&self, queue: u16) {
        let offset = if queue == 0 {
            self.rx_notify
        } else {
            self.tx_notify
        };
        // SAFETY: both notify offsets and the multiplier were read from this
        // device's validated modern PCI capabilities.
        unsafe {
            write16(
                self.notify + offset as u64 * self.notify_multiplier as u64,
                0,
                queue,
            );
        }
    }

    fn refill_rx(&mut self, index: u16) {
        let offset = index as u64 * BUFFER_SIZE as u64;
        self.rx.descriptor(
            index,
            self.rx_buffers.phys + offset,
            BUFFER_SIZE as u32,
            DESC_WRITE,
        );
        self.rx.push(index);
    }

    fn receive_frame(&mut self) -> Result<Option<Vec<u8>>, NetError> {
        if self.rx.used_index() == self.rx.last_used {
            return Ok(None);
        }
        let used = self.rx.last_used;
        let (id, len) = self.rx.used_element(used);
        self.rx.last_used = self.rx.last_used.wrapping_add(1);
        if self.isr != 0 {
            // SAFETY: reading this mapped ISR register acknowledges the event.
            let _ = unsafe { read8(self.isr, 0) };
        }
        if id >= self.rx.size as u32 || (len as usize) < PACKET_HEADER {
            return Err(NetError::Device);
        }
        let index = id as u16;
        let frame_len = (len as usize) - PACKET_HEADER;
        if frame_len > BUFFER_SIZE - PACKET_HEADER {
            return Err(NetError::Device);
        }
        let source =
            self.rx_buffers.virt + index as u64 * BUFFER_SIZE as u64 + PACKET_HEADER as u64;
        // SAFETY: the completed device-writable descriptor covers the packet
        // header plus `frame_len` bytes in this uniquely owned RX slot.
        let frame = unsafe { core::slice::from_raw_parts(source as *const u8, frame_len) };
        let packet = Vec::from(frame);
        self.rx_packets = self.rx_packets.saturating_add(1);
        fence(Ordering::SeqCst);
        self.refill_rx(index);
        Ok(Some(packet))
    }

    fn transmit_frame(&mut self, frame: &[u8]) -> Result<(), NetError> {
        if frame.len() > MAX_FRAME {
            return Err(NetError::InvalidBuffer);
        }
        let index = self.tx_head % self.tx.size;
        let offset = index as u64 * BUFFER_SIZE as u64;
        let destination = self.tx_buffers.virt + offset;
        // SAFETY: synchronous TX completion below gives this CPU exclusive use
        // of the slot. NetTxToken already wrote the frame after this header.
        unsafe { core::ptr::write_bytes(destination as *mut u8, 0, PACKET_HEADER) };
        fence(Ordering::SeqCst);
        self.tx.descriptor(
            index,
            self.tx_buffers.phys + offset,
            (PACKET_HEADER + frame.len()) as u32,
            0,
        );
        self.tx.push(index);
        self.notify(1);
        for _ in 0..POLL_LIMIT {
            if self.tx.used_index() != self.tx.last_used {
                self.tx.last_used = self.tx.last_used.wrapping_add(1);
                fence(Ordering::SeqCst);
                if self.isr != 0 {
                    // SAFETY: reading ISR acknowledges the TX completion.
                    let _ = unsafe { read8(self.isr, 0) };
                }
                self.tx_head = self.tx_head.wrapping_add(1);
                self.tx_packets = self.tx_packets.saturating_add(1);
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(NetError::Timeout)
    }
}

pub fn probe() -> Result<Option<VirtioNet>, NetError> {
    let Some(address) = pci::find_virtio_net() else {
        return Ok(None);
    };
    pci::enable_memory_and_bus_master(address);
    let (common_cap, _) = capability(address, CAP_COMMON)?;
    let (notify_cap, notify_cap_offset) = capability(address, CAP_NOTIFY)?;
    let (device_cap, _) = capability(address, CAP_DEVICE)?;
    let common = map_capability(address, common_cap)?;
    let notify = map_capability(address, notify_cap)?;
    let device = map_capability(address, device_cap)?;
    let isr = match capability(address, CAP_ISR) {
        Ok((cap, _)) => map_capability(address, cap)?,
        Err(NetError::Unsupported) => 0,
        Err(error) => return Err(error),
    };
    let notify_multiplier = pci::read32(address, notify_cap_offset + 16);

    // Negotiate VERSION_1 plus the offered MAC feature. All packet checksums
    // and segmentation remain smoltcp's software responsibility.
    // SAFETY: `common` maps this device's complete common configuration area.
    unsafe {
        write8(common, COMMON_DEVICE_STATUS, 0);
        write8(common, COMMON_DEVICE_STATUS, STATUS_ACKNOWLEDGE);
        write8(
            common,
            COMMON_DEVICE_STATUS,
            STATUS_ACKNOWLEDGE | STATUS_DRIVER,
        );
        write32(common, COMMON_DEVICE_FEATURE_SELECT, 1);
        if read32(common, COMMON_DEVICE_FEATURE) & 1 == 0 {
            write8(common, COMMON_DEVICE_STATUS, STATUS_FAILED);
            return Err(NetError::Unsupported);
        }
        write32(common, COMMON_DEVICE_FEATURE_SELECT, 0);
        let device_low = read32(common, COMMON_DEVICE_FEATURE);
        write32(common, COMMON_DRIVER_FEATURE_SELECT, 0);
        write32(common, COMMON_DRIVER_FEATURE, device_low & (1 << 5));
        write32(common, COMMON_DRIVER_FEATURE_SELECT, 1);
        write32(common, COMMON_DRIVER_FEATURE, 1);
        write8(
            common,
            COMMON_DEVICE_STATUS,
            STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK,
        );
        if read8(common, COMMON_DEVICE_STATUS) & STATUS_FEATURES_OK == 0 {
            write8(common, COMMON_DEVICE_STATUS, STATUS_FAILED);
            return Err(NetError::Unsupported);
        }
        if read16(common, COMMON_NUM_QUEUES) < 2 {
            return Err(NetError::Unsupported);
        }
    }

    let mut queues = [None, None];
    let mut sizes = [0u16; 2];
    let mut notify_offsets = [0u16; 2];
    for queue_index in 0..2u16 {
        // SAFETY: selecting and configuring an advertised queue is valid while
        // DRIVER_OK is clear; all writes target the common configuration area.
        unsafe { write16(common, COMMON_QUEUE_SELECT, queue_index) };
        // SAFETY: the selected queue's size register is in the mapped area.
        let offered = unsafe { read16(common, COMMON_QUEUE_SIZE) };
        let size = offered.min(QUEUE_SIZE);
        if size < 2 || !size.is_power_of_two() {
            return Err(NetError::Unsupported);
        }
        let queue = VirtQueue::new(size)?;
        let (_, avail, used, _) = queue_layout(size);
        // SAFETY: queue DMA addresses refer to live contiguous allocations;
        // ring offsets were computed from the negotiated queue size.
        unsafe {
            write16(common, COMMON_QUEUE_SIZE, size);
            write64(common, COMMON_QUEUE_DESC, queue.dma.phys);
            write64(common, COMMON_QUEUE_DRIVER, queue.dma.phys + avail as u64);
            write64(common, COMMON_QUEUE_DEVICE, queue.dma.phys + used as u64);
            write16(common, COMMON_QUEUE_ENABLE, 1);
        }
        // SAFETY: notify-off is valid after selecting the enabled queue.
        notify_offsets[queue_index as usize] = unsafe { read16(common, COMMON_QUEUE_NOTIFY_OFF) };
        sizes[queue_index as usize] = size;
        queues[queue_index as usize] = Some(queue);
    }
    let rx = queues[0].take().ok_or(NetError::Device)?;
    let tx = queues[1].take().ok_or(NetError::Device)?;
    if device_cap.length < 6 {
        return Err(NetError::Unsupported);
    }
    let mut mac = [0u8; 6];
    for (index, byte) in mac.iter_mut().enumerate() {
        // SAFETY: the network device configuration capability exposes six MAC
        // bytes at offset zero and its length was checked above.
        *byte = unsafe { read8(device, index) };
    }

    let rx_buffers = Dma::new((QUEUE_SIZE as usize * BUFFER_SIZE).div_ceil(FRAME_SIZE))?;
    let tx_buffers = Dma::new((QUEUE_SIZE as usize * BUFFER_SIZE).div_ceil(FRAME_SIZE))?;
    let mut net = VirtioNet {
        common,
        notify,
        notify_multiplier,
        isr,
        rx_notify: notify_offsets[0],
        tx_notify: notify_offsets[1],
        rx,
        tx,
        rx_buffers,
        tx_buffers,
        tx_head: 0,
        mac: EthernetAddress(mac),
        rx_packets: 0,
        tx_packets: 0,
        fault: None,
    };
    for index in 0..sizes[0] {
        net.refill_rx(index);
    }
    // SAFETY: features and both queues are fully configured, so the device may
    // now process live DMA buffers. RX is notified only after DRIVER_OK.
    unsafe {
        write8(
            common,
            COMMON_DEVICE_STATUS,
            STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK,
        );
    }
    net.notify(0);
    Ok(Some(net))
}

pub struct NetRxToken {
    packet: Vec<u8>,
}

impl RxToken for NetRxToken {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        f(&self.packet)
    }
}

pub struct NetTxToken<'a> {
    device: &'a mut VirtioNet,
}

impl TxToken for NetTxToken<'_> {
    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        if len > MAX_FRAME {
            self.device.fault = Some(NetError::InvalidBuffer);
            let mut discarded = alloc::vec![0u8; len];
            return f(&mut discarded);
        }
        let offset = (self.device.tx_head % self.device.tx.size) as u64 * BUFFER_SIZE as u64;
        let start = self.device.tx_buffers.virt + offset + PACKET_HEADER as u64;
        // SAFETY: the selected synchronous TX slot is not device-owned until
        // transmit_frame publishes it, and `len <= MAX_FRAME` fits its buffer.
        let buffer = unsafe { core::slice::from_raw_parts_mut(start as *mut u8, len) };
        let result = f(buffer);
        if let Err(error) = self.device.transmit_frame(buffer) {
            self.device.fault = Some(error);
        }
        result
    }
}

impl Device for VirtioNet {
    type RxToken<'a> = NetRxToken;
    type TxToken<'a> = NetTxToken<'a>;

    fn receive(&mut self, _timestamp: Instant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        match self.receive_frame() {
            Ok(Some(packet)) => Some((NetRxToken { packet }, NetTxToken { device: self })),
            Ok(None) => None,
            Err(error) => {
                self.fault = Some(error);
                None
            }
        }
    }

    fn transmit(&mut self, _timestamp: Instant) -> Option<Self::TxToken<'_>> {
        Some(NetTxToken { device: self })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ethernet;
        capabilities.max_transmission_unit = MAX_FRAME;
        capabilities.max_burst_size = Some(1);
        capabilities
    }
}
