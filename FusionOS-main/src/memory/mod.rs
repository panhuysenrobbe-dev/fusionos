//! Memory management: physical frames, virtual memory (paging), kernel heap.
//!
//! Address-space layout after `init()` (Part 4.3: the kernel now RUNS in the
//! higher half; the Part 1 identity map is gone):
//!
//! ```text
//! 0x0000_0000_0000_0000  +-----------------------------+
//!                        | (unmapped — user space later) |  PML4 slots 0..255
//! 0xFFFF_8000_0000_0000  +-----------------------------+
//!                        | direct map of ALL physical    |  PML4 slot 256
//!                        | memory, 2 MiB huge pages;      |  PHYS_OFFSET
//!                        | the kernel image lives here   |
//! 0xFFFF_9000_0000_0000  | kernel heap (grows on demand) |  PML4 slot 288
//! 0xFFFF_9200_0000_0000  | MMIO window (APIC, fb, ...)   |  PML4 slot 290
//!                        +-----------------------------+
//! ```

pub mod frame_allocator;
pub mod heap;

use crate::arch::x86_64::io::{rdmsr, wrmsr};
use crate::multiboot::{MemoryRegionKind, MultibootInfo};
use crate::spinlock::SpinLock;
use frame_allocator::{BitmapFrameAllocator, FRAME_SIZE};
use crate::arch::x86_64::paging::{Mapper, PageFlags, PageTable, PhysAddr, VirtAddr};

/// The one and only physical frame allocator.
pub static FRAME_ALLOCATOR: SpinLock<BitmapFrameAllocator> =
    SpinLock::new(BitmapFrameAllocator::uninit());

/// Virtual base of the direct map of all physical memory (PML4 slot 256).
pub const PHYS_OFFSET: u64 = 0xFFFF_8000_0000_0000;
const DIRECT_MAP_P4_INDEX: usize = 256;

/// Virtual base of the MMIO window (PML4 slot 290): LAPIC, IOAPIC,
/// framebuffer and future device mappings, one page at a time, bump-allocated.
pub const MMIO_WINDOW_BASE: u64 = 0xFFFF_9200_0000_0000;
static MMIO_CURSOR: SpinLock<u64> = SpinLock::new(MMIO_WINDOW_BASE);

const EFER_MSR: u32 = 0xC000_0080;
const EFER_NXE: u64 = 1 << 11;

/// Physical -> virtual via the direct map.
pub fn phys_to_virt(phys: u64) -> u64 {
    debug_assert!(phys < (1 << 52), "phys_to_virt: not a physical address: {:#x}", phys);
    PHYS_OFFSET + phys
}

/// Current number of free frames (5.6.5 test hook: reaping assertions
/// compare this across a task's lifetime).
pub fn free_frame_count() -> usize {
    FRAME_ALLOCATOR.lock().free_frames()
}

/// Virtual -> physical for direct-map addresses only.
pub fn direct_virt_to_phys(virt: u64) -> u64 {
    debug_assert!(virt >= PHYS_OFFSET, "not a direct-map address: {:#x}", virt);
    virt - PHYS_OFFSET
}

pub const fn align_up(addr: usize, align: usize) -> usize {
    (addr + align - 1) & !(align - 1)
}
pub const fn align_up_u64(addr: u64, align: u64) -> u64 {
    (addr + align - 1) & !(align - 1)
}

/// Convert Multiboot's typed map into the allocator's neutral available-range
/// input. Non-available kinds never reach the portable bitmap implementation.
fn available_regions(mbi: &MultibootInfo) -> impl Iterator<Item = (u64, u64)> + '_ {
    mbi.memory_regions()
        .filter(|region| region.kind == MemoryRegionKind::Available)
        .map(|region| (region.start, region.end))
}

/// Phase 1 covers the first 256 MiB: enough for boot-time allocations, and
/// always inside the bootstrap's 1 GiB direct-map alias.
const BOOTSTRAP_FRAME_COUNT: usize = 256 * 1024 * 1024 / FRAME_SIZE; // 65536
static mut BOOTSTRAP_BITMAP: [u64; BOOTSTRAP_FRAME_COUNT / 64] = [0; BOOTSTRAP_FRAME_COUNT / 64];

/// Facts about the memory setup, handed to the self-test harness.
pub struct MemorySummary {
    pub frame_count: usize,
    pub bitmap_phys: u64,
    pub p4_phys: u64,
    pub free_after_init: usize,
    pub reserved: [(u64, u64); 5],
}

/// Enable EFER.NXE. Ordering constraint: NXE must be set before ANY page
/// table entry carries the NX bit, or the CPU raises #PF with RSVD set.
/// Our bootstrap tables never used NX, so enabling it here — before the
/// final tables (which carry NO_EXECUTE on data mappings) are built and
/// loaded — satisfies the constraint.
fn enable_nxe() {
    // SAFETY: EFER exists on every x86_64 CPU; setting NXE is required
    // before using the NX bit, which is what we're about to do.
    unsafe {
        wrmsr(EFER_MSR, rdmsr(EFER_MSR) | EFER_NXE);
    }
}

pub fn nxe_enabled() -> bool {
    // SAFETY: reading EFER has no side effects.
    unsafe { rdmsr(EFER_MSR) & EFER_NXE != 0 }
}

/// Initialize physical and virtual memory. Order matters:
///
///   1. EFER.NXE on (before any NX PTE exists).
///   2. Phase-1 allocator (static bitmap, first 256 MiB).
///   3. Allocate the real bitmap as contiguous frames from phase 1.
///   4. Build the definitive address space: direct map only, NO identity.
///   5. CR3 switch — seamless: we execute from the higher half, which is
///      inside the direct map in both the old and new hierarchies.
///   6. Phase-2 allocator over all RAM, bitmap reached via the direct map.
pub fn init(mbi: &MultibootInfo, kernel_end: u64) -> MemorySummary {
    enable_nxe();

    let mut max_end = 0u64;
    for region in mbi.memory_regions() {
        if region.kind == MemoryRegionKind::Available {
            max_end = max_end.max(region.end);
        }
    }
    assert!(max_end > 0, "no available RAM in the multiboot2 memory map");
    let frame_count = (align_up_u64(max_end, FRAME_SIZE as u64) / FRAME_SIZE as u64) as usize;

    // ---- phase 1 ----
    let kernel_range = mbi
        .kernel_physical_range()
        .unwrap_or((0x10_0000, kernel_end - PHYS_OFFSET));
    let early_reserved: [(u64, u64); 3] = [
        (0, 0x10_0000),                                              // legacy BIOS area
        kernel_range,                                                // kernel image (incl. bootstrap tables + stack)
        (mbi.base() as u64, (mbi.base() + mbi.total_size()) as u64), // multiboot2 info
    ];
    {
        let mut alloc = FRAME_ALLOCATOR.lock();
        let bitmap = core::ptr::addr_of_mut!(BOOTSTRAP_BITMAP) as *mut u64;
        // SAFETY: BOOTSTRAP_BITMAP is only touched through this allocator,
        // which lives behind the FRAME_ALLOCATOR spinlock we just took.
        unsafe {
            alloc.init_bootstrap(
                bitmap,
                BOOTSTRAP_FRAME_COUNT,
                available_regions(mbi),
                &early_reserved,
            )
        };
    }

    // ---- the real bitmap, placed in known-available RAM by the allocator ----
    let bitmap_size = align_up(frame_count / 8, FRAME_SIZE);
    let bitmap_frame = FRAME_ALLOCATOR
        .lock()
        .alloc_contiguous(bitmap_size / FRAME_SIZE)
        .expect("no contiguous run of frames for the frame bitmap");
    let bitmap_phys = bitmap_frame.start_address() as u64;

    // ---- definitive address space + CR3 switch (identity map DROPPED) ----
    let (p4_phys, pt_run_base, pt_run_size) =
        build_kernel_address_space(&mut FRAME_ALLOCATOR.lock(), max_end);

    // SAFETY: the new hierarchy keeps the direct map (slot 256) — which the
    // currently executing higher-half code and its stack live inside — and
    // drops only the low identity alias, which nothing executes from anymore.
    unsafe { crate::arch::switch_address_space(p4_phys) };

    // ---- phase 2 ----
    let reserved: [(u64, u64); 5] = [
        (0, 0x10_0000),                                             // legacy BIOS area
        kernel_range,                                               // kernel image (both link ranges, normalized)
        (mbi.base() as u64, (mbi.base() + mbi.total_size()) as u64), // multiboot2 info
        (bitmap_phys, bitmap_phys + bitmap_size as u64),            // the bitmap itself
        (pt_run_base, pt_run_base + pt_run_size),                   // active page tables (PML4+PDPT+PDs)
    ];
    // SAFETY: bitmap_phys was just allocated and reserved for exactly this
    // purpose; the direct map is active (we just switched CR3).
    unsafe {
        FRAME_ALLOCATOR.lock().init(
            phys_to_virt(bitmap_phys) as *mut u64,
            frame_count,
            available_regions(mbi),
            &reserved,
        );
    }

    let free_after_init = FRAME_ALLOCATOR.lock().free_frames();
    MemorySummary { frame_count, bitmap_phys, p4_phys, free_after_init, reserved }
}

/// Build the definitive kernel address space. PML4 slot 256 gets the direct
/// map of all RAM; slot 0 (identity) is NOT populated — the kernel executes
/// from the higher half, so the low alias is dead weight and a source of
/// "forgot to convert phys->virt" bugs. Tearing it down here turns those
/// bugs into immediate, debuggable page faults.
///
/// The direct map uses 2 MiB pages, NOT 1 GiB: CPUID.80000001:EDX[26]
/// (pdpe1gb) is absent on QEMU's default qemu64 CPU and on plenty of real
/// hardware, where a PS=1 PDPT entry is a reserved-bit fault waiting to
/// happen. 2 MiB pages (PS=1 in PD entries) are part of baseline long mode.
///
/// All page-table frames are allocated as one contiguous run
/// [ PML4 | PDPT | PD per GiB ] so the caller can reserve them with a single
/// (base, end) range.
///
/// Direct-map pages are executable (no NX): the kernel image itself is
/// reached through the direct map (its VMA = PHYS_OFFSET + LMA), so NX on
/// these entries would fault the kernel's own text. Fine-grained W^X with a
/// dedicated kernel-text mapping is deferred (Part 5 candidate).
///
/// Returns (pml4 phys, table-run base, table-run size in bytes).
fn build_kernel_address_space(
    allocator: &mut BitmapFrameAllocator,
    max_phys: u64,
) -> (u64, u64, u64) {
    let gib = align_up_u64(max_phys, 1 << 30) / (1 << 30);
    assert!(gib <= 512, "over 512 GiB of RAM: direct map needs more PDPTs");
    let table_frames = 2 + gib; // PML4 + PDPT + one PD per GiB
    let run = allocator
        .alloc_contiguous(table_frames as usize)
        .expect("no contiguous run for the kernel page tables");
    let run_base = run.start_address() as u64;
    let p4_phys = run_base;
    let p3_phys = run_base + FRAME_SIZE as u64;

    // SAFETY: all frames come from the phase-1 allocator, so they are below
    // 256 MiB and reachable through the bootstrap's direct-map alias (slot
    // 256, already active); we hold the only references to them.
    unsafe {
        let p4 = &mut *(phys_to_virt(p4_phys) as *mut PageTable);
        p4.zero();
        let p3 = &mut *(phys_to_virt(p3_phys) as *mut PageTable);
        p3.zero();
        for i in 0..gib as usize {
            let pd_phys = run_base + (2 + i as u64) * FRAME_SIZE as u64;
            let pd = &mut *(phys_to_virt(pd_phys) as *mut PageTable);
            pd.zero();
            for (j, entry) in pd.entries.iter_mut().enumerate() {
                // NO GLOBAL bit here (5.6.2, measured): the rdtsc A/B showed
                // GLOBAL kernel-half leaves made CR3-write + refill ~1-2%
                // SLOWER under QEMU/TCG (53222 vs 52364 cycles over 32
                // pages), i.e. no measurable benefit — the CR3 write itself
                // dominates and TCG's refill is cheap. Removed per the
                // "doesn't pay for itself" rule; revisit on real hardware
                // or together with PCID.
                entry.set(
                    PhysAddr::new(((i as u64) << 30) + ((j as u64) << 21)),
                    PageFlags::PRESENT | PageFlags::WRITABLE | PageFlags::HUGE_PAGE,
                );
            }
            // Pointer entry: no HUGE bit — it references the PD we just filled.
            p3.entries[i].set(
                PhysAddr::new(pd_phys),
                PageFlags::PRESENT | PageFlags::WRITABLE,
            );
        }
        p4.entries[DIRECT_MAP_P4_INDEX].set(
            PhysAddr::new(p3_phys),
            PageFlags::PRESENT | PageFlags::WRITABLE,
        );
    }

    (p4_phys, run_base, table_frames * FRAME_SIZE as u64)
}

/// Map `size` bytes of device memory at physical `phys` into the MMIO window
/// and return the virtual base. Uncached + non-executable: device registers
/// must not be read speculatively or cached, and must never be executed.
/// The framebuffer is the one exception — pass `cacheable = true` (write-back
/// is safe for VRAM and much faster; write-combining needs PAT, deferred).
/// No GLOBAL bit (5.6.2, measured no-win — see build_kernel_address_space).
pub fn map_mmio(phys: u64, size: usize, cacheable: bool) -> u64 {
    let page_off = phys % FRAME_SIZE as u64;
    let first_page = phys - page_off;
    let total = align_up_u64(page_off + size as u64, FRAME_SIZE as u64);

    let mut cursor = MMIO_CURSOR.lock();
    let va_base = *cursor;
    *cursor += total;

    let mut allocator = FRAME_ALLOCATOR.lock();
    let mut mapper = Mapper::for_current(&mut allocator);
    let mut flags = PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    if !cacheable {
        flags |= PageFlags::NO_CACHE;
    }
    for i in 0..total / FRAME_SIZE as u64 {
        mapper
            .map_to(
                VirtAddr::new(va_base + i * FRAME_SIZE as u64),
                PhysAddr::new(first_page + i * FRAME_SIZE as u64),
                flags,
            )
            .expect("map_mmio: map failed");
    }
    va_base + page_off
}
