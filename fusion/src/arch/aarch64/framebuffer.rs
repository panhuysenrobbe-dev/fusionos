//! AArch64 `simple-framebuffer` discovery hand-off and basic XRGB8888 drawing.
//!
//! The DTB supplies the physical geometry. Paging maps the extent into the
//! higher half as Device-nGnRnE. On QEMU `virt`, the same geometry is written to
//! `etc/ramfb` through fw_cfg DMA so the emulated display scans out these exact
//! pixels. No physical-board support is inferred from this QEMU-only path.

use super::dtb::{FramebufferFormat, SimpleFramebuffer};
use super::paging;
use core::sync::atomic::{compiler_fence, fence, Ordering};

const FW_CFG_PHYSICAL_BASE: u64 = 0x0902_0000;
const FW_CFG_DMA_OFFSET: u64 = 0x10;
const FW_CFG_FILE_DIRECTORY: u16 = 0x19;
const DMA_ERROR: u32 = 0x01;
const DMA_READ: u32 = 0x02;
const DMA_SELECT: u32 = 0x08;
const DMA_WRITE: u32 = 0x10;
const DMA_SPIN_LIMIT: usize = 1_000_000;

/// DRM_FORMAT_XRGB8888: fourcc_code('X', 'R', '2', '4').
const FOURCC_XRGB8888: u32 =
    (b'X' as u32) | ((b'R' as u32) << 8) | ((b'2' as u32) << 16) | ((b'4' as u32) << 24);

/// The final screen remains this neutral dark gray after the pixel test.
pub const DARK_GRAY: u32 = 0x0020_2020;

#[repr(C)]
struct DmaAccess {
    control: u32,
    length: u32,
    address: u64,
}

#[repr(C)]
struct FwCfgFile {
    size: u32,
    select: u16,
    reserved: u16,
    name: [u8; 56],
}

#[repr(C, packed)]
struct RamfbConfig {
    address: u64,
    fourcc: u32,
    flags: u32,
    width: u32,
    height: u32,
    stride: u32,
}

// Early boot is single-core and these synchronous operations are non-reentrant.
// Compile-time zero initialization keeps the scratch objects in BSS. Runtime
// aggregate initialization can otherwise make LLVM use Advanced SIMD registers
// before this kernel has enabled Advanced SIMD/FP at EL1.
static mut DMA_ACCESS: DmaAccess = DmaAccess { control: 0, length: 0, address: 0 };
static mut FW_CFG_FILE: FwCfgFile =
    FwCfgFile { size: 0, select: 0, reserved: 0, name: [0; 56] };
static mut RAMFB_CONFIG: RamfbConfig =
    RamfbConfig { address: 0, fourcc: 0, flags: 0, width: 0, height: 0, stride: 0 };

/// An exclusive higher-half framebuffer mapping.
pub struct Framebuffer {
    pub physical: u64,
    pub virtual_address: u64,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
}

impl Framebuffer {
    /// Draw one little-endian XRGB8888 pixel at a bounds-checked coordinate.
    pub fn put_pixel(&mut self, x: u32, y: u32, color: u32) {
        assert!(x < self.width && y < self.height, "ARM64 pixel outside framebuffer");
        let offset = y as u64 * self.stride as u64 + x as u64 * 4;
        assert!(offset + 4 <= self.size, "ARM64 pixel exceeds reserved extent");
        // SAFETY: offset is inside the exclusively owned, mapped framebuffer;
        // volatile access is required for display-visible device memory.
        unsafe {
            ((self.virtual_address + offset) as *mut u32).write_volatile(color);
        }
    }

    /// Read a real mapped pixel back, returning None outside the panel.
    pub fn read_pixel(&self, x: u32, y: u32) -> Option<u32> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let offset = y as u64 * self.stride as u64 + x as u64 * 4;
        if offset + 4 > self.size {
            return None;
        }
        // SAFETY: the same mapped-extent argument as put_pixel.
        Some(unsafe { ((self.virtual_address + offset) as *const u32).read_volatile() })
    }

    /// Fill every visible pixel while honoring the DTB's byte stride.
    pub fn clear(&mut self, color: u32) {
        for y in 0..self.height {
            for x in 0..self.width {
                self.put_pixel(x, y, color);
            }
        }
    }

    /// Prove both a distinct pixel write and the final uniform background.
    pub fn verify_dark_gray(&mut self) {
        let probes = [
            (0, 0),
            (self.width - 1, 0),
            (0, self.height - 1),
            (self.width - 1, self.height - 1),
            (self.width / 2, self.height / 2),
        ];
        for &(x, y) in &probes {
            assert_eq!(self.read_pixel(x, y), Some(DARK_GRAY), "dark-gray fill mismatch");
        }

        // A second color proves this is a writable mapping rather than a lucky
        // read of zero-filled RAM. Restore the pixel so the final screen is solid.
        self.put_pixel(0, 0, 0x00A0_4020);
        assert_eq!(self.read_pixel(0, 0), Some(0x00A0_4020), "pixel readback mismatch");
        self.put_pixel(0, 0, DARK_GRAY);
        for &(x, y) in &probes {
            assert_eq!(self.read_pixel(x, y), Some(DARK_GRAY), "final screen is not uniform");
        }
    }
}

/// Map and configure the DTB framebuffer, then leave a verified dark-gray screen.
pub fn init(info: &SimpleFramebuffer) -> Framebuffer {
    assert_eq!(info.format, FramebufferFormat::X8R8G8B8);
    let virtual_address = paging::map_device_range(info.address, info.size);
    // fw_cfg is a separate device page and has no Normal direct-map alias.
    let fw_cfg = paging::map_device_range(FW_CFG_PHYSICAL_BASE, 4096);
    configure_ramfb(fw_cfg, info);

    let mut framebuffer = Framebuffer {
        physical: info.address,
        virtual_address,
        size: info.size,
        width: info.width,
        height: info.height,
        stride: info.stride,
    };
    framebuffer.clear(DARK_GRAY);
    framebuffer.verify_dark_gray();
    framebuffer
}

/// Find `etc/ramfb` dynamically; fw_cfg selector values are not a stable ABI.
fn configure_ramfb(fw_cfg_virtual: u64, info: &SimpleFramebuffer) {
    assert_eq!(core::mem::size_of::<DmaAccess>(), 16);
    assert_eq!(core::mem::size_of::<FwCfgFile>(), 64);
    assert_eq!(core::mem::size_of::<RamfbConfig>(), 28);
    let dma_register = fw_cfg_virtual + FW_CFG_DMA_OFFSET;

    let mut count = 0u32;
    // SAFETY: count remains alive and immovable until the synchronous DMA ends.
    unsafe {
        dma_transfer(
            dma_register,
            ((FW_CFG_FILE_DIRECTORY as u32) << 16) | DMA_SELECT | DMA_READ,
            &mut count,
        );
    }
    let count = u32::from_be(count);
    assert!(count <= 4096, "implausible fw_cfg file count: {}", count);

    let mut selector = None;
    // SAFETY: early boot is single-core and non-reentrant. The static entry is
    // exclusively borrowed here and every synchronous DMA finishes before its
    // fields are inspected or the next transfer reuses it.
    let entry = unsafe { &mut *core::ptr::addr_of_mut!(FW_CFG_FILE) };
    for _ in 0..count {
        // Entries follow the already-selected file directory in fw_cfg's order.
        unsafe { dma_transfer(dma_register, DMA_READ, entry) };
        const RAMFB_NAME: &[u8] = b"etc/ramfb\0";
        if entry.name.starts_with(RAMFB_NAME) {
            selector = Some(u16::from_be(entry.select));
            break;
        }
    }
    let selector = selector.expect("QEMU ramfb device did not publish etc/ramfb");

    // SAFETY: the same single-core argument gives exclusive access to this
    // static. Scalar stores avoid another SIMD-emitting aggregate initializer.
    let config = unsafe { &mut *core::ptr::addr_of_mut!(RAMFB_CONFIG) };
    config.address = info.address.to_be();
    config.fourcc = FOURCC_XRGB8888.to_be();
    config.flags = 0u32.to_be();
    config.width = info.width.to_be();
    config.height = info.height.to_be();
    config.stride = info.stride.to_be();
    // The config is exactly the packed 28-byte RAMFBCfg expected by QEMU.
    // SELECT chooses the discovered etc/ramfb entry and WRITE installs it.
    unsafe {
        dma_transfer(
            dma_register,
            ((selector as u32) << 16) | DMA_SELECT | DMA_WRITE,
            config,
        );
    }
}

/// Perform one bounded fw_cfg DMA transfer using normal RAM for the descriptor
/// and payload, and the mapped MMIO register only for the doorbell.
unsafe fn dma_transfer<T>(dma_register: u64, control: u32, buffer: *mut T) {
    // SAFETY: callers are early-boot, single-core, synchronous and non-reentrant.
    // Keep the descriptor static and initialize its fields individually so no
    // runtime aggregate store can emit pre-enablement Advanced SIMD accesses.
    let access = unsafe { &mut *core::ptr::addr_of_mut!(DMA_ACCESS) };
    access.control = control.to_be();
    access.length = (core::mem::size_of::<T>() as u32).to_be();
    access.address = paging::virt_to_phys(buffer as u64).to_be();
    let access_physical = paging::virt_to_phys(core::ptr::addr_of!(*access) as u64);
    fence(Ordering::Release);
    // SAFETY: caller guarantees dma_register is the mapped fw_cfg DMA doorbell.
    // The descriptor and payload remain alive until completion below.
    unsafe {
        (dma_register as *mut u64).write_volatile(access_physical.to_be());
    }

    let mut completed = false;
    for _ in 0..DMA_SPIN_LIMIT {
        // SAFETY: access.control is naturally aligned and QEMU updates it while
        // this synchronous operation is outstanding.
        let status = u32::from_be(unsafe {
            core::ptr::addr_of!(access.control).read_volatile()
        });
        assert_eq!(status & DMA_ERROR, 0, "fw_cfg DMA transfer failed");
        if status & (DMA_READ | DMA_WRITE) == 0 {
            completed = true;
            break;
        }
        core::hint::spin_loop();
    }
    assert!(completed, "fw_cfg DMA transfer timed out");
    fence(Ordering::Acquire);
    compiler_fence(Ordering::SeqCst);
}
