//! ACPI table discovery and MADT parsing — the foundation for APIC-based
//! interrupt routing.
//!
//! Everything here is hand-rolled (no `acpi` crate):
//!
//! 1. Find the RSDP ("Root System Description Pointer"): scan the legacy
//!    search area first (physical 0xE0000..0x100000, 16-byte aligned, the
//!    "EBDA tail + BIOS ROM" region), then fall back to the Multiboot2
//!    ACPI tags (14 = v1 copy, 15 = v2 copy) GRUB can hand us directly.
//! 2. Validate checksums: every ACPI table's bytes must sum to 0 mod 256.
//!    A table that fails validation is firmware garbage and must not be
//!    trusted — better to stay on the PIC than to route IRQs through a
//!    mis-parsed IOAPIC.
//! 3. Walk the RSDT (u32 pointers) or XSDT (u64 pointers, ACPI >= 2.0) for
//!    the "APIC" signature = MADT.
//! 4. Parse MADT records: type 0 (LAPIC), 1 (I/O APIC), 2 (Interrupt Source
//!    Override), 4 (LAPIC NMI), 5 (64-bit LAPIC address override).
//!
//! All table reads go through the direct map (`phys_to_virt`), so this works
//! identically before and after the bootstrap identity map is torn down.

use crate::memory::phys_to_virt;
use crate::multiboot::MultibootInfo;
use alloc::vec::Vec;

// ---------------------------------------------------------------------------
// Parsed data
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct IoApicInfo {
    pub id: u8,
    /// Physical MMIO base of the I/O APIC's register window.
    pub address: u64,
    /// Global System Interrupt number this I/O APIC's pin 0 corresponds to.
    pub gsi_base: u32,
}

/// Interrupt Source Override (MADT type 2): "ISA IRQ `source` is actually
/// wired to GSI `gsi`, with non-default polarity/trigger in `flags`".
/// The classic example: the 8259 IRQ0 timer is often overridden to GSI 2.
#[derive(Debug, Clone, Copy)]
pub struct IsoInfo {
    pub bus: u8,
    pub source: u8,
    pub gsi: u32,
    /// Bits 0-1 polarity (0/1 = active high, 3 = active low),
    /// bits 2-3 trigger (0/1 = edge, 3 = level).
    pub flags: u16,
}

#[derive(Debug)]
pub struct MadtInfo {
    /// LAPIC MMIO base after applying any type-5 override. Almost always
    /// 0xFEE0_0000; the override exists for firmware that moved it.
    pub lapic_phys: u64,
    /// PCAT_COMPAT flag: the machine also has a legacy 8259 PIC pair.
    /// (We keep the PIC remapped and masked as a fallback path.)
    pub pcat_compat: bool,
    /// Number of enabled LAPIC records (type 0 with the enabled bit set).
    pub lapic_count: usize,
    pub ioapics: Vec<IoApicInfo>,
    pub isos: Vec<IsoInfo>,
    /// LAPIC NMI records (type 4), counted for diagnostics.
    pub lapic_nmi_count: usize,
}

impl MadtInfo {
    /// The ISO applying to ISA IRQ `source`, if firmware declared one.
    pub fn iso_for(&self, source: u8) -> Option<&IsoInfo> {
        self.isos.iter().find(|iso| iso.source == source)
    }

    /// Resolve an ISA IRQ to (GSI, flags), honoring overrides. Default when
    /// no ISO exists: GSI == IRQ, active-high edge-triggered (flags 0).
    pub fn resolve_isa_irq(&self, source: u8) -> (u32, u16) {
        match self.iso_for(source) {
            Some(iso) => (iso.gsi, iso.flags),
            None => (source as u32, 0),
        }
    }
}

#[derive(Debug)]
pub struct AcpiInfo {
    pub madt: MadtInfo,
    /// Where the RSDP came from — printed during boot for diagnostics.
    pub rsdp_source: &'static str,
    pub revision: u8,
}

/// Written once by `init` before interrupts are enabled, read-only after.
static mut ACPI: Option<AcpiInfo> = None;

/// The parsed MADT, if ACPI initialization succeeded.
pub fn madt() -> Option<&'static MadtInfo> {
    // SAFETY: ACPI is written exactly once in init() while single-threaded
    // (pre-sti) and never mutated afterwards; reads are therefore race-free.
    unsafe { (&*(&raw const ACPI)).as_ref().map(|info| &info.madt) }
}

// ---------------------------------------------------------------------------
// Unaligned little-endian reads through the direct map
// ---------------------------------------------------------------------------
// BIOS tables are not guaranteed to be naturally aligned, so every field is
// read with read_unaligned; a repr(C) struct reference would risk UB.

fn rd_u8(va: usize, off: usize) -> u8 {
    // SAFETY: callers guarantee [va, va+off+size) is a mapped table range.
    unsafe { ((va + off) as *const u8).read_unaligned() }
}
fn rd_u16(va: usize, off: usize) -> u16 {
    // SAFETY: see rd_u8.
    unsafe { ((va + off) as *const u16).read_unaligned() }
}
fn rd_u32(va: usize, off: usize) -> u32 {
    // SAFETY: see rd_u8.
    unsafe { ((va + off) as *const u32).read_unaligned() }
}
fn rd_u64(va: usize, off: usize) -> u64 {
    // SAFETY: see rd_u8.
    unsafe { ((va + off) as *const u64).read_unaligned() }
}

/// ACPI checksum: all bytes of the structure must sum to 0 (mod 256).
fn checksum_ok(va: usize, len: usize) -> bool {
    let mut sum: u8 = 0;
    for i in 0..len {
        sum = sum.wrapping_add(rd_u8(va, i));
    }
    sum == 0
}

// ---------------------------------------------------------------------------
// RSDP
// ---------------------------------------------------------------------------

struct Rsdp {
    revision: u8,
    rsdt_phys: u32,
    xsdt_phys: Option<u64>,
}

/// Validate an RSDP at virtual address `va` and extract its fields.
/// Returns Err if the signature or either checksum fails.
fn parse_rsdp(va: usize) -> Result<Rsdp, &'static str> {
    // Signature: "RSD PTR " (note the trailing space).
    for (i, b) in b"RSD PTR ".iter().enumerate() {
        if rd_u8(va, i) != *b {
            return Err("RSDP signature mismatch");
        }
    }
    // v1 covers the first 20 bytes.
    if !checksum_ok(va, 20) {
        return Err("RSDP v1 checksum failed");
    }
    let revision = rd_u8(va, 15);
    let rsdt_phys = rd_u32(va, 16);
    let xsdt_phys = if revision >= 2 {
        let length = rd_u32(va, 20);
        if length < 36 {
            return Err("RSDP v2 length too small");
        }
        if !checksum_ok(va, length as usize) {
            return Err("RSDP extended checksum failed");
        }
        Some(rd_u64(va, 24))
    } else {
        None
    };
    Ok(Rsdp { revision, rsdt_phys, xsdt_phys })
}

/// Legacy search area: physical 0xE0000..0x100000 (EBDA tail / BIOS area),
/// 16-byte aligned anchors. This is where QEMU/SeaBIOS actually puts it.
fn scan_legacy_area() -> Option<usize> {
    const START: usize = 0xE_0000;
    const END: usize = 0x10_0000;
    let mut phys = START;
    while phys < END {
        let va = phys_to_virt(phys as u64) as usize;
        if parse_rsdp(va).is_ok() {
            return Some(va);
        }
        phys += 16;
    }
    None
}

// ---------------------------------------------------------------------------
// SDT walking
// ---------------------------------------------------------------------------

/// Length of a System Description Table from its header, sanity-checked.
fn sdt_length(va: usize) -> Option<usize> {
    let len = rd_u32(va, 4) as usize;
    // A valid SDT header is 36 bytes; cap at 64 KiB so a garbage "length"
    // field can't send the checksum loop walking megabytes of firmware ROM.
    if (36..=0x1_0000).contains(&len) {
        Some(len)
    } else {
        None
    }
}

fn sdt_signature_matches(va: usize, sig: &[u8; 4]) -> bool {
    (0..4).all(|i| rd_u8(va, i) == sig[i])
}

/// Validate signature + checksum of the SDT at `va`; return its length.
fn sdt_valid(va: usize, sig: &[u8; 4]) -> Option<usize> {
    if !sdt_signature_matches(va, sig) {
        return None;
    }
    let len = sdt_length(va)?;
    if checksum_ok(va, len) {
        Some(len)
    } else {
        None
    }
}

/// Locate the MADT ("APIC" signature) via the XSDT when available (ACPI
/// >= 2.0, 64-bit pointers), else the RSDT (32-bit pointers).
fn find_madt(rsdp: &Rsdp) -> Option<usize> {
    if let Some(xsdt_phys) = rsdp.xsdt_phys {
        let xsdt = phys_to_virt(xsdt_phys) as usize;
        if let Some(len) = sdt_valid(xsdt, b"XSDT") {
            let entries = (len - 36) / 8;
            for i in 0..entries {
                let entry_phys = rd_u64(xsdt, 36 + i * 8);
                if entry_phys == 0 {
                    continue;
                }
                let va = phys_to_virt(entry_phys) as usize;
                if sdt_valid(va, b"APIC").is_some() {
                    return Some(va);
                }
            }
        }
    }
    let rsdt = phys_to_virt(rsdp.rsdt_phys as u64) as usize;
    let len = sdt_valid(rsdt, b"RSDT")?;
    let entries = (len - 36) / 4;
    for i in 0..entries {
        let entry_phys = rd_u32(rsdt, 36 + i * 4);
        if entry_phys == 0 {
            continue;
        }
        let va = phys_to_virt(entry_phys as u64) as usize;
        if sdt_valid(va, b"APIC").is_some() {
            return Some(va);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// MADT parsing
// ---------------------------------------------------------------------------

fn parse_madt(va: usize, len: usize) -> MadtInfo {
    let lapic_phys = rd_u32(va, 36) as u64;
    let flags = rd_u32(va, 40);
    let mut info = MadtInfo {
        lapic_phys,
        pcat_compat: flags & 1 != 0,
        lapic_count: 0,
        ioapics: Vec::new(),
        isos: Vec::new(),
        lapic_nmi_count: 0,
    };

    // Variable-length records start at offset 44. Each is (type u8, length
    // u8, payload...). Lengths are bounds-checked against the table so a
    // corrupt record can truncate parsing but never read out of bounds.
    let mut off = 44usize;
    while off + 2 <= len {
        let rec_type = rd_u8(va, off);
        let rec_len = rd_u8(va, off + 1) as usize;
        if rec_len < 2 || off + rec_len > len {
            break;
        }
        match rec_type {
            // Processor Local APIC. flags bit 0: processor is enabled.
            0 if rec_len >= 8 => {
                if rd_u32(va, off + 4) & 1 != 0 {
                    info.lapic_count += 1;
                }
            }
            // I/O APIC.
            1 if rec_len >= 12 => {
                info.ioapics.push(IoApicInfo {
                    id: rd_u8(va, off + 2),
                    address: rd_u32(va, off + 4) as u64,
                    gsi_base: rd_u32(va, off + 8),
                });
            }
            // Interrupt Source Override.
            2 if rec_len >= 10 => {
                info.isos.push(IsoInfo {
                    bus: rd_u8(va, off + 2),
                    source: rd_u8(va, off + 3),
                    gsi: rd_u32(va, off + 4),
                    flags: rd_u16(va, off + 8),
                });
            }
            // Local APIC NMI source.
            4 => info.lapic_nmi_count += 1,
            // Local APIC Address Override: 64-bit LAPIC base.
            5 if rec_len >= 12 => {
                info.lapic_phys = rd_u64(va, off + 4);
            }
            _ => {}
        }
        off += rec_len;
    }
    info
}

// ---------------------------------------------------------------------------
// Public interface
// ---------------------------------------------------------------------------

/// Discover and validate the RSDP, find and parse the MADT, and publish the
/// result via `madt()`. Must be called after memory + heap init (uses the
/// direct map and `Vec`) and before `sti` (writes the global).
pub fn init(mbi: &MultibootInfo) -> Result<(), &'static str> {
    // Legacy scan first (that's where SeaBIOS really puts the RSDP; it also
    // proves our checksum machinery), Multiboot2 tag copy as fallback.
    let (rsdp_va, source) = match scan_legacy_area() {
        Some(va) => (va, "legacy 0xE0000 scan"),
        None => match mbi.acpi_rsdp() {
            Some(va) => (va, "multiboot2 tag"),
            None => return Err("RSDP not found"),
        },
    };
    let rsdp = parse_rsdp(rsdp_va)?; // tag copy still needs validation
    let madt_va = find_madt(&rsdp).ok_or("MADT (APIC table) not found")?;
    let len = sdt_length(madt_va).ok_or("MADT length invalid")?;
    let madt = parse_madt(madt_va, len);
    if madt.ioapics.is_empty() {
        return Err("MADT lists no I/O APIC");
    }
    if madt.lapic_count == 0 {
        return Err("MADT lists no enabled LAPIC");
    }

    // SAFETY: single-threaded init path, interrupts not yet enabled; this is
    // the only write to ACPI and happens before any reader can run.
    unsafe {
        ACPI = Some(AcpiInfo { madt, rsdp_source: source, revision: rsdp.revision });
    }
    Ok(())
}

/// Boot diagnostics for the summary line.
pub fn rsdp_source() -> &'static str {
    // SAFETY: read-only after init (see madt()).
    unsafe { (&*(&raw const ACPI)).as_ref().map_or("none", |i| i.rsdp_source) }
}

pub fn revision() -> u8 {
    // SAFETY: read-only after init (see madt()).
    unsafe { (&*(&raw const ACPI)).as_ref().map_or(0, |i| i.revision) }
}
