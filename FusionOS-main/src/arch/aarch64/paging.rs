//! AArch64 4 KiB, four-level paging for higher-half EL1 execution.
//!
//! The physical boot trampoline has already enabled temporary early aliases.
//! This module replaces them with a TTBR1_EL1 four-level direct map of DTB RAM
//! and an empty TTBR0_EL1 root. Later user setup adds only explicit low code and
//! stack pages. Every final RAM mapping walks L0, L1, L2, and L3; no block
//! descriptors or x86 flag numbers are used in the retained hierarchies.

use super::dtb::BootMemory;
use super::memory;
use crate::frame_allocator::FRAME_SIZE;

/// Higher-half base used for `PHYS_OFFSET + physical_address` aliases.
pub const PHYS_OFFSET: u64 = 0xffff_8000_0000_0000;
const MAGIC_VALUE: u64 = 0x4655_5349_4f4e_5f4d;

const ENTRIES_PER_TABLE: usize = 512;
const TABLE_SIZE: usize = ENTRIES_PER_TABLE * core::mem::size_of::<u64>();
const LEVEL_SHIFTS: [u32; 4] = [39, 30, 21, 12];
const INDEX_MASK: u64 = 0x1ff;
const ADDRESS_MASK: u64 = 0x0000_ffff_ffff_f000;

const DESCRIPTOR_TABLE: u64 = 0b11;
const DESCRIPTOR_PAGE: u64 = 0b11;
const ACCESS_FLAG: u64 = 1 << 10;
const SHARE_INNER: u64 = 0b11 << 8;
const UXN: u64 = 1 << 54;
const PXN: u64 = 1 << 53;
const AP_EL0_READ_WRITE: u64 = 0b01 << 6;
const AP_READ_ONLY: u64 = 0b10 << 6;
const ATTR_DEVICE: u64 = 1 << 2;

/// EL1 read/write, EL0 inaccessible, executable only at EL1.
const NORMAL_CODE: u64 = ACCESS_FLAG | SHARE_INNER | UXN;
/// EL1 read/write, EL0 inaccessible and non-executable at both levels.
const NORMAL_DATA: u64 = ACCESS_FLAG | SHARE_INNER | UXN | PXN;
/// EL0/EL1 read-only, executable only at EL0 for a dedicated user-code alias.
const USER_CODE: u64 = ACCESS_FLAG | SHARE_INNER | AP_READ_ONLY | PXN;
/// EL0/EL1 read/write, non-executable at both privilege levels.
const USER_DATA: u64 = ACCESS_FLAG | SHARE_INNER | AP_EL0_READ_WRITE | UXN | PXN;
/// Device-nGnRnE through MAIR index 1, never executable.
const DEVICE_DATA: u64 = ACCESS_FLAG | ATTR_DEVICE | UXN | PXN;

/// MAIR index 0: Normal, inner/outer write-back, read/write allocate.
/// MAIR index 1: Device-nGnRnE. All other indices are zero and unused.
const MAIR_VALUE: u64 = 0x00ff;

const TCR_T0SZ_48_BIT: u64 = 16;
const TCR_T1SZ_48_BIT: u64 = 16 << 16;
const TCR_IRGN0_WB: u64 = 0b01 << 8;
const TCR_ORGN0_WB: u64 = 0b01 << 10;
const TCR_SH0_INNER: u64 = 0b11 << 12;
const TCR_TG0_4K: u64 = 0b00 << 14;
const TCR_IRGN1_WB: u64 = 0b01 << 24;
const TCR_ORGN1_WB: u64 = 0b01 << 26;
const TCR_SH1_INNER: u64 = 0b11 << 28;
const TCR_TG1_4K: u64 = 0b10 << 30;
const TCR_IPS_40_BIT: u64 = 0b101 << 32;
const TCR_VALUE: u64 = TCR_T0SZ_48_BIT
    | TCR_T1SZ_48_BIT
    | TCR_IRGN0_WB
    | TCR_ORGN0_WB
    | TCR_SH0_INNER
    | TCR_TG0_4K
    | TCR_IRGN1_WB
    | TCR_ORGN1_WB
    | TCR_SH1_INNER
    | TCR_TG1_4K
    | TCR_IPS_40_BIT;

const SCTLR_M: u64 = 1;
const SCTLR_C: u64 = 1 << 2;
const SCTLR_I: u64 = 1 << 12;

#[repr(C)]
struct PageTable {
    entries: [u64; ENTRIES_PER_TABLE],
}

extern "C" {
    static __kernel_text_start: u8;
    static __kernel_text_end: u8;
}

/// Opaque encoded translation-root handles for one logical CPU.
///
/// The values are backend-owned TTBR encodings, not portable physical-address
/// types. Future ASID bits therefore remain inside the architecture boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TranslationRoots {
    /// User/lower-half root managed through TTBR0_EL1.
    pub user: u64,
    /// Kernel/higher-half root managed through TTBR1_EL1.
    pub kernel: u64,
}

/// Operations required from an AArch64 paging implementation.
pub trait PagingBackend {
    fn translation_roots() -> TranslationRoots;
    unsafe fn switch_user_root(space: u64);
    unsafe fn switch_kernel_root(space: u64);
    fn flush_page(virtual_address: u64);
    fn flush_all();
}

/// Selected AArch64 paging backend.
pub struct Aarch64Paging;

impl PagingBackend for Aarch64Paging {
    fn translation_roots() -> TranslationRoots {
        TranslationRoots { user: read_ttbr0(), kernel: read_ttbr1() }
    }

    unsafe fn switch_user_root(space: u64) {
        // SAFETY: the caller guarantees that `space` is a valid TTBR0 encoding.
        // ISB orders the root write before subsequent translation lookups.
        unsafe {
            core::arch::asm!(
                "msr ttbr0_el1, {space}",
                "isb",
                space = in(reg) space,
                options(nostack)
            )
        };
        Self::flush_all();
    }

    unsafe fn switch_kernel_root(space: u64) {
        // SAFETY: the caller must keep current kernel code, stack, vectors, and
        // active data mapped in the replacement hierarchy.
        unsafe {
            core::arch::asm!(
                "msr ttbr1_el1, {space}",
                "isb",
                space = in(reg) space,
                options(nostack)
            )
        };
        Self::flush_all();
    }

    fn flush_page(virtual_address: u64) {
        let page = virtual_address >> 12;
        // SAFETY: VAE1 invalidates the specified EL1 virtual-page translation;
        // DSB completes TLB maintenance and ISB synchronizes instruction fetch.
        unsafe {
            core::arch::asm!(
                "tlbi vae1, {page}",
                "dsb sy",
                "isb",
                page = in(reg) page,
                options(nostack)
            )
        };
    }

    fn flush_all() {
        flush_all();
    }
}

/// Register and mapping facts exposed to the early UART verification gate.
pub struct PagingSummary {
    pub lower_root: u64,
    pub higher_root: u64,
    pub mair: u64,
    pub tcr: u64,
    pub sctlr: u64,
    pub test_frame: u64,
    pub test_alias: u64,
    pub identity_map_removed: bool,
}

/// Build both four-level hierarchies, enable the MMU, and prove a high alias.
/// The test frame remains allocated so later code cannot invalidate the proof.
pub fn init(boot: &BootMemory) -> PagingSummary {
    // Allocate the proof frame first and omit only its higher-half page while
    // constructing the direct map. `map_page` then creates that mapping
    // explicitly rather than merely rewriting an already-present descriptor.
    let test_frame = memory::allocate_frame().expect("no frame for ARM64 paging proof");
    let test_physical = test_frame.start_address() as u64;
    let test_alias = phys_to_virt(test_physical);

    let lower_root = allocate_table();
    let higher_root = allocate_table();
    // The retained lower root starts completely empty. Only the two explicit
    // SVC test mappings are added later; there is no kernel or UART identity map.
    map_ram(higher_root, PHYS_OFFSET, boot, Some(test_physical));

    // Preserve the DTB-selected early console, not a hardcoded QEMU address.
    // DTB validation restricts Qualcomm UARTDM to one aligned device page.
    let uart_physical = super::serial::physical_base() as u64;
    map_page(higher_root, phys_to_virt(uart_physical), uart_physical, DEVICE_DATA);
    map_page(higher_root, test_alias, test_physical, NORMAL_DATA);

    enable_mmu(lower_root, higher_root);

    let roots = Aarch64Paging::translation_roots();
    assert_eq!(roots.user & ADDRESS_MASK, lower_root);
    assert_eq!(roots.kernel & ADDRESS_MASK, higher_root);
    let sctlr = read_sctlr();
    assert_ne!(sctlr & SCTLR_M, 0, "SCTLR_EL1.M read-back is clear");

    // Volatile accesses make the alias test a real high-half memory transaction.
    unsafe {
        core::ptr::write_volatile(test_alias as *mut u64, MAGIC_VALUE);
        let high_value = core::ptr::read_volatile(test_alias as *const u64);
        assert_eq!(high_value, MAGIC_VALUE, "higher-half read-back mismatch");

        // Walking the installed lower root through the high direct map proves
        // that no identity alias survives. Any low physical access would now be
        // a translation fault, so no such access is used as a false success test.
        let lower = table_mut(lower_root);
        assert!(lower.entries.iter().all(|entry| *entry == 0));
    }

    PagingSummary {
        lower_root: roots.user,
        higher_root: roots.kernel,
        mair: read_mair(),
        tcr: read_tcr(),
        sctlr,
        test_frame: test_physical,
        test_alias,
        identity_map_removed: true,
    }
}

/// Translate a physical address through the higher-half direct map.
pub const fn phys_to_virt(physical: u64) -> u64 {
    PHYS_OFFSET + physical
}

/// Translate a higher-half direct-map address back to its physical address.
pub const fn virt_to_phys(virtual_address: u64) -> u64 {
    virtual_address - PHYS_OFFSET
}

/// Permissions available for an explicitly mapped lower-half user page.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UserPagePermissions {
    ReadOnlyExecutable,
    ReadWrite,
}

/// Add one dedicated EL0 mapping to the active TTBR0 hierarchy.
///
/// The alias is always in the low canonical half. User code is read-only and
/// PXN; user data is read/write and UXN+PXN. The rest of RAM remains supervisor
/// only, including the original physical alias of any user-code page.
pub fn map_user_page(
    virtual_address: u64,
    physical_address: u64,
    permissions: UserPagePermissions,
) {
    assert!(virtual_address < (1u64 << 48), "user mapping is not in the lower half");
    let attributes = match permissions {
        UserPagePermissions::ReadOnlyExecutable => USER_CODE,
        UserPagePermissions::ReadWrite => USER_DATA,
    };
    let root = read_ttbr0() & ADDRESS_MASK;
    map_page(root, virtual_address, physical_address, attributes);
    Aarch64Paging::flush_page(virtual_address);
}

/// Map a physical device extent into the active TTBR1 higher half.
///
/// The base may be unaligned; all touched 4 KiB pages are mapped Device-nGnRnE,
/// EL1 read/write, EL0 inaccessible, and UXN+PXN. The returned virtual address
/// includes the original byte offset. Normal RAM aliases for the framebuffer
/// are omitted during direct-map construction to prevent attribute conflicts.
pub fn map_device_range(physical: u64, size: u64) -> u64 {
    assert!(size > 0, "cannot map an empty ARM64 device range");
    let end = physical.checked_add(size).expect("device range overflow");
    let first = physical & !(FRAME_SIZE as u64 - 1);
    let aligned_end = end
        .checked_add(FRAME_SIZE as u64 - 1)
        .expect("aligned device range overflow")
        & !(FRAME_SIZE as u64 - 1);
    let root = read_ttbr1() & ADDRESS_MASK;
    for page in (first..aligned_end).step_by(FRAME_SIZE) {
        let virtual_address = phys_to_virt(page);
        map_page(root, virtual_address, page, DEVICE_DATA);
        Aarch64Paging::flush_page(virtual_address);
    }
    phys_to_virt(physical)
}

fn map_ram(root: u64, virtual_base: u64, boot: &BootMemory, skip: Option<u64>) {
    let text_start = virt_to_phys(core::ptr::addr_of!(__kernel_text_start) as u64);
    let text_end = virt_to_phys(core::ptr::addr_of!(__kernel_text_end) as u64);
    assert!(text_end > text_start, "invalid ARM64 kernel text range");

    for range in boot.memory.as_slice() {
        // Match the allocator rule: map only frames wholly contained in RAM.
        // Partial edge frames remain reserved and are not used by the kernel.
        let first = range.start.div_ceil(FRAME_SIZE as u64);
        let end = range.end / FRAME_SIZE as u64;
        for physical in (first..end).map(|frame| frame * FRAME_SIZE as u64) {
            if skip == Some(physical)
                || boot.framebuffer.is_some_and(|fb| fb.contains_frame(physical))
            {
                // The test frame is added explicitly below. Framebuffer frames
                // are added only by the driver's device-memory mapping path;
                // omitting their Normal alias avoids conflicting ARM attributes.
                continue;
            }
            let attributes = if physical >= text_start && physical < text_end {
                NORMAL_CODE
            } else {
                NORMAL_DATA
            };
            map_page(root, virtual_base + physical, physical, attributes);
        }
    }
}

/// Insert one 4 KiB L3 page descriptor, allocating missing L0-L2 descendants.
/// All table frames come from the DTB-backed allocator and are zeroed before
/// any descriptor is published. Duplicate mappings are rejected explicitly.
fn map_page(root: u64, virtual_address: u64, physical_address: u64, attributes: u64) {
    assert_eq!(virtual_address & (FRAME_SIZE as u64 - 1), 0);
    assert_eq!(physical_address & (FRAME_SIZE as u64 - 1), 0);
    assert_eq!(physical_address & !ADDRESS_MASK, 0, "physical address exceeds descriptor format");

    let mut table_physical = root;
    for shift in &LEVEL_SHIFTS[..3] {
        let index = ((virtual_address >> shift) & INDEX_MASK) as usize;
        // SAFETY: every table is a zeroed, page-aligned frame owned by this
        // hierarchy. The early high direct map remains valid until the final
        // high hierarchy replaces it with the same physical-to-virtual aliases.
        let table = unsafe { table_mut(table_physical) };
        let entry = &mut table.entries[index];
        let next = if *entry == 0 {
            let allocated = allocate_table();
            *entry = allocated | DESCRIPTOR_TABLE;
            allocated
        } else {
            assert_eq!(*entry & 0b11, DESCRIPTOR_TABLE, "mapping collides with a block descriptor");
            *entry & ADDRESS_MASK
        };
        table_physical = next;
    }

    let index = ((virtual_address >> LEVEL_SHIFTS[3]) & INDEX_MASK) as usize;
    // SAFETY: the walk above ends at an allocated L3 table.
    let table = unsafe { table_mut(table_physical) };
    let entry = &mut table.entries[index];
    assert_eq!(*entry, 0, "duplicate ARM64 page mapping at {:#x}", virtual_address);
    *entry = physical_address | attributes | DESCRIPTOR_PAGE;
}

fn allocate_table() -> u64 {
    let frame = memory::allocate_frame().expect("out of frames for ARM64 page tables");
    let physical = frame.start_address() as u64;
    assert_eq!(TABLE_SIZE, FRAME_SIZE);
    // SAFETY: the allocator returned exclusive ownership of one writable 4 KiB
    // RAM frame. Its high alias is available in both early and final mappings.
    // Zeroing it creates 512 invalid descriptors without an identity alias.
    unsafe { core::ptr::write_bytes(phys_to_virt(physical) as *mut u8, 0, TABLE_SIZE) };
    physical
}

unsafe fn table_mut(physical: u64) -> &'static mut PageTable {
    assert_eq!(physical & (FRAME_SIZE as u64 - 1), 0);
    // SAFETY: the caller upholds table ownership. Every table frame is covered
    // by the early and final higher-half direct maps, never by a retained
    // identity alias.
    unsafe { &mut *(phys_to_virt(physical) as *mut PageTable) }
}

fn enable_mmu(lower_root: u64, higher_root: u64) {
    // SAFETY: the higher hierarchy contains all currently executing high code,
    // stack, vectors, allocator state, page tables, and the high UART alias. The
    // lower hierarchy is intentionally empty. Barriers order the root swap and
    // invalidate every temporary early translation before further high fetches.
    unsafe {
        core::arch::asm!(
            "msr mair_el1, {mair}",
            "msr tcr_el1, {tcr}",
            "msr ttbr0_el1, {lower}",
            "msr ttbr1_el1, {higher}",
            "isb",
            "tlbi vmalle1",
            "dsb sy",
            "isb",
            mair = in(reg) MAIR_VALUE,
            tcr = in(reg) TCR_VALUE,
            lower = in(reg) lower_root,
            higher = in(reg) higher_root,
            options(nostack)
        );
    }

    // Preserve reset controls other than the two cache enables. P2 enables the
    // MMU without simultaneously enabling instruction or data caches.
    let sctlr = (read_sctlr() & !(SCTLR_C | SCTLR_I)) | SCTLR_M;
    unsafe {
        core::arch::asm!(
            "msr sctlr_el1, {sctlr}",
            "dsb sy",
            "isb",
            sctlr = in(reg) sctlr,
            options(nostack)
        );
    }
}

fn flush_all() {
    // SAFETY: VMALLE1 invalidates EL1 translations for the current VM context;
    // completion and instruction synchronization barriers are architectural.
    unsafe { core::arch::asm!("tlbi vmalle1", "dsb sy", "isb", options(nostack)) };
}

fn read_ttbr0() -> u64 {
    let value: u64;
    unsafe { core::arch::asm!("mrs {value}, ttbr0_el1", value = out(reg) value, options(nomem, nostack)) };
    value
}

fn read_ttbr1() -> u64 {
    let value: u64;
    unsafe { core::arch::asm!("mrs {value}, ttbr1_el1", value = out(reg) value, options(nomem, nostack)) };
    value
}

fn read_mair() -> u64 {
    let value: u64;
    unsafe { core::arch::asm!("mrs {value}, mair_el1", value = out(reg) value, options(nomem, nostack)) };
    value
}

fn read_tcr() -> u64 {
    let value: u64;
    unsafe { core::arch::asm!("mrs {value}, tcr_el1", value = out(reg) value, options(nomem, nostack)) };
    value
}

fn read_sctlr() -> u64 {
    let value: u64;
    unsafe { core::arch::asm!("mrs {value}, sctlr_el1", value = out(reg) value, options(nomem, nostack)) };
    value
}

/// Return the opaque handle of the active user address space.
pub fn current_address_space() -> u64 {
    Aarch64Paging::translation_roots().user
}

/// Return the opaque handle of the active kernel translation root.
pub fn kernel_address_space() -> u64 {
    Aarch64Paging::translation_roots().kernel
}

/// Switch to another user address space while keeping the kernel mapped.
///
/// # Safety
/// The caller must uphold `PagingBackend::switch_user_root`'s contract.
pub unsafe fn switch_address_space(space: u64) {
    unsafe { Aarch64Paging::switch_user_root(space) };
}

/// Replace the kernel translation root managed through TTBR1_EL1.
///
/// # Safety
/// The caller must uphold `PagingBackend::switch_kernel_root`'s contract.
pub unsafe fn switch_kernel_address_space(space: u64) {
    unsafe { Aarch64Paging::switch_kernel_root(space) };
}
