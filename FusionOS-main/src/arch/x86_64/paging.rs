//! 4-level paging (P4/PML4 -> P3/PDPT -> P2/PD -> P1/PT) with a typed Mapper API.
//!
//! Part 1 passed raw u64 addresses around; Part 2 wraps them in
//! `VirtAddr`/`PhysAddr` newtypes and `PageFlags`, so mixing up a virtual and
//! a physical address is a compile error instead of a triple fault.
//!
//! Page-table frames are reached through the higher-half direct map:
//! entry -> physical address -> `+ PHYS_OFFSET` -> dereferenceable pointer.
//! (Before the CR3 switch in memory::init, the bootstrap asm slot-256 alias
//! serves the same purpose for frames below 1 GiB.)
//!
//! Part 4 adds huge-page splitting: `map_to`/`unmap` no longer refuse to
//! descend into a 2 MiB / 1 GiB leaf. Splitting clones the huge entry into
//! 512 child entries *exactly* (same physical base + offsets, same flags,
//! minus the HUGE bit at the 4 KiB level), so a split never changes a single
//! translation — it only refines how the same mapping is represented. That
//! invariant is what makes splitting safe to do implicitly, with no need to
//! reject or roll back.
//!
//! Lifetime note: table accessors return `&'static mut PageTable`. The tables
//! are globally mapped through the direct map for the address space's whole
//! lifetime, so the references genuinely are long-lived; using `'static`
//! (rather than tying them to `&self`) keeps the borrow checker from
//! chaining a shared borrow of the Mapper into every walk, which would
//! conflict with `&mut self.allocator` during table allocation/splitting.
//! Callers must still not alias two live `&mut` to the *same* table.

use super::frame_allocator::{BitmapFrameAllocator, Frame};
use super::phys_to_virt;
use core::arch::asm;
use core::fmt;

pub const ENTRIES_PER_TABLE: usize = 512;

/// Bits 12..51 of an entry hold the physical address.
const ADDRESS_MASK: u64 = 0x000f_ffff_ffff_f000;
const PAGE_SIZE: u64 = 4096;
pub const SIZE_2M: u64 = 2 * 1024 * 1024;
pub const SIZE_1G: u64 = 1024 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Address newtypes
// ---------------------------------------------------------------------------

/// A virtual address. Not necessarily mapped — just a number in canonical form.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct VirtAddr(u64);

/// A physical address. Not necessarily valid RAM — could be an MMIO hole.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PhysAddr(u64);

impl VirtAddr {
    pub const fn new(addr: u64) -> Self {
        VirtAddr(addr)
    }

    /// Checked constructor: a canonical address has bits 63..48 equal to bit 47.
    pub fn new_canonical(addr: u64) -> Self {
        let canonical = if (addr >> 47) & 1 == 1 {
            addr | 0xFFFF_0000_0000_0000
        } else {
            addr & 0x0000_FFFF_FFFF_FFFF
        };
        assert_eq!(canonical, addr, "non-canonical virtual address {:#x}", addr);
        VirtAddr(addr)
    }

    pub const fn as_u64(self) -> u64 {
        self.0
    }

    pub const fn is_aligned(self, align: u64) -> bool {
        self.0 % align == 0
    }

    pub fn align_down(self, align: u64) -> Self {
        VirtAddr(self.0 & !(align - 1))
    }

    pub fn align_up(self, align: u64) -> Self {
        VirtAddr((self.0 + align - 1) & !(align - 1))
    }

    pub fn checked_add(self, rhs: u64) -> Option<Self> {
        self.0.checked_add(rhs).map(VirtAddr::new_canonical)
    }

    pub fn p4_index(self) -> usize {
        (self.0 >> 39) as usize & 0x1FF
    }
    pub fn p3_index(self) -> usize {
        (self.0 >> 30) as usize & 0x1FF
    }
    pub fn p2_index(self) -> usize {
        (self.0 >> 21) as usize & 0x1FF
    }
    pub fn p1_index(self) -> usize {
        (self.0 >> 12) as usize & 0x1FF
    }
    pub fn page_offset(self) -> u64 {
        self.0 & 0xFFF
    }
}

impl PhysAddr {
    pub fn new(addr: u64) -> Self {
        debug_assert!(addr < (1 << 52), "physical address out of range: {:#x}", addr);
        PhysAddr(addr)
    }

    pub const fn as_u64(self) -> u64 {
        self.0
    }

    pub const fn is_aligned(self, align: u64) -> bool {
        self.0 % align == 0
    }

    pub fn align_down(self, align: u64) -> Self {
        PhysAddr(self.0 & !(align - 1))
    }

    pub fn checked_add(self, rhs: u64) -> Option<Self> {
        self.0.checked_add(rhs).map(PhysAddr::new)
    }
}

impl fmt::Debug for VirtAddr {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "VirtAddr({:#x})", self.0)
    }
}
impl fmt::Debug for PhysAddr {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "PhysAddr({:#x})", self.0)
    }
}
impl fmt::LowerHex for VirtAddr {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:#x}", self.0)
    }
}
impl fmt::LowerHex for PhysAddr {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:#x}", self.0)
    }
}

// ---------------------------------------------------------------------------
// Page flags (hand-rolled bitflags — no external crates)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PageFlags(u64);

impl PageFlags {
    pub const PRESENT: Self = PageFlags(1 << 0);
    pub const WRITABLE: Self = PageFlags(1 << 1);
    pub const USER_ACCESSIBLE: Self = PageFlags(1 << 2);
    pub const WRITE_THROUGH: Self = PageFlags(1 << 3);
    pub const NO_CACHE: Self = PageFlags(1 << 4);
    pub const HUGE_PAGE: Self = PageFlags(1 << 7);
    pub const GLOBAL: Self = PageFlags(1 << 8);
    /// Requires EFER.NXE, which memory::init sets before any NX mapping is
    /// created. Heap and MMIO mappings use this; the direct map deliberately
    /// stays executable because the kernel's higher-half text VMAs alias
    /// through it (see memory/mod.rs).
    pub const NO_EXECUTE: Self = PageFlags(1 << 63);

    pub const fn empty() -> Self {
        PageFlags(0)
    }
    pub const fn bits(self) -> u64 {
        self.0
    }
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }
    /// `self` minus `other` — used when cloning a huge entry into 4 KiB
    /// children, where the HUGE bit must be dropped but everything else kept.
    pub const fn without(self, other: Self) -> Self {
        PageFlags(self.0 & !other.0)
    }
}

impl core::ops::BitOr for PageFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        PageFlags(self.0 | rhs.0)
    }
}
impl core::ops::BitOrAssign for PageFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}
impl fmt::Debug for PageFlags {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "PageFlags({:#x})", self.0)
    }
}

// ---------------------------------------------------------------------------
// Page table entries and tables
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct PageTableEntry(u64);

impl PageTableEntry {
    pub const fn empty() -> Self {
        PageTableEntry(0)
    }
    pub fn is_used(&self) -> bool {
        self.0 != 0
    }
    /// Raw 64-bit entry value (debugging/diagnostics).
    pub fn raw(&self) -> u64 {
        self.0
    }
    pub fn is_present(&self) -> bool {
        self.0 & PageFlags::PRESENT.bits() != 0
    }
    pub fn is_huge(&self) -> bool {
        self.0 & PageFlags::HUGE_PAGE.bits() != 0
    }
    pub fn physical_address(&self) -> PhysAddr {
        PhysAddr(self.0 & ADDRESS_MASK)
    }
    pub fn flags(&self) -> PageFlags {
        PageFlags(self.0 & !ADDRESS_MASK)
    }
    pub fn set(&mut self, addr: PhysAddr, flags: PageFlags) {
        debug_assert!(addr.is_aligned(PAGE_SIZE), "address must be 4 KiB aligned");
        self.0 = addr.as_u64() | flags.bits();
    }
    pub fn clear(&mut self) {
        self.0 = 0;
    }
}

/// A page table: exactly one 4 KiB frame of 512 entries.
#[repr(C, align(4096))]
pub struct PageTable {
    pub entries: [PageTableEntry; ENTRIES_PER_TABLE],
}

impl PageTable {
    pub fn zero(&mut self) {
        // Write through the pointer entry by entry. `*self = PageTable { ... }`
        // would materialize a 4 KiB temporary on the stack first (debug
        // builds do NOT elide it) — and the bootstrap stack is small and
        // sits next to the live page tables, so a 4 KiB temporary can
        // overwrite the very tables the CPU is walking.
        for entry in self.entries.iter_mut() {
            entry.clear();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.iter().all(|e| !e.is_used())
    }

    /// Physical address of the next-level table, if this entry points to one.
    fn next_table_address(&self, index: usize) -> Option<u64> {
        let entry = &self.entries[index];
        if entry.is_present() && !entry.is_huge() {
            Some(entry.physical_address().as_u64())
        } else {
            None
        }
    }

    /// The next-level table via the direct map.
    ///
    /// The `'static` lifetime is justified because page tables are globally
    /// mapped for the address space's lifetime (see module docs); it keeps
    /// walk code free of borrow chains that would fight the frame allocator.
    /// Do not hold two of these to the same table across a mutation.
    pub fn next_table(&self, index: usize) -> Option<&'static mut PageTable> {
        self.next_table_address(index)
            // SAFETY: the entry is present and non-huge, so it points at a
            // real 4 KiB-aligned page-table frame; the direct map covers it.
            .map(|phys| unsafe { &mut *(phys_to_virt(phys) as *mut PageTable) })
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapError {
    /// Address not aligned for the requested page size.
    NotAligned,
    /// An entry already maps this page.
    AlreadyMapped,
    /// A P4 entry carried the huge bit. PML4 has no huge-page level, so this
    /// can only mean corrupted tables — splitting landed in Part 4, hence
    /// legitimate P3/P2 huge pages no longer reach this error.
    ParentHugePage,
    /// The frame allocator could not provide a page-table frame.
    AllocationFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnmapError {
    NotAligned,
    /// No mapping exists for this page (or a parent is missing).
    NotMapped,
    /// Reserved: pre-Part-4 remnant. Huge parents are now split on the way
    /// down, so unmap no longer fails on them.
    #[allow(dead_code)] // kept for API stability, never constructed anymore
    ParentHugePage,
    /// Splitting a huge parent needed a table frame the allocator lacked.
    AllocationFailed,
}

// ---------------------------------------------------------------------------
// TLB management
// ---------------------------------------------------------------------------

fn invlpg(va: VirtAddr) {
    // SAFETY: invlpg is always safe to execute; worst case it invalidates
    // a TLB entry that didn't need invalidating.
    unsafe { asm!("invlpg [{}]", in(reg) va.as_u64(), options(nostack)) };
}

/// Full flush by CR3 reload. Needed after any change to paging *structures*
/// (splitting a huge page, reclaiming a table frame): the CPU caches
/// intermediate structure entries, not just final translations, and invlpg
/// does not evict those.
///
/// # Safety
/// Same contract as `write_cr3` — the current hierarchy must stay mapped.
unsafe fn flush_tlb_all() {
    // SAFETY: reloading CR3 with its current value changes nothing about the
    // address space; it only drops cached translations/structures.
    unsafe { write_cr3(read_cr3().as_u64()) };
}

/// Deferred TLB flush scope. Batch operations collect pages here; on drop,
/// up to 16 pages get individual `invlpg`s, anything larger (or any
/// structure-level change) becomes one full flush via CR3 reload.
/// PCID/INVPCID (flush per address space without dropping global entries)
/// is future work.
pub struct TlbFlush {
    pages: [u64; 16],
    count: usize,
    flush_all: bool,
}

impl TlbFlush {
    pub fn new() -> Self {
        TlbFlush { pages: [0; 16], count: 0, flush_all: false }
    }

    pub fn page(&mut self, va: VirtAddr) {
        if self.count < self.pages.len() {
            self.pages[self.count] = va.as_u64();
            self.count += 1;
        } else {
            self.flush_all = true;
        }
    }

    pub fn all(&mut self) {
        self.flush_all = true;
    }
}

impl Drop for TlbFlush {
    fn drop(&mut self) {
        if self.flush_all {
            // SAFETY: full-flush semantics; the mapping changes that set
            // flush_all (reclaim/split) keep the kernel mapped.
            unsafe { flush_tlb_all() };
        } else {
            for i in 0..self.count {
                invlpg(VirtAddr::new(self.pages[i]));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// CR3
// ---------------------------------------------------------------------------

/// Physical address of the currently active P4 (PML4) table.
pub fn read_cr3() -> PhysAddr {
    let value: u64;
    // SAFETY: reading CR3 has no side effects.
    unsafe { asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags)) };
    PhysAddr(value & ADDRESS_MASK)
}

/// Switch the CPU to the hierarchy rooted at `physical_address` (PML4 phys).
///
/// # Safety
/// The new hierarchy must keep the currently executing code and its stack
/// mapped, or the CPU faults on the very next instruction fetch. Writing CR3
/// also flushes the TLB (except global pages).
pub unsafe fn write_cr3(physical_address: u64) {
    // SAFETY: caller guarantees the target hierarchy keeps the kernel mapped.
    unsafe { asm!("mov cr3, {}", in(reg) physical_address, options(nostack)) };
}

// ---------------------------------------------------------------------------
// Huge-page splitting
// ---------------------------------------------------------------------------

/// Replace the huge entry `table.entries[index]` with a pointer to a freshly
/// allocated child table whose 512 entries clone the huge translation
/// exactly.
///
/// * `level == 3`: `table` is a PDPT, the entry maps 1 GiB; children are
///   512 x 2 MiB huge pages (HUGE kept).
/// * `level == 2`: `table` is a PD, the entry maps 2 MiB; children are
///   512 x 4 KiB pages (HUGE dropped).
///
/// Exact-clone semantics: every address in the range keeps resolving to the
/// same physical frame with the same effective flags, so splitting is always
/// safe and never needs a rejection path. The permission-relevant bits
/// (PRESENT/WRITABLE/USER) are propagated to the new table pointer so the
/// ANDed effective permissions don't change either.
fn split_huge_entry(
    table: &mut PageTable,
    index: usize,
    level: u8,
    allocator: &mut BitmapFrameAllocator,
) -> Result<(), MapError> {
    let parent = table.entries[index];
    debug_assert!(parent.is_present() && parent.is_huge());

    let parent_phys = parent.physical_address().as_u64();
    let parent_flags = parent.flags();

    let frame = allocator.alloc_frame().ok_or(MapError::AllocationFailed)?;
    let child_phys = frame.start_address() as u64;
    // SAFETY: freshly allocated 4 KiB frame, covered by the direct map; we
    // immediately fill it with valid entries before linking it in.
    let child = unsafe { &mut *(phys_to_virt(child_phys) as *mut PageTable) };

    match level {
        3 => {
            // 1 GiB -> 512 x 2 MiB huge pages: keep the HUGE bit.
            for i in 0..ENTRIES_PER_TABLE {
                child.entries[i].set(
                    PhysAddr::new(parent_phys + i as u64 * SIZE_2M),
                    parent_flags,
                );
            }
        }
        2 => {
            // 2 MiB -> 512 x 4 KiB pages: the PS bit must be clear at P1.
            let leaf_flags = parent_flags.without(PageFlags::HUGE_PAGE);
            for i in 0..ENTRIES_PER_TABLE {
                child.entries[i].set(
                    PhysAddr::new(parent_phys + i as u64 * PAGE_SIZE),
                    leaf_flags,
                );
            }
        }
        _ => unreachable!("only P3/P2 entries can be huge"),
    }

    // Link the child table. Table pointers must not carry HUGE; USER is
    // inherited so a user-accessible huge page stays user-accessible
    // (permissions are ANDed across levels).
    let pointer_flags = PageFlags::PRESENT
        | PageFlags::WRITABLE
        | PageFlags(parent_flags.bits() & PageFlags::USER_ACCESSIBLE.bits());
    table.entries[index].set(PhysAddr::new(child_phys), pointer_flags);

    // SAFETY: the CPU caches paging structures; a split changes a structure
    // entry, so a full flush (not invlpg) is required. The clone is exact,
    // so no translation the flush drops has changed meaning.
    unsafe { flush_tlb_all() };
    Ok(())
}

// ---------------------------------------------------------------------------
// Mapper
// ---------------------------------------------------------------------------

/// Owns page-table manipulation for one address space, borrowing the frame
/// allocator for intermediate tables.
pub struct Mapper<'a> {
    p4_phys: PhysAddr,
    allocator: &'a mut BitmapFrameAllocator,
}

impl<'a> Mapper<'a> {
    /// # Safety
    /// `p4_phys` must reference a valid PML4 table reachable through the
    /// direct map (or the bootstrap asm slot-256 alias, pre-switch).
    pub unsafe fn new(p4_phys: PhysAddr, allocator: &'a mut BitmapFrameAllocator) -> Self {
        Mapper { p4_phys, allocator }
    }

    /// Mapper for the currently active address space.
    pub fn for_current(allocator: &'a mut BitmapFrameAllocator) -> Self {
        Mapper { p4_phys: read_cr3(), allocator }
    }

    pub fn p4_phys(&self) -> PhysAddr {
        self.p4_phys
    }

    /// Access the borrowed frame allocator THROUGH the mapper. Because the
    /// mapper already holds the only `&mut` to the allocator, callers must
    /// allocate via this accessor instead of touching the allocator directly
    /// while the mapper is alive (that's an E0499 double borrow).
    pub fn allocator(&mut self) -> &mut BitmapFrameAllocator {
        self.allocator
    }

    /// The top-level table via the direct map. `'static` per the module
    /// lifetime note; do not alias with another live reference to it.
    fn p4(&self) -> &'static mut PageTable {
        // SAFETY: per the `new` contract, p4_phys is a valid PML4 frame,
        // reachable through the direct map.
        unsafe { &mut *(phys_to_virt(self.p4_phys.as_u64()) as *mut PageTable) }
    }

    /// Switch to this address space.
    ///
    /// # Safety
    /// Same contract as `write_cr3`: the hierarchy must keep the kernel mapped.
    pub unsafe fn switch_to(&self) {
        // SAFETY: caller upholds the write_cr3 contract.
        unsafe { write_cr3(self.p4_phys.as_u64()) };
    }

    // -- mapping -----------------------------------------------------------

    /// Map the 4 KiB page at `va` to the frame at `pa`.
    ///
    /// Huge parents (1 GiB / 2 MiB) on the path are split transparently —
    /// see `split_huge_entry`. After a split, the target P1 entry is a clone
    /// of the huge translation and therefore *present*: callers that intend
    /// to place their own frame there must `unmap` the sub-page first.
    pub fn map_to(&mut self, va: VirtAddr, pa: PhysAddr, flags: PageFlags) -> Result<(), MapError> {
        if !va.is_aligned(PAGE_SIZE) || !pa.is_aligned(PAGE_SIZE) {
            return Err(MapError::NotAligned);
        }
        // Ring 3 can only reach a leaf when EVERY level above it carries
        // U/S=1 (permissions are ANDed down the walk). For user mappings we
        // propagate the USER bit onto the path's intermediate entries. This
        // cannot weaken sibling mappings: their leaves keep U/S=0 and stay
        // supervisor-only. (Part 5.3 — user tasks.)
        let user_path = flags.contains(PageFlags::USER_ACCESSIBLE);
        let p4 = self.p4();
        let p3 = next_table_create(p4, va.p4_index(), 4, self.allocator)?;
        let mut upgraded = upgrade_user_entry(p4, va.p4_index(), user_path);
        let p2 = next_table_create(p3, va.p3_index(), 3, self.allocator)?;
        upgraded |= upgrade_user_entry(p3, va.p3_index(), user_path);
        let p1 = next_table_create(p2, va.p2_index(), 2, self.allocator)?;
        upgraded |= upgrade_user_entry(p2, va.p2_index(), user_path);

        let entry = &mut p1.entries[va.p1_index()];
        if entry.is_used() {
            return Err(MapError::AlreadyMapped);
        }
        entry.set(pa, flags | PageFlags::PRESENT);
        if upgraded {
            // Intermediate (structure) entries changed, and the CPU caches
            // those separately from leaf translations — invlpg does NOT
            // evict paging-structure caches, so a full flush is required.
            // SAFETY: full-flush semantics; the kernel stays mapped.
            unsafe { flush_tlb_all() };
        } else {
            invlpg(va);
        }
        Ok(())
    }

    /// Map the 2 MiB huge page at `va` to the 2 MiB-aligned frame block at
    /// `pa`. Used by tests and by future large-region mappings (framebuffer,
    /// direct map upgrades).
    pub fn map_2m(&mut self, va: VirtAddr, pa: PhysAddr, flags: PageFlags) -> Result<(), MapError> {
        if !va.is_aligned(SIZE_2M) || !pa.is_aligned(SIZE_2M) {
            return Err(MapError::NotAligned);
        }
        let p4 = self.p4();
        let p3 = next_table_create(p4, va.p4_index(), 4, self.allocator)?;
        // A 1 GiB parent above us gets split into 2 MiB children first.
        let p2 = next_table_create(p3, va.p3_index(), 3, self.allocator)?;

        let entry = &mut p2.entries[va.p2_index()];
        if entry.is_used() {
            return Err(MapError::AlreadyMapped);
        }
        entry.set(pa, flags | PageFlags::PRESENT | PageFlags::HUGE_PAGE);
        // A brand-new mapping cannot hit a stale *translation*, but the P3/P2
        // we may have just created/linked are structure entries; be safe.
        // SAFETY: full-flush semantics, kernel stays mapped.
        unsafe { flush_tlb_all() };
        Ok(())
    }

    /// Map `len` bytes (rounded up to whole pages) starting at `va` to the
    /// contiguous physical range starting at `pa`. Panics on failure — used
    /// on kernel init paths where a mapping failure is unrecoverable anyway.
    pub fn map_range(&mut self, va: VirtAddr, pa: PhysAddr, len: usize, flags: PageFlags) {
        let pages = (len as u64).div_ceil(PAGE_SIZE);
        for i in 0..pages {
            let page_va = va.checked_add(i * PAGE_SIZE).expect("map_range: VA overflow");
            let frame_pa = pa.checked_add(i * PAGE_SIZE).expect("map_range: PA overflow");
            self.map_to(page_va, frame_pa, flags)
                .expect("map_range: map_to failed");
        }
    }

    // -- unmapping -----------------------------------------------------------

    /// Remove the mapping for the 4 KiB page at `va`. Returns the physical
    /// address it pointed to (ownership of the frame stays with the caller).
    ///
    /// Huge parents are split on the way down (exact clone, see above), so
    /// unmapping one 4 KiB slice of a 2 MiB page works: the other 511 slices
    /// keep their translations as ordinary P1 clones.
    ///
    /// Frees intermediate tables that become empty. Limitation: reclamation
    /// is all-or-nothing per table — half-empty tables are kept, so a
    /// fragmented address space leaks table frames until fully cleaned.
    /// Reference counting per table is the proper fix; deferred.
    pub fn unmap(&mut self, va: VirtAddr) -> Result<PhysAddr, UnmapError> {
        if !va.is_aligned(PAGE_SIZE) {
            return Err(UnmapError::NotAligned);
        }
        let mut flush = TlbFlush::new();

        // Phase 1: walk down, splitting huge parents, and clear the leaf.
        let phys = {
            let p4 = self.p4();
            let p3 = p4.next_table(va.p4_index()).ok_or(UnmapError::NotMapped)?;
            if p3.entries[va.p3_index()].is_huge() {
                split_huge_entry(p3, va.p3_index(), 3, self.allocator)
                    .map_err(|_| UnmapError::AllocationFailed)?;
            }
            let p2 = p3.next_table(va.p3_index()).ok_or(UnmapError::NotMapped)?;
            if p2.entries[va.p2_index()].is_huge() {
                split_huge_entry(p2, va.p2_index(), 2, self.allocator)
                    .map_err(|_| UnmapError::AllocationFailed)?;
            }
            let p1 = p2.next_table(va.p2_index()).ok_or(UnmapError::NotMapped)?;

            let entry = &mut p1.entries[va.p1_index()];
            if !entry.is_present() {
                return Err(UnmapError::NotMapped);
            }
            let phys = entry.physical_address();
            entry.clear();
            flush.page(va);
            phys
        };

        // Phase 2: reclaim tables that became empty, bottom-up. Collect the
        // frames to free first (short scoped borrows), then hand them back
        // to the allocator, so no table reference is live across the call.
        let mut to_free: [Option<u64>; 3] = [None; 3]; // [P1, P2, P3] frames
        {
            let p4 = self.p4();
            let p3 = p4.next_table(va.p4_index()).expect("unmap: walk vanished");
            let p2 = p3.next_table(va.p3_index()).expect("unmap: walk vanished");
            let p1_empty = {
                let p1 = p2.next_table(va.p2_index()).expect("unmap: walk vanished");
                p1.is_empty()
            };
            if p1_empty {
                to_free[0] = Some(p2.entries[va.p2_index()].physical_address().as_u64());
                p2.entries[va.p2_index()].clear();
                if p2.is_empty() {
                    to_free[1] = Some(p3.entries[va.p3_index()].physical_address().as_u64());
                    p3.entries[va.p3_index()].clear();
                    if p3.is_empty() {
                        to_free[2] = Some(p4.entries[va.p4_index()].physical_address().as_u64());
                        p4.entries[va.p4_index()].clear();
                    }
                }
            }
        }
        if to_free[0].is_some() {
            // Freeing a table frame that the CPU's paging-structure caches
            // may still reference requires more than invlpg.
            flush.all();
            for frame_phys in to_free.into_iter().flatten() {
                self.allocator
                    .dealloc_frame(Frame::containing_address(frame_phys as usize));
            }
        }

        Ok(phys)
    }

    /// Remove a whole 2 MiB huge-page mapping at `va` (2 MiB-aligned).
    /// Returns the physical base it pointed to — all 512 frames stay owned
    /// by the caller. A 1 GiB parent above it is split first; a 2 MiB slice
    /// of a 1 GiB page can therefore be removed individually.
    pub fn unmap_huge(&mut self, va: VirtAddr) -> Result<PhysAddr, UnmapError> {
        if !va.is_aligned(SIZE_2M) {
            return Err(UnmapError::NotAligned);
        }
        let mut flush = TlbFlush::new();

        let phys = {
            let p4 = self.p4();
            let p3 = p4.next_table(va.p4_index()).ok_or(UnmapError::NotMapped)?;
            if p3.entries[va.p3_index()].is_huge() {
                split_huge_entry(p3, va.p3_index(), 3, self.allocator)
                    .map_err(|_| UnmapError::AllocationFailed)?;
            }
            let p2 = p3.next_table(va.p3_index()).ok_or(UnmapError::NotMapped)?;
            let entry = &mut p2.entries[va.p2_index()];
            if !entry.is_present() || !entry.is_huge() {
                return Err(UnmapError::NotMapped);
            }
            let phys = entry.physical_address();
            entry.clear();
            phys
        };
        // 512 translations plus a structure entry changed — full flush.
        flush.all();

        // Reclaim newly-emptied upper tables, same policy as `unmap`.
        let mut to_free: [Option<u64>; 2] = [None; 2]; // [P2, P3] frames
        {
            let p4 = self.p4();
            let p3 = p4.next_table(va.p4_index()).expect("unmap_huge: walk vanished");
            let p2_empty = {
                let p2 = p3.next_table(va.p3_index()).expect("unmap_huge: walk vanished");
                p2.is_empty()
            };
            if p2_empty {
                to_free[0] = Some(p3.entries[va.p3_index()].physical_address().as_u64());
                p3.entries[va.p3_index()].clear();
                if p3.is_empty() {
                    to_free[1] = Some(p4.entries[va.p4_index()].physical_address().as_u64());
                    p4.entries[va.p4_index()].clear();
                }
            }
        }
        for frame_phys in to_free.into_iter().flatten() {
            self.allocator
                .dealloc_frame(Frame::containing_address(frame_phys as usize));
        }

        Ok(phys)
    }

    /// Unmap `len` bytes (whole 4 KiB pages) starting at `va`. Best effort:
    /// stops at the first error and returns it; pages already unmapped stay
    /// unmapped.
    pub fn unmap_range(&mut self, va: VirtAddr, len: usize) -> Result<(), UnmapError> {
        let pages = (len as u64).div_ceil(PAGE_SIZE);
        for i in 0..pages {
            let page_va = va.checked_add(i * PAGE_SIZE).ok_or(UnmapError::NotAligned)?;
            self.unmap(page_va)?;
        }
        Ok(())
    }

    // -- translation -----------------------------------------------------------

    /// Walk the tables: virtual -> (physical, flags). `None` if unmapped.
    /// Handles 1 GiB and 2 MiB huge pages (our direct map uses 2 MiB pages).
    pub fn translate(&self, va: VirtAddr) -> Option<(PhysAddr, PageFlags)> {
        let p4 = self.p4();

        let p3 = p4.next_table(va.p4_index())?;
        let p3_entry = &p3.entries[va.p3_index()];
        if p3_entry.is_huge() {
            // 1 GiB page: offset is the low 30 bits.
            return Some((PhysAddr(p3_entry.physical_address().as_u64() + (va.as_u64() & 0x3FFF_FFFF)), p3_entry.flags()));
        }

        let p2 = p3.next_table(va.p3_index())?;
        let p2_entry = &p2.entries[va.p2_index()];
        if p2_entry.is_huge() {
            // 2 MiB page: offset is the low 21 bits.
            return Some((PhysAddr(p2_entry.physical_address().as_u64() + (va.as_u64() & 0x1F_FFFF)), p2_entry.flags()));
        }

        let p1 = p2.next_table(va.p2_index())?;
        let p1_entry = &p1.entries[va.p1_index()];
        if !p1_entry.is_present() {
            return None;
        }
        Some((PhysAddr(p1_entry.physical_address().as_u64() + va.page_offset()), p1_entry.flags()))
    }
}

// ---------------------------------------------------------------------------
// Per-user address spaces (Part 5.5)
// ---------------------------------------------------------------------------

/// Clone the kernel half (PML4 slots 256..=511) of the CURRENT P4 into a
/// fresh P4 for a user address space. Returns the new P4's physical address.
/// The user half (slots 0..=255) is left EMPTY — user pages are mapped later
/// by the task loader.
///
/// Why the kernel half must be copied at all: while a user task runs on its
/// own CR3, the syscall/interrupt entry paths still execute from the higher
/// half — the LSTAR target, the IDT handlers, the TSS stacks they land on,
/// and the direct map everything kernel-side uses to reach memory. Those
/// VAs must resolve under the user CR3, so the kernel half travels with
/// every address space. (The alternative, a trampoline page mapped in both
/// halves with a CR3-switching stub, adds a second address-space switch to
/// EVERY syscall and interrupt — latency and a whole new bug class for no
/// isolation gain: the kernel half must be reachable either way.)
///
/// Why the subtrees are SHARED, not deep-copied: a deep copy desynchronizes
/// the kernel half — a kernel mapping made later (heap growth, MMIO, a new
/// task's kernel stack) would exist only in the address space that created
/// it, and the next syscall on another CR3 would fault inside the kernel.
/// Sharing the PDPT/PD/PT frames makes every kernel-half edit visible in
/// every address space at once: "one kernel, many user spaces".
///
/// Why USER must be clear on every copied entry: the U/S bits of the walk
/// are ANDed, so a single USER=1 chain in the kernel half would hand ring 3
/// read access to kernel memory — the frame bitmap, other tasks' kernel
/// stacks, everything. The entries are copied VERBATIM from a kernel half
/// that is supervisor-only by construction (map_to only ever sets USER on
/// walks in the user half), and `verify_kernel_subtree` then PROVES the
/// invariant recursively: finding a USER bit here means a kernel bug, so we
/// panic rather than silently "repair" shared tables (clearing a bit on a
/// shared subtree would change the boot address space's own permissions).
pub fn clone_active_p4_for_user(allocator: &mut BitmapFrameAllocator) -> Result<u64, MapError> {
    let frame = allocator.alloc_frame().ok_or(MapError::AllocationFailed)?;
    let new_phys = frame.start_address() as u64;
    let cur_phys = read_cr3().as_u64();
    // SAFETY: both phys addresses are valid PML4 frames reachable through the
    // direct map (the fresh one is 4 KiB-aligned RAM we just allocated; the
    // current one came from CR3). The fresh frame has no other references.
    let (new_p4, cur_p4) = unsafe {
        (
            &mut *(phys_to_virt(new_phys) as *mut PageTable),
            &*(phys_to_virt(cur_phys) as *const PageTable),
        )
    };
    new_p4.zero();
    // Copy the kernel half verbatim: same physical subtrees, same (already
    // supervisor-only) flags. Slots 0..256 stay zeroed — the user half.
    for slot in 256..ENTRIES_PER_TABLE {
        new_p4.entries[slot] = cur_p4.entries[slot];
    }
    // Prove the copied half is supervisor-only, recursively (see above).
    for slot in 256..ENTRIES_PER_TABLE {
        verify_kernel_subtree(cur_p4, slot, 3);
    }
    Ok(new_phys)
}

/// Recursive walk behind `clone_active_p4_for_user`: every entry reachable
/// from `table.entries[index]` must have USER_ACCESSIBLE clear. `level` is
/// how many table levels remain below `table` (3 = `table` is the PML4).
/// Huge entries and absent entries are leaves for this purpose.
fn verify_kernel_subtree(table: &PageTable, index: usize, level: u8) {
    let entry = &table.entries[index];
    if !entry.is_present() {
        return;
    }
    assert!(
        !entry.flags().contains(PageFlags::USER_ACCESSIBLE),
        "kernel-half entry carries USER_ACCESSIBLE: isolation broken at the source"
    );
    if entry.is_huge() || level == 0 {
        return;
    }
    if let Some(child) = table.next_table(index) {
        for i in 0..ENTRIES_PER_TABLE {
            verify_kernel_subtree(child, i, level - 1);
        }
    }
}

/// Reclaim the USER half (PML4 slots 0..256) of a dead task's address space
/// (5.6.5): every leaf page, every user-half P1/P2/P3 table, and finally the
/// P4 frame itself. The kernel half (slots 256..512) is a SHARED subtree —
/// the same PDPT/PD/PT frames serve every address space (see
/// clone_active_p4_for_user) — so it is never touched here. Refcounting the
/// kernel half arrives only when MMIO/heap growth needs to be reclaimable
/// (Part 6+); until then those mappings are permanent by design.
///
/// Why no TLB shootdown is needed: the caller guarantees this P4 is loaded
/// in NO live CR3 (the owning task is Dead and can never run again — the
/// scheduler never picks Dead tasks), and user-half entries are never
/// GLOBAL (the GLOBAL bit, if enabled, is a kernel-half-only affair), so no
/// stale translation for these VAs can survive on any other address space.
///
/// Panics on structural corruption (huge bit where a user half must not have
/// one): user mappings are always 4 KiB, built page-by-page at spawn.
pub fn free_user_half(p4_phys: u64, allocator: &mut BitmapFrameAllocator) {
    free_user_half_impl(p4_phys, allocator, None);
}

/// Like free_user_half, but leaf frames whose VA lies in `except` (a
/// half-open [lo, hi) range) are left in the allocator's "used" state —
/// they belong to an outside owner. Sole user: the lazy reaper skipping
/// the UI-surface alias range (Part 6.1), whose frames the app record
/// frees itself. Page-TABLE frames are always freed; only leaf data
/// frames are exempted.
pub fn free_user_half_except(
    p4_phys: u64,
    allocator: &mut BitmapFrameAllocator,
    except: (u64, u64),
) {
    free_user_half_impl(p4_phys, allocator, Some(except));
}

fn free_user_half_impl(
    p4_phys: u64,
    allocator: &mut BitmapFrameAllocator,
    except: Option<(u64, u64)>,
) {
    assert_ne!(
        p4_phys,
        read_cr3().as_u64(),
        "free_user_half on the ACTIVE address space"
    );
    // SAFETY: p4_phys is a PML4 frame from clone_active_p4_for_user, not
    // loaded in any CR3 (asserted above for the current one; the scheduler
    // guarantees the dead owner is never picked again), reachable via the
    // direct map, and exclusively owned by the reaper.
    let p4 = unsafe { &mut *(phys_to_virt(p4_phys) as *mut PageTable) };
    for slot in 0..256 {
        let entry = &p4.entries[slot];
        if !entry.is_present() {
            continue;
        }
        assert!(!entry.is_huge(), "corrupt P4: huge bit at the top level");
        let child_phys = entry.physical_address().as_u64();
        // SAFETY: present, non-huge entry -> live P3 frame, direct-mapped.
        let p3 = unsafe { &mut *(phys_to_virt(child_phys) as *mut PageTable) };
        free_table_subtree(p3, 3, (slot as u64) << 39, except, allocator);
        allocator.dealloc_frame(Frame::containing_address(child_phys as usize));
        p4.entries[slot].clear();
    }
    // The P4 frame itself goes last: until now we still walked through it.
    allocator.dealloc_frame(Frame::containing_address(p4_phys as usize));
}

/// Recursive worker behind `free_user_half`: frees every leaf page below
/// `table` and every intermediate table frame, bottom-up (children before
/// the table that points at them — the parent entry must stay valid until
/// the child's walk is done). `level` is the level of `table` itself
/// (3 = P3/PDPT, 2 = P2/PD, 1 = P1/PT); level-1 entries are leaves.
fn free_table_subtree(
    table: &mut PageTable,
    level: u8,
    va_base: u64,
    except: Option<(u64, u64)>,
    allocator: &mut BitmapFrameAllocator,
) {
    for i in 0..ENTRIES_PER_TABLE {
        let entry = &table.entries[i];
        if !entry.is_present() {
            continue;
        }
        let phys = entry.physical_address().as_u64();
        if level == 1 || entry.is_huge() {
            // A leaf. User halves contain only 4 KiB leaves (spawn maps
            // page-wise), so a huge bit here is corruption — and freeing
            // just the base frame of a 2 MiB leaf would leak 511 frames.
            assert!(!entry.is_huge(), "unexpected huge page in a user half");
            let leaf_va = va_base + (i as u64) * PAGE_SIZE;
            // 6.1 exclusion: app-surface alias frames belong to the app
            // record, not to this address space — the app module frees
            // them. Freeing them here would double-free.
            let excluded = except.is_some_and(|(lo, hi)| leaf_va >= lo && leaf_va < hi);
            if !excluded {
                allocator.dealloc_frame(Frame::containing_address(phys as usize));
            }
        } else {
            // Intermediate entry: free the child subtree first, then the
            // child table frame itself.
            // SAFETY: present, non-huge entry -> live table frame,
            // direct-mapped; the subtree owns it exclusively.
            let child = unsafe { &mut *(phys_to_virt(phys) as *mut PageTable) };
            // Region size of a level-(level-1) entry: 4 KiB << 9 per level.
            let child_base = va_base + ((i as u64) << (12 + 9 * (level - 1)));
            free_table_subtree(child, level - 1, child_base, except, allocator);
            allocator.dealloc_frame(Frame::containing_address(phys as usize));
        }
    }
}

/// Get (or create) the next-level table of `table` at `index`.
/// `level` is the level of `table` itself (4 = PML4, 3 = PDPT, 2 = PD). A
/// present huge entry at level 3 or 2 is split in place (exact clone) and
/// the descent continues into the fresh child table. A huge bit at level 4
/// would be a 512 GiB "page", which does not exist — treated as corruption.
/// OR the USER bit into a present intermediate (table-pointer) entry when the
/// new leaf needs a ring-3-reachable path (`want_user`). Returns true when an
/// entry actually changed — the caller then owes a full structure flush, not
/// just an invlpg, because paging-structure caches are not address-keyed.
///
/// Only ever widens U/S on the walk path. Leaves below a widened entry still
/// AND in their own U/S bit, so supervisor pages stay supervisor.
fn upgrade_user_entry(table: &mut PageTable, index: usize, want_user: bool) -> bool {
    if !want_user {
        return false;
    }
    let entry = &mut table.entries[index];
    // A non-present entry was (or will be) created by next_table_create with
    // PRESENT|WRITABLE only; we fix it up here on the next pass. An entry
    // that already carries USER needs nothing.
    if !entry.is_present() || entry.flags().contains(PageFlags::USER_ACCESSIBLE) {
        return false;
    }
    entry.set(
        entry.physical_address(),
        entry.flags() | PageFlags::USER_ACCESSIBLE,
    );
    true
}

fn next_table_create(
    table: &mut PageTable,
    index: usize,
    level: u8,
    allocator: &mut BitmapFrameAllocator,
) -> Result<&'static mut PageTable, MapError> {
    let entry = &table.entries[index];
    if entry.is_present() {
        if entry.is_huge() {
            if level == 4 {
                return Err(MapError::ParentHugePage);
            }
            split_huge_entry(table, index, level, allocator)?;
        }
        // SAFETY: present non-huge entry -> valid page-table frame, covered
        // by the direct map.
        return Ok(unsafe { &mut *(phys_to_virt(table.entries[index].physical_address().as_u64()) as *mut PageTable) });
    }

    let frame = allocator.alloc_frame().ok_or(MapError::AllocationFailed)?;
    table.entries[index].set(
        PhysAddr::new(frame.start_address() as u64),
        PageFlags::PRESENT | PageFlags::WRITABLE,
    );
    // SAFETY: freshly allocated 4 KiB frame, just linked as a page table;
    // covered by the direct map.
    let new_table = unsafe { &mut *(phys_to_virt(frame.start_address() as u64) as *mut PageTable) };
    new_table.zero();
    Ok(new_table)
}
