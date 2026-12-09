//! Multiboot2 information structure parsing.
//!
//! GRUB leaves a list of TLV (type-length-value) tags in physical memory and
//! hands us the address in `rdi`. Layout:
//!
//! ```text
//! +----------------------+
//! | u32 total_size       |
//! | u32 reserved         |
//! +----------------------+  <- tags start here, each 8-byte aligned
//! | u32 type | u32 size  |
//! | ... payload ...      |
//! +----------------------+
//! | type = 0, size = 8   |  <- end tag
//! +----------------------+
//!
//! This structure crosses the kernel's trust boundary (it is produced by the
//! bootloader, not by us), so every tag header is bounds-checked against
//! `total_size` before its payload is read: a malformed tag terminates the
//! walk instead of reading past the structure.

/// Tag types we care about (Multiboot2 spec, section 3.6).
pub mod tag_type {
    pub const END: u32 = 0;
    pub const BASIC_MEMINFO: u32 = 4;
    pub const MEMORY_MAP: u32 = 6;
    pub const FRAMEBUFFER: u32 = 8;
    pub const ELF_SECTIONS: u32 = 9;
    pub const ACPI_OLD: u32 = 14; // RSDP v1 (RSDT)
    pub const ACPI_NEW: u32 = 15; // RSDP v2 (XSDT)
}

const TAG_ALIGN: usize = 8;
/// Defensive cap: real Multiboot2 info structures are a few KiB. Anything
/// claiming to be bigger is treated as corruption, not parsed.
const MAX_TOTAL_SIZE: usize = 1024 * 1024;

/// Multiboot2 memory-map entry types (spec, section 3.6.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryRegionKind {
    Available,
    Reserved,
    AcpiReclaimable,
    AcpiNvs,
    BadMemory,
    Unknown(u32),
}

/// A half-open physical address range `[start, end)`.
#[derive(Debug, Clone, Copy)]
pub struct MemoryRegion {
    pub start: u64,
    pub end: u64,
    pub kind: MemoryRegionKind,
}

/// Recorded from the framebuffer tag, used by the Part 4.4 console.
#[derive(Debug, Clone, Copy)]
pub struct FramebufferInfo {
    pub address: u64,
    pub pitch: u32,
    pub width: u32,
    pub height: u32,
    pub bpp: u8,
    /// RGB field positions/sizes (bits), for framebuffer_type == 1 (RGB).
    pub red_pos: u8,
    pub red_size: u8,
    pub green_pos: u8,
    pub green_size: u8,
    pub blue_pos: u8,
    pub blue_size: u8,
}

pub struct MultibootInfo {
    phys_base: usize,
    va_base: usize,
    total_size: usize,
}

impl MultibootInfo {
    /// Validate the header and wrap the structure.
    ///
    /// The structure is always walked through the higher-half direct map
    /// (PHYS_OFFSET + physical), never through the transient identity map —
    /// so iterators keep working after the identity teardown in Part 4.3.
    ///
    /// # Safety
    /// `addr` must be the physical address GRUB passed in `rdi`, pointing to
    /// a readable Multiboot2 info structure that stays valid for as long as
    /// the returned value (or any iterator from it) is used.
    pub unsafe fn new(addr: usize) -> Result<Self, &'static str> {
        if addr == 0 || addr % TAG_ALIGN != 0 {
            return Err("multiboot2 info pointer is null or unaligned");
        }
        let va = crate::memory::phys_to_virt(addr as u64) as usize;
        // SAFETY: caller guarantees the structure is readable; total_size is
        // its first field. Volatile: this memory is not owned by the kernel.
        let total_size = unsafe { core::ptr::read_volatile(va as *const u32) } as usize;
        if total_size < 16 || total_size > MAX_TOTAL_SIZE {
            return Err("multiboot2 total_size is implausible");
        }
        Ok(MultibootInfo { phys_base: addr, va_base: va, total_size })
    }

    /// Physical base (for reserving the structure with the frame allocator).
    pub fn base(&self) -> usize {
        self.phys_base
    }

    pub fn total_size(&self) -> usize {
        self.total_size
    }

    /// Raw tag walk: yields (type, payload VIRTUAL address, payload size).
    pub fn tags(&self) -> TagIter {
        TagIter {
            cursor: self.va_base + 8, // skip total_size + reserved
            end: self.va_base + self.total_size,
        }
    }

    /// Iterator over the memory map (tag type 6). Empty if the tag is absent
    /// or malformed — callers must treat "no regions" as fatal.
    pub fn memory_regions(&self) -> MemoryRegionIter {
        for (typ, payload, size) in self.tags() {
            if typ == tag_type::MEMORY_MAP && size >= 8 {
                // SAFETY: payload..payload+size is inside the validated structure.
                let (entry_size, _entry_version) = unsafe {
                    (
                        core::ptr::read_volatile(payload as *const u32) as usize,
                        core::ptr::read_volatile((payload + 4) as *const u32),
                    )
                };
                // One entry is 24 bytes; entry_size may be larger (future
                // extensions), so we step by entry_size, not by 24.
                if entry_size >= 24 && size - 8 >= entry_size {
                    return MemoryRegionIter {
                        cursor: payload + 8,
                        end: payload + size,
                        entry_size,
                    };
                }
            }
        }
        // Empty iterator (cursor > end).
        MemoryRegionIter { cursor: 1, end: 0, entry_size: 24 }
    }

    /// Tag type 4: legacy mem_lower / mem_upper (KiB). Coarse, but a useful
    /// cross-check against the memory map.
    pub fn basic_memory_info(&self) -> Option<(u32, u32)> {
        for (typ, payload, size) in self.tags() {
            if typ == tag_type::BASIC_MEMINFO && size >= 8 {
                // SAFETY: bounds-checked payload.
                let (lower, upper) = unsafe {
                    (
                        core::ptr::read_volatile(payload as *const u32),
                        core::ptr::read_volatile((payload + 4) as *const u32),
                    )
                };
                return Some((lower, upper));
            }
        }
        None
    }

    /// Tag type 8: framebuffer parameters (present only if the kernel asked
    /// for a video mode in its Multiboot2 header — see the FRAMEBUFFER
    /// variant of boot.asm).
    pub fn framebuffer(&self) -> Option<FramebufferInfo> {
        for (typ, payload, size) in self.tags() {
            if typ == tag_type::FRAMEBUFFER && size >= 21 {
                // SAFETY: bounds-checked payload. Fields are not naturally
                // aligned (u64 followed by u32s), hence read_unaligned.
                let mut info = unsafe {
                    FramebufferInfo {
                        address: core::ptr::read_unaligned(payload as *const u64),
                        pitch: core::ptr::read_unaligned((payload + 8) as *const u32),
                        width: core::ptr::read_unaligned((payload + 12) as *const u32),
                        height: core::ptr::read_unaligned((payload + 16) as *const u32),
                        bpp: core::ptr::read_unaligned((payload + 20) as *const u8),
                        // Defaults for the common 32-bit RGBX layout, used
                        // when the color fields are absent from the tag.
                        red_pos: 16, red_size: 8,
                        green_pos: 8, green_size: 8,
                        blue_pos: 0, blue_size: 8,
                    }
                };
                if size >= 30 {
                    // Spec layout (multiboot2, framebuffer tag): bpp at
                    // +20, type at +21, a RESERVED U16 at +22..23, and the
                    // RGB field descriptor at +24..+30. (Reading the
                    // fields from +22 — an earlier version of this code —
                    // silently shifted everything two bytes: red became
                    // (0, 0), and "white" console text composed to
                    // 0xFFFF00. The glyph self-tests never caught it —
                    // they assert px != 0, not the hue; the 6.11 XRGB8888
                    // hand-off gate did.)
                    // SAFETY: bounds-checked above.
                    unsafe {
                        info.red_pos = core::ptr::read_unaligned((payload + 24) as *const u8);
                        info.red_size = core::ptr::read_unaligned((payload + 25) as *const u8);
                        info.green_pos = core::ptr::read_unaligned((payload + 26) as *const u8);
                        info.green_size = core::ptr::read_unaligned((payload + 27) as *const u8);
                        info.blue_pos = core::ptr::read_unaligned((payload + 28) as *const u8);
                        info.blue_size = core::ptr::read_unaligned((payload + 29) as *const u8);
                    }
                }
                return Some(info);
            }
        }
        None
    }

    /// Tags 14/15: a COPY of the ACPI RSDP embedded in the tag payload.
    /// Returns the payload's virtual address (valid via the direct map).
    /// Prefers the v2 (XSDT) variant when both are present.
    pub fn acpi_rsdp(&self) -> Option<usize> {
        self.find_tag_payload(tag_type::ACPI_NEW)
            .or_else(|| self.find_tag_payload(tag_type::ACPI_OLD))
    }

    fn find_tag_payload(&self, typ: u32) -> Option<usize> {
        for (t, payload, _size) in self.tags() {
            if t == typ {
                return Some(payload);
            }
        }
        None
    }

    /// Tag type 9: ELF section headers of the kernel image. We use them to
    /// compute the exact physical range the kernel occupies, so the frame
    /// allocator can reserve it. Sections flagged SHF_ALLOC with a nonzero
    /// address are the ones actually loaded.
    pub fn kernel_image_range(&self) -> Option<(u64, u64)> {
        const SHF_ALLOC: u64 = 0x2;
        const ELF64_SHDR_SIZE: usize = 64;
        for (typ, payload, size) in self.tags() {
            if typ != tag_type::ELF_SECTIONS || size < 12 {
                continue;
            }
            // SAFETY: bounds-checked payload.
            let (num, entsize, _shndx) = unsafe {
                (
                    core::ptr::read_volatile(payload as *const u32) as usize,
                    core::ptr::read_volatile((payload + 4) as *const u32) as usize,
                    core::ptr::read_volatile((payload + 8) as *const u32),
                )
            };
            if entsize < ELF64_SHDR_SIZE {
                continue;
            }
            let payload_end = payload + size;
            let mut start = u64::MAX;
            let mut end = 0u64;
            for i in 0..num {
                let sh = payload + 12 + i * entsize;
                if sh + ELF64_SHDR_SIZE > payload_end {
                    break; // stay inside the tag, whatever `num` claims
                }
                // SAFETY: bounds-checked above. Elf64_Shdr field offsets:
                // sh_flags @ 8, sh_addr @ 16, sh_size @ 32.
                let (flags, addr, sh_size) = unsafe {
                    (
                        core::ptr::read_unaligned((sh + 8) as *const u64),
                        core::ptr::read_unaligned((sh + 16) as *const u64),
                        core::ptr::read_unaligned((sh + 32) as *const u64),
                    )
                };
                if flags & SHF_ALLOC != 0 && addr != 0 && sh_size != 0 {
                    start = start.min(addr);
                    end = end.max(addr + sh_size);
                }
            }
            if start != u64::MAX {
                return Some((start, end));
            }
        }
        None
    }

    /// Like `kernel_image_range`, but converts section addresses to the
    /// PHYSICAL range the loaded image occupies. Needed since Part 4.3:
    /// kernel sections are linked in the higher half (VMA = PHYS_OFFSET +
    /// LMA), while the boot sections are linked low — the raw ELF addresses
    /// mix both spaces and must be normalized before the frame allocator
    /// can reserve the image.
    pub fn kernel_physical_range(&self) -> Option<(u64, u64)> {
        const SHF_ALLOC: u64 = 0x2;
        const ELF64_SHDR_SIZE: usize = 64;
        let phys_offset = crate::memory::PHYS_OFFSET;
        for (typ, payload, size) in self.tags() {
            if typ != tag_type::ELF_SECTIONS || size < 12 {
                continue;
            }
            // SAFETY: bounds-checked payload.
            let (num, entsize, _shndx) = unsafe {
                (
                    core::ptr::read_volatile(payload as *const u32) as usize,
                    core::ptr::read_volatile((payload + 4) as *const u32) as usize,
                    core::ptr::read_volatile((payload + 8) as *const u32),
                )
            };
            if entsize < ELF64_SHDR_SIZE {
                continue;
            }
            let payload_end = payload + size;
            let mut start = u64::MAX;
            let mut end = 0u64;
            for i in 0..num {
                let sh = payload + 12 + i * entsize;
                if sh + ELF64_SHDR_SIZE > payload_end {
                    break;
                }
                // SAFETY: bounds-checked above. Elf64_Shdr: sh_flags @ 8,
                // sh_addr @ 16, sh_size @ 32.
                let (flags, addr, sh_size) = unsafe {
                    (
                        core::ptr::read_unaligned((sh + 8) as *const u64),
                        core::ptr::read_unaligned((sh + 16) as *const u64),
                        core::ptr::read_unaligned((sh + 32) as *const u64),
                    )
                };
                if flags & SHF_ALLOC != 0 && addr != 0 && sh_size != 0 {
                    // Higher-half kernel sections -> their physical location;
                    // low boot sections are already physical.
                    let phys = if addr >= phys_offset { addr - phys_offset } else { addr };
                    start = start.min(phys);
                    end = end.max(phys + sh_size);
                }
            }
            if start != u64::MAX {
                return Some((start, end));
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Iterators
// ---------------------------------------------------------------------------

pub struct TagIter {
    cursor: usize,
    end: usize,
}

impl Iterator for TagIter {
    /// (tag type, payload address, payload size in bytes)
    type Item = (u32, usize, usize);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            // Not even room for a tag header -> stop.
            if self.cursor + 8 > self.end {
                return None;
            }
            // SAFETY: cursor+8 <= end, inside the validated structure.
            let (typ, size) = unsafe {
                (
                    core::ptr::read_volatile(self.cursor as *const u32),
                    core::ptr::read_volatile((self.cursor + 4) as *const u32) as usize,
                )
            };
            // Malformed size (too small, or running past total_size) -> stop
            // rather than read out of bounds.
            if size < 8 || self.cursor + size > self.end {
                return None;
            }
            let payload = self.cursor + 8;
            let payload_size = size - 8;
            self.cursor = align_up(self.cursor + size, TAG_ALIGN);
            if typ == tag_type::END {
                return None;
            }
            return Some((typ, payload, payload_size));
        }
    }
}

pub struct MemoryRegionIter {
    cursor: usize,
    end: usize,
    entry_size: usize,
}

impl Iterator for MemoryRegionIter {
    type Item = MemoryRegion;

    fn next(&mut self) -> Option<MemoryRegion> {
        if self.cursor + self.entry_size > self.end {
            return None;
        }
        // SAFETY: bounds-checked above. Entry layout (spec 3.6.8):
        // u64 base_addr | u64 length | u32 type | u32 reserved.
        let (start, length, kind) = unsafe {
            (
                core::ptr::read_unaligned(self.cursor as *const u64),
                core::ptr::read_unaligned((self.cursor + 8) as *const u64),
                core::ptr::read_unaligned((self.cursor + 16) as *const u32),
            )
        };
        self.cursor += self.entry_size;
        let kind = match kind {
            1 => MemoryRegionKind::Available,
            2 => MemoryRegionKind::Reserved,
            3 => MemoryRegionKind::AcpiReclaimable,
            4 => MemoryRegionKind::AcpiNvs,
            5 => MemoryRegionKind::BadMemory,
            other => MemoryRegionKind::Unknown(other),
        };
        Some(MemoryRegion { start, end: start + length, kind })
    }
}

const fn align_up(addr: usize, align: usize) -> usize {
    (addr + align - 1) & !(align - 1)
}
