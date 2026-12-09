//! Early AArch64 physical-memory setup.
//!
//! The portable bitmap allocator consumes the validated DTB memory map. P2
//! uses a static bitmap while the MMU is off; P3 keeps the same allocator when
//! constructing translation tables. Early boot is single-core with interrupts
//! masked, so no scheduler or IRQ-safe locking is introduced here.

use super::dtb::{BootMemory, MAX_RESERVED_RANGES};
use super::paging;
use crate::frame_allocator::{BitmapFrameAllocator, Frame, FRAME_SIZE};

/// The static early bitmap covers absolute physical addresses below 2 GiB.
/// This is an address ceiling, not a RAM-size assumption: QEMU `virt` starts
/// its default 128 MiB RAM at 1 GiB, ending at 0x4800_0000. Larger machines
/// must move to a dynamically placed bitmap rather than being truncated.
const MAX_MANAGED_PHYSICAL_ADDRESS: u64 = 2 * 1024 * 1024 * 1024;
const MAX_MANAGED_FRAMES: usize = (MAX_MANAGED_PHYSICAL_ADDRESS as usize) / FRAME_SIZE;
const BITMAP_WORDS: usize = MAX_MANAGED_FRAMES.div_ceil(64);

static mut FRAME_BITMAP: [u64; BITMAP_WORDS] = [0; BITMAP_WORDS];
static mut FRAME_ALLOCATOR: BitmapFrameAllocator = BitmapFrameAllocator::uninit();

extern "C" {
    static __kernel_start: u8;
    static __kernel_end: u8;
}

/// Observable allocator facts used by the UART test gate.
pub struct MemorySummary {
    pub frame_count: usize,
    pub free_frames: usize,
    pub reserved_count: usize,
    pub probe_frame: u64,
}

/// Initialize the bitmap from DTB RAM and reserve all firmware/kernel memory.
/// The probe proves both allocation accounting and that the returned frame is
/// wholly inside RAM but outside every reserved range. It is freed afterward.
pub fn init(boot: &BootMemory) -> MemorySummary {
    let max_end = boot
        .memory
        .as_slice()
        .iter()
        .map(|range| range.end)
        .max()
        .expect("validated DTB contained no RAM");
    assert!(max_end > 0, "ARM64 DTB RAM has an empty physical extent");
    assert!(
        max_end <= MAX_MANAGED_PHYSICAL_ADDRESS,
        "ARM64 RAM exceeds the early 2 GiB physical-address limit: {:#x}",
        max_end
    );
    let frame_count = max_end.div_ceil(FRAME_SIZE as u64) as usize;
    assert!(frame_count > 0, "ARM64 frame count is zero");

    let kernel_start = paging::virt_to_phys(core::ptr::addr_of!(__kernel_start) as u64);
    let kernel_end = paging::virt_to_phys(core::ptr::addr_of!(__kernel_end) as u64);
    assert!(kernel_end > kernel_start, "ARM64 linker kernel range is invalid");

    // The linker range includes BSS, the boot stack, the early bitmap, and the
    // allocator state. Firmware ranges follow it in one fixed-capacity list.
    let mut reserved = [(0u64, 0u64); MAX_RESERVED_RANGES + 1];
    reserved[0] = (kernel_start, kernel_end);
    for (index, range) in boot.reserved.as_slice().iter().enumerate() {
        reserved[index + 1] = (range.start, range.end);
    }
    let reserved_count = boot.reserved.len() + 1;

    let allocator = allocator();
    let bitmap = core::ptr::addr_of_mut!(FRAME_BITMAP) as *mut u64;
    // SAFETY: early boot exclusively owns FRAME_BITMAP and FRAME_ALLOCATOR.
    // The static bitmap covers frame_count and remains inside reserved BSS for
    // the allocator's entire lifetime. DTB ranges are validated physical ranges.
    unsafe {
        allocator.init(
            bitmap,
            frame_count,
            boot.memory.available_ranges(),
            &reserved[..reserved_count],
        );
    }

    let free_before = allocator.free_frames();
    assert!(free_before > 0, "ARM64 DTB reservations consumed all RAM");
    let probe = allocator.alloc_frame().expect("ARM64 frame allocation probe failed");
    let probe_address = probe.start_address() as u64;
    let probe_end = probe_address + FRAME_SIZE as u64;
    assert_eq!(allocator.free_frames(), free_before - 1);
    assert!(
        boot.memory.as_slice().iter().any(|range| {
            probe_address >= range.start && probe_end <= range.end
        }),
        "ARM64 allocated a frame outside DTB RAM: {:#x}",
        probe_address
    );
    for &(start, end) in &reserved[..reserved_count] {
        assert!(
            probe_end <= start || probe_address >= end,
            "ARM64 allocated reserved frame {:#x} inside {:#x}..{:#x}",
            probe_address,
            start,
            end
        );
    }
    allocator.dealloc_frame(probe);
    assert_eq!(allocator.free_frames(), free_before);

    MemorySummary {
        frame_count,
        free_frames: free_before,
        reserved_count,
        probe_frame: probe_address,
    }
}

/// Allocate one early physical frame for paging or other boot structures.
/// P2/P3 call this only on the boot CPU before concurrent allocation exists.
pub fn allocate_frame() -> Option<Frame> {
    allocator().alloc_frame()
}

/// Return an early physical frame to the bitmap.
pub fn deallocate_frame(frame: Frame) {
    allocator().dealloc_frame(frame);
}

fn allocator() -> &'static mut BitmapFrameAllocator {
    // SAFETY: P2/P3 early boot has one CPU, masked interrupts, and no scheduler.
    // Every call is serialized by the boot path. A later SMP/task phase must
    // replace this with the normal lock-protected global allocator policy.
    unsafe { &mut *core::ptr::addr_of_mut!(FRAME_ALLOCATOR) }
}
