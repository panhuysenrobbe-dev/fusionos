//! Validated, allocation-free parsing of the firmware Device Tree Blob.
//!
//! Boot memory is decoded from root `memory` nodes, `/memreserve/` entries,
//! `/reserved-memory` child ranges, and an optional initramfs in `/chosen`.
//! One validated XRGB8888 `simple-framebuffer` is retained and reserved. One
//! enabled `qcom,msm-uartdm` extent is retained for early platform serial.
//! The parser never follows external references and never allocates. Every
//! offset and length is checked against the DTB header's declared total size
//! before it is dereferenced.

/// FDT header magic, stored big-endian at byte offset zero.
const FDT_MAGIC: u32 = 0xd00d_feed;
const FDT_HEADER_SIZE: usize = 40;
const MAX_DTB_SIZE: usize = 16 * 1024 * 1024;

const FDT_BEGIN_NODE: u32 = 1;
const FDT_END_NODE: u32 = 2;
const FDT_PROP: u32 = 3;
const FDT_NOP: u32 = 4;
const FDT_END: u32 = 9;

pub const MAX_MEMORY_REGIONS: usize = 8;
pub const MAX_RESERVED_RANGES: usize = 32;
const MAX_NODE_DEPTH: usize = 32;

/// A half-open physical byte range `[start, end)`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PhysicalRange {
    pub start: u64,
    pub end: u64,
}

impl PhysicalRange {
    pub const EMPTY: Self = Self { start: 0, end: 0 };

    pub const fn size(self) -> u64 {
        self.end - self.start
    }
}

/// Fixed-capacity range storage suitable for early `no_std` boot.
pub struct RangeList<const N: usize> {
    ranges: [PhysicalRange; N],
    len: usize,
}

impl<const N: usize> RangeList<N> {
    const fn new() -> Self {
        Self { ranges: [PhysicalRange::EMPTY; N], len: 0 }
    }

    fn push(&mut self, range: PhysicalRange) -> Result<(), DtbError> {
        if self.len == N {
            return Err(DtbError::TooManyRanges);
        }
        self.ranges[self.len] = range;
        self.len += 1;
        Ok(())
    }

    pub fn as_slice(&self) -> &[PhysicalRange] {
        &self.ranges[..self.len]
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// Present ranges in the neutral form consumed by the frame allocator.
    pub fn available_ranges(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.as_slice().iter().map(|range| (range.start, range.end))
    }
}

/// Pixel encoding retained from a `simple-framebuffer` node.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FramebufferFormat {
    /// Little-endian 32-bit XRGB, matching the compositor's 0x00RRGGBB pixels.
    X8R8G8B8,
}

/// Validated geometry and physical extent of one simple framebuffer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SimpleFramebuffer {
    pub address: u64,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: FramebufferFormat,
}

impl SimpleFramebuffer {
    pub const fn range(self) -> PhysicalRange {
        PhysicalRange { start: self.address, end: self.address + self.size }
    }

    /// Exclude the Normal-cacheable direct-map alias before this range is
    /// explicitly mapped as device memory by the framebuffer driver.
    pub fn contains_frame(self, physical: u64) -> bool {
        physical < self.address + self.size && physical + 4096 > self.address
    }
}

/// One enabled Qualcomm UARTDM extent discovered in firmware's DTB.
///
/// The compatible string is intentionally not generalized: this structure is
/// emitted only for `qcom,msm-uartdm`, whose register interface is implemented
/// by the SDM845 platform module. Other UART types do not match this backend.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SerialDevice {
    pub address: u64,
    pub size: u64,
}

/// One physical MMIO extent decoded from a display node's `reg` property.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MmioExtent {
    pub address: u64,
    pub size: u64,
}

/// The two register windows required by a `qcom,sdm845-dpu` node.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DpuDevice {
    pub mdp: MmioExtent,
    pub vbif: MmioExtent,
}

/// Enabled display blocks discovered in firmware's Device Tree.
///
/// Addresses are data, not permission to access hardware. In particular, a
/// disabled parent MDSS leaves an incomplete topology and therefore selects
/// the simple-framebuffer fallback even if a child DPU node remains enabled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DisplayTopology {
    pub mdss: Option<MmioExtent>,
    pub dpu: Option<DpuDevice>,
    pub dsi: [Option<MmioExtent>; 2],
}

impl DisplayTopology {
    pub const EMPTY: Self = Self { mdss: None, dpu: None, dsi: [None, None] };

    /// A usable skeleton needs MDSS, DPU+VBIF, and at least one DSI controller.
    pub fn is_complete(&self) -> bool {
        self.mdss.is_some() && self.dpu.is_some() && self.dsi[0].is_some()
    }
}

/// Memory and optional platform-device facts retained after parsing.
pub struct BootMemory {
    pub memory: RangeList<MAX_MEMORY_REGIONS>,
    pub reserved: RangeList<MAX_RESERVED_RANGES>,
    pub framebuffer: Option<SimpleFramebuffer>,
    pub serial: Option<SerialDevice>,
    pub display: DisplayTopology,
    pub total_size: usize,
}

/// Explicit parse failures; malformed firmware data must not cause silent
/// truncation or an out-of-bounds physical read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DtbError {
    NullAddress,
    MisalignedAddress,
    BadMagic(u32),
    UnsupportedVersion(u32),
    InvalidTotalSize,
    OffsetOverflow,
    StructureOutOfBounds,
    StringsOutOfBounds,
    ReserveMapOutOfBounds,
    UnterminatedReserveMap,
    InvalidToken(u32),
    UnterminatedNodeName,
    UnterminatedPropertyName,
    PropertyOutOfBounds,
    NodeDepthOverflow,
    UnbalancedNodes,
    MissingRootNode,
    InvalidCellCount(u32),
    InvalidCellProperty,
    InvalidRegLength,
    AddressOverflow,
    TooManyRanges,
    IncompleteInitrdRange,
    IncompleteFramebuffer,
    InvalidFramebufferGeometry,
    UnsupportedFramebufferFormat,
    FramebufferTooLarge,
    MultipleFramebuffers,
    IncompleteSerial,
    InvalidSerialGeometry,
    MultipleSerialDevices,
    IncompleteDisplay,
    InvalidDisplayGeometry,
    MultipleDisplayDevices,
    MissingMemory,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum NodeKind {
    Root,
    Memory,
    ReservedMemory,
    ReservedRange,
    Chosen,
    Other,
}

#[derive(Clone, Copy)]
struct NodeContext {
    kind: NodeKind,
    address_cells: u32,
    size_cells: u32,
}

impl NodeContext {
    const ROOT: Self = Self {
        kind: NodeKind::Root,
        address_cells: 2,
        size_cells: 2,
    };
}

/// Properties are allowed in any order, so collect every node's display fields
/// until its closing token and retain it only when compatible matches.
struct FramebufferBuilder {
    compatible: bool,
    address: Option<u64>,
    size: Option<u64>,
    width: Option<u32>,
    height: Option<u32>,
    stride: Option<u32>,
    format: Option<FramebufferFormat>,
    unsupported_format: bool,
}

impl FramebufferBuilder {
    const EMPTY: Self = Self {
        compatible: false,
        address: None,
        size: None,
        width: None,
        height: None,
        stride: None,
        format: None,
        unsupported_format: false,
    };

    fn clear(&mut self) {
        // Field-wise reset avoids a large struct copy in early ARM64 code,
        // where Advanced SIMD/FP registers are deliberately not enabled.
        self.compatible = false;
        self.address = None;
        self.size = None;
        self.width = None;
        self.height = None;
        self.stride = None;
        self.format = None;
        self.unsupported_format = false;
    }

    fn finish(&self) -> Result<SimpleFramebuffer, DtbError> {
        if self.unsupported_format {
            return Err(DtbError::UnsupportedFramebufferFormat);
        }
        let (Some(address), Some(size), Some(width), Some(height), Some(stride), Some(format)) = (
            self.address,
            self.size,
            self.width,
            self.height,
            self.stride,
            self.format,
        ) else {
            return Err(DtbError::IncompleteFramebuffer);
        };
        let line_bytes = width.checked_mul(4).ok_or(DtbError::InvalidFramebufferGeometry)?;
        if width == 0 || height == 0 || stride < line_bytes || size == 0 {
            return Err(DtbError::InvalidFramebufferGeometry);
        }
        let required = (stride as u64)
            .checked_mul((height - 1) as u64)
            .and_then(|rows| rows.checked_add(line_bytes as u64))
            .ok_or(DtbError::AddressOverflow)?;
        if size < required {
            return Err(DtbError::InvalidFramebufferGeometry);
        }
        // This bound also prevents a malformed node from requesting millions of
        // page-table allocations during early boot. It accommodates 1080x2340.
        if size > 64 * 1024 * 1024 {
            return Err(DtbError::FramebufferTooLarge);
        }
        address.checked_add(size).ok_or(DtbError::AddressOverflow)?;
        Ok(SimpleFramebuffer { address, size, width, height, stride, format })
    }
}

/// Collect one node's UART properties in any order. Disabled or malformed
/// non-UART nodes are ignored; an enabled matching UART must be fully valid.
struct SerialBuilder {
    compatible: bool,
    disabled: bool,
    address: Option<u64>,
    size: Option<u64>,
}

impl SerialBuilder {
    const EMPTY: Self = Self {
        compatible: false,
        disabled: false,
        address: None,
        size: None,
    };

    fn clear(&mut self) {
        self.compatible = false;
        self.disabled = false;
        self.address = None;
        self.size = None;
    }

    fn finish(&self) -> Result<Option<SerialDevice>, DtbError> {
        if self.disabled {
            return Ok(None);
        }
        let (Some(address), Some(size)) = (self.address, self.size) else {
            return Err(DtbError::IncompleteSerial);
        };
        // The reset trampoline's early device alias covers physical 0..1 GiB.
        // Reject a node outside that window rather than touching an unmapped
        // register before the final paging code can install a device mapping.
        let end = address.checked_add(size).ok_or(DtbError::AddressOverflow)?;
        if address & 0xfff != 0 || !(0x80..=4096).contains(&size) || end > 0x4000_0000 {
            return Err(DtbError::InvalidSerialGeometry);
        }
        Ok(Some(SerialDevice { address, size }))
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum DisplayNodeKind {
    None,
    Mdss,
    Dpu,
    Dsi,
}

enum ParsedDisplayNode {
    Mdss(MmioExtent),
    Dpu(DpuDevice),
    Dsi(MmioExtent),
}

/// Collect the enabled SDM845 display nodes without dereferencing their MMIO.
#[derive(Clone, Copy)]
struct DisplayBuilder {
    kind: DisplayNodeKind,
    disabled: bool,
    extents: [MmioExtent; 2],
    extent_count: usize,
    invalid_reg: bool,
}

impl DisplayBuilder {
    const EMPTY: Self = Self {
        kind: DisplayNodeKind::None,
        disabled: false,
        extents: [MmioExtent { address: 0, size: 0 }; 2],
        extent_count: 0,
        invalid_reg: false,
    };

    #[inline(never)]
    fn clear(&mut self) {
        // Keep this as explicit scalar state resets. Assigning the whole 48-byte
        // builder makes LLVM emit Q-register stores before Advanced SIMD/FP is
        // enabled by the AArch64 reset trampoline.
        self.kind = DisplayNodeKind::None;
        self.disabled = false;
        self.extents[0].address = 0;
        self.extents[0].size = 0;
        self.extents[1].address = 0;
        self.extents[1].size = 0;
        self.extent_count = 0;
        self.invalid_reg = false;
    }

    fn finish(&self) -> Result<Option<ParsedDisplayNode>, DtbError> {
        if self.kind == DisplayNodeKind::None || self.disabled {
            return Ok(None);
        }
        if self.invalid_reg {
            return Err(DtbError::IncompleteDisplay);
        }
        let expected = if self.kind == DisplayNodeKind::Dpu { 2 } else { 1 };
        if self.extent_count != expected {
            return Err(DtbError::IncompleteDisplay);
        }
        for extent in self.extents[..expected].iter() {
            let end = extent.address.checked_add(extent.size).ok_or(DtbError::AddressOverflow)?;
            if extent.address & 0xfff != 0 || extent.size < 0x400 || end <= extent.address {
                return Err(DtbError::InvalidDisplayGeometry);
            }
        }
        let first = self.extents[0];
        Ok(Some(match self.kind {
            DisplayNodeKind::Mdss => ParsedDisplayNode::Mdss(first),
            DisplayNodeKind::Dpu => ParsedDisplayNode::Dpu(DpuDevice {
                mdp: first,
                vbif: self.extents[1],
            }),
            DisplayNodeKind::Dsi => ParsedDisplayNode::Dsi(first),
            DisplayNodeKind::None => return Ok(None),
        }))
    }
}

// Early DTB parsing is single-core and non-reentrant. Static scratch avoids a
// runtime large-struct initialization, for which LLVM can emit SIMD registers
// before the kernel has enabled Advanced SIMD/FP at EL1.
static mut FRAMEBUFFER_BUILDER: FramebufferBuilder = FramebufferBuilder::EMPTY;
static mut SERIAL_BUILDER: SerialBuilder = SerialBuilder::EMPTY;
static mut DISPLAY_BUILDERS: [DisplayBuilder; MAX_NODE_DEPTH] =
    [DisplayBuilder::EMPTY; MAX_NODE_DEPTH];

struct Parser {
    base: usize,
    total_size: usize,
    struct_start: usize,
    struct_end: usize,
    strings_start: usize,
    strings_end: usize,
    reserve_cursor: usize,
    info: BootMemory,
}

/// Parse and retain all P2 memory information from a DTB.
///
/// # Safety
/// `base` must be the physical DTB pointer supplied by firmware. The first
/// 40 bytes must be readable; after a valid header is found, the declared
/// total image must remain readable for the duration of this call. Early boot
/// uses the pointer directly because the MMU is not enabled yet.
pub unsafe fn parse(base: usize) -> Result<BootMemory, DtbError> {
    if base == 0 {
        return Err(DtbError::NullAddress);
    }
    if base & 7 != 0 {
        return Err(DtbError::MisalignedAddress);
    }

    // Read the fixed header through the same checked helpers as the body. The
    // initial Parser limits reads to the header until total_size is validated.
    let mut parser = Parser {
        base,
        total_size: FDT_HEADER_SIZE,
        struct_start: 0,
        struct_end: 0,
        strings_start: 0,
        strings_end: 0,
        reserve_cursor: 0,
        info: BootMemory {
            memory: RangeList::new(),
            reserved: RangeList::new(),
            framebuffer: None,
            serial: None,
            display: DisplayTopology::EMPTY,
            total_size: 0,
        },
    };
    if parser.read_u32(0)? != FDT_MAGIC {
        return Err(DtbError::BadMagic(parser.read_u32(0)?));
    }

    let total_size = parser.read_u32(4)? as usize;
    if !(FDT_HEADER_SIZE..=MAX_DTB_SIZE).contains(&total_size) {
        return Err(DtbError::InvalidTotalSize);
    }
    parser.total_size = total_size;
    parser.info.total_size = total_size;

    let struct_offset = parser.read_u32(8)? as usize;
    let strings_offset = parser.read_u32(12)? as usize;
    let reserve_offset = parser.read_u32(16)? as usize;
    let version = parser.read_u32(20)?;
    let last_compatible_version = parser.read_u32(24)?;
    if version < 16 || last_compatible_version > 17 {
        return Err(DtbError::UnsupportedVersion(version));
    }
    let struct_size = parser.read_u32(36)? as usize;
    let strings_size = parser.read_u32(32)? as usize;

    parser.struct_start = struct_offset;
    parser.struct_end = checked_end(struct_offset, struct_size, total_size)
        .ok_or(DtbError::StructureOutOfBounds)?;
    parser.strings_start = strings_offset;
    parser.strings_end = checked_end(strings_offset, strings_size, total_size)
        .ok_or(DtbError::StringsOutOfBounds)?;
    parser.reserve_cursor = reserve_offset;
    if !(FDT_HEADER_SIZE..total_size).contains(&reserve_offset) {
        return Err(DtbError::ReserveMapOutOfBounds);
    }

    // The DTB image itself is firmware-owned even when it lies inside a
    // `memory` node. Reserve every frame touched by its declared total size.
    let dtb_end = base.checked_add(total_size).ok_or(DtbError::AddressOverflow)?;
    parser.info.reserved.push(PhysicalRange { start: base as u64, end: dtb_end as u64 })?;
    parser.parse_reserve_map()?;
    parser.parse_structure()?;

    if parser.info.memory.len() == 0 {
        return Err(DtbError::MissingMemory);
    }
    Ok(parser.info)
}

impl Parser {
    fn read_u32(&self, offset: usize) -> Result<u32, DtbError> {
        let end = offset.checked_add(4).ok_or(DtbError::OffsetOverflow)?;
        if end > self.total_size {
            return Err(DtbError::OffsetOverflow);
        }
        // SAFETY: the caller supplied a readable DTB and this checked range is
        // inside its validated extent. Unaligned reads handle all FDT fields.
        let bytes = unsafe { core::ptr::read_unaligned((self.base + offset) as *const [u8; 4]) };
        Ok(u32::from_be_bytes(bytes))
    }

    fn read_u64(&self, offset: usize) -> Result<u64, DtbError> {
        let high = self.read_u32(offset)? as u64;
        let low = self.read_u32(offset + 4)? as u64;
        Ok((high << 32) | low)
    }

    fn byte(&self, offset: usize) -> Result<u8, DtbError> {
        if offset >= self.total_size {
            return Err(DtbError::OffsetOverflow);
        }
        // SAFETY: offset is inside the validated DTB image.
        Ok(unsafe { core::ptr::read((self.base + offset) as *const u8) })
    }

    fn parse_reserve_map(&mut self) -> Result<(), DtbError> {
        // Each entry is two big-endian u64 values. A zero address AND zero size
        // terminates the map; a zero-sized nonzero reservation is simply ignored.
        loop {
            let entry_end = self
                .reserve_cursor
                .checked_add(16)
                .ok_or(DtbError::ReserveMapOutOfBounds)?;
            if entry_end > self.total_size {
                return Err(DtbError::UnterminatedReserveMap);
            }
            let start = self.read_u64(self.reserve_cursor)?;
            let size = self.read_u64(self.reserve_cursor + 8)?;
            self.reserve_cursor = entry_end;
            if start == 0 && size == 0 {
                return Ok(());
            }
            if size != 0 {
                let end = start.checked_add(size).ok_or(DtbError::AddressOverflow)?;
                self.info.reserved.push(PhysicalRange { start, end })?;
            }
        }
    }

    fn parse_structure(&mut self) -> Result<(), DtbError> {
        let mut cursor = self.struct_start;
        let mut depth = 0usize;
        let mut saw_root = false;
        let mut contexts = [NodeContext::ROOT; MAX_NODE_DEPTH];
        // Framebuffer and UARTDM are leaf nodes. Display needs a builder at
        // every depth because MDSS has DPU/DSI children; a single current-node
        // builder would erase the parent's compatible/reg before its end tag.
        // SAFETY: all static builders are used only by this early, single-core,
        // non-reentrant parse. The display array also lives in BSS so its reset
        // cannot become a runtime SIMD initialization on the boot stack.
        let framebuffer = unsafe { &mut *core::ptr::addr_of_mut!(FRAMEBUFFER_BUILDER) };
        let serial = unsafe { &mut *core::ptr::addr_of_mut!(SERIAL_BUILDER) };
        let display_builders = unsafe { &mut *core::ptr::addr_of_mut!(DISPLAY_BUILDERS) };
        framebuffer.clear();
        serial.clear();
        for builder in display_builders.iter_mut() {
            builder.clear();
        }
        let mut initrd_start = None;
        let mut initrd_end = None;

        loop {
            if cursor.checked_add(4).map_or(true, |end| end > self.struct_end) {
                return Err(DtbError::UnbalancedNodes);
            }
            let token = self.read_u32(cursor)?;
            cursor += 4;
            match token {
                FDT_NOP => {}
                FDT_BEGIN_NODE => {
                    if depth == MAX_NODE_DEPTH {
                        return Err(DtbError::NodeDepthOverflow);
                    }
                    let name_start = cursor;
                    let name_len = self.find_nul(cursor, self.struct_end)
                        .ok_or(DtbError::UnterminatedNodeName)?;
                    cursor = align_up_4(
                        cursor.checked_add(name_len + 1).ok_or(DtbError::OffsetOverflow)?,
                    )?;
                    if cursor > self.struct_end {
                        return Err(DtbError::UnterminatedNodeName);
                    }

                    let parent = if depth == 0 { None } else { Some(contexts[depth - 1]) };
                    let kind = node_kind(self, name_start, name_len, parent.map(|p| p.kind))?;
                    let inherited = parent.unwrap_or(NodeContext::ROOT);
                    if depth == 0 {
                        if saw_root || kind != NodeKind::Root {
                            return Err(DtbError::UnbalancedNodes);
                        }
                        saw_root = true;
                    } else if !saw_root {
                        return Err(DtbError::MissingRootNode);
                    }
                    contexts[depth] = NodeContext {
                        kind,
                        address_cells: inherited.address_cells,
                        size_cells: inherited.size_cells,
                    };
                    framebuffer.clear();
                    serial.clear();
                    display_builders[depth].clear();
                    depth += 1;
                }
                FDT_END_NODE => {
                    if depth == 0 {
                        return Err(DtbError::UnbalancedNodes);
                    }
                    depth -= 1;
                    let display = &mut display_builders[depth];
                    if framebuffer.compatible {
                        let parsed = framebuffer.finish()?;
                        if self.info.framebuffer.is_some() {
                            return Err(DtbError::MultipleFramebuffers);
                        }
                        // A RAM-backed framebuffer is not allocatable memory.
                        // Reserving the full reg extent also covers stride padding.
                        self.info.reserved.push(parsed.range())?;
                        self.info.framebuffer = Some(parsed);
                    }
                    if serial.compatible {
                        if let Some(parsed) = serial.finish()? {
                            if self.info.serial.is_some() {
                                return Err(DtbError::MultipleSerialDevices);
                            }
                            self.info.serial = Some(parsed);
                        }
                    }
                    if let Some(parsed) = display.finish()? {
                        match parsed {
                            ParsedDisplayNode::Mdss(extent) => {
                                if self.info.display.mdss.replace(extent).is_some() {
                                    return Err(DtbError::MultipleDisplayDevices);
                                }
                            }
                            ParsedDisplayNode::Dpu(device) => {
                                if self.info.display.dpu.replace(device).is_some() {
                                    return Err(DtbError::MultipleDisplayDevices);
                                }
                            }
                            ParsedDisplayNode::Dsi(extent) => {
                                if self.info.display.dsi[0].is_none() {
                                    self.info.display.dsi[0] = Some(extent);
                                } else if self.info.display.dsi[1].is_none() {
                                    self.info.display.dsi[1] = Some(extent);
                                } else {
                                    return Err(DtbError::MultipleDisplayDevices);
                                }
                            }
                        }
                    }
                    framebuffer.clear();
                    serial.clear();
                    display.clear();
                }
                FDT_PROP => {
                    if depth == 0 {
                        return Err(DtbError::UnbalancedNodes);
                    }
                    let header_end = cursor.checked_add(8).ok_or(DtbError::OffsetOverflow)?;
                    if header_end > self.struct_end {
                        return Err(DtbError::PropertyOutOfBounds);
                    }
                    let len = self.read_u32(cursor)? as usize;
                    let name_offset = self.read_u32(cursor + 4)? as usize;
                    let data = header_end;
                    let data_end = data.checked_add(len).ok_or(DtbError::OffsetOverflow)?;
                    if data_end > self.struct_end {
                        return Err(DtbError::PropertyOutOfBounds);
                    }
                    cursor = align_up_4(data_end)?;
                    if cursor > self.struct_end {
                        return Err(DtbError::PropertyOutOfBounds);
                    }

                    let context = contexts[depth - 1];
                    let builder = &mut *framebuffer;
                    if self.property_equals(name_offset, b"compatible")?
                        && self.string_list_contains(data, len, b"simple-framebuffer")?
                    {
                        builder.compatible = true;
                    }
                    if self.property_equals(name_offset, b"reg")? {
                        self.parse_framebuffer_reg(
                            data,
                            len,
                            context.address_cells,
                            context.size_cells,
                            builder,
                        )?;
                    }
                    if self.property_equals(name_offset, b"width")? && len == 4 {
                        builder.width = Some(self.read_u32(data)?);
                    }
                    if self.property_equals(name_offset, b"height")? && len == 4 {
                        builder.height = Some(self.read_u32(data)?);
                    }
                    if self.property_equals(name_offset, b"stride")? && len == 4 {
                        builder.stride = Some(self.read_u32(data)?);
                    }
                    if self.property_equals(name_offset, b"format")? {
                        if self.string_equals(data, len, b"x8r8g8b8")? {
                            builder.format = Some(FramebufferFormat::X8R8G8B8);
                        } else {
                            builder.unsupported_format = true;
                        }
                    }

                    let serial_builder = &mut *serial;
                    if self.property_equals(name_offset, b"compatible")?
                        && self.string_list_contains(data, len, b"qcom,msm-uartdm")?
                    {
                        serial_builder.compatible = true;
                    }
                    if self.property_equals(name_offset, b"reg")? {
                        self.parse_serial_reg(
                            data,
                            len,
                            context.address_cells,
                            context.size_cells,
                            serial_builder,
                        )?;
                    }
                    if self.property_equals(name_offset, b"status")? {
                        let okay = self.string_equals(data, len, b"okay")?
                            || self.string_equals(data, len, b"ok")?;
                        serial_builder.disabled = !okay;
                        display_builders[depth - 1].disabled = !okay;
                    }

                    let display_builder = &mut display_builders[depth - 1];
                    if self.property_equals(name_offset, b"compatible")? {
                        if self.string_list_contains(data, len, b"qcom,sdm845-mdss")? {
                            display_builder.kind = DisplayNodeKind::Mdss;
                        } else if self.string_list_contains(data, len, b"qcom,sdm845-dpu")? {
                            display_builder.kind = DisplayNodeKind::Dpu;
                        } else if self.string_list_contains(data, len, b"qcom,sdm845-dsi-ctrl")? {
                            display_builder.kind = DisplayNodeKind::Dsi;
                        }
                    }
                    if self.property_equals(name_offset, b"reg")? {
                        self.parse_display_reg(
                            data,
                            len,
                            context.address_cells,
                            context.size_cells,
                            display_builder,
                        )?;
                    }

                    if self.property_equals(name_offset, b"#address-cells")? {
                        if len != 4 {
                            return Err(DtbError::InvalidCellProperty);
                        }
                        contexts[depth - 1].address_cells = self.read_u32(data)?;
                    } else if self.property_equals(name_offset, b"#size-cells")? {
                        if len != 4 {
                            return Err(DtbError::InvalidCellProperty);
                        }
                        contexts[depth - 1].size_cells = self.read_u32(data)?;
                    } else if self.property_equals(name_offset, b"reg")?
                        && matches!(context.kind, NodeKind::Memory | NodeKind::ReservedRange)
                    {
                        self.parse_reg(
                            data,
                            len,
                            context.address_cells,
                            context.size_cells,
                            context.kind == NodeKind::Memory,
                        )?;
                    } else if context.kind == NodeKind::Chosen
                        && self.property_equals(name_offset, b"linux,initrd-start")?
                    {
                        initrd_start = Some(self.read_integer_property(data, len)?);
                    } else if context.kind == NodeKind::Chosen
                        && self.property_equals(name_offset, b"linux,initrd-end")?
                    {
                        initrd_end = Some(self.read_integer_property(data, len)?);
                    }
                }
                FDT_END => {
                    if depth != 0 || !saw_root {
                        return Err(DtbError::UnbalancedNodes);
                    }
                    match (initrd_start, initrd_end) {
                        (Some(start), Some(end)) if end > start => {
                            self.info.reserved.push(PhysicalRange { start, end })?;
                        }
                        (None, None) => {}
                        (Some(_), Some(_)) => return Err(DtbError::AddressOverflow),
                        _ => return Err(DtbError::IncompleteInitrdRange),
                    }
                    return Ok(());
                }
                other => return Err(DtbError::InvalidToken(other)),
            }
        }
    }

    fn parse_framebuffer_reg(
        &self,
        data: usize,
        len: usize,
        address_cells: u32,
        size_cells: u32,
        builder: &mut FramebufferBuilder,
    ) -> Result<(), DtbError> {
        if !matches!(address_cells, 1 | 2) || !matches!(size_cells, 1 | 2) {
            return Ok(());
        }
        let entry_len = (address_cells + size_cells) as usize * 4;
        // Other node types may have multiple reg entries. Only the single
        // extent required by simple-framebuffer is retained for a candidate.
        if len != entry_len {
            return Ok(());
        }
        builder.address = Some(self.read_cells(data, address_cells)?);
        builder.size = Some(self.read_cells(data + address_cells as usize * 4, size_cells)?);
        Ok(())
    }

    fn parse_serial_reg(
        &self,
        data: usize,
        len: usize,
        address_cells: u32,
        size_cells: u32,
        builder: &mut SerialBuilder,
    ) -> Result<(), DtbError> {
        if !matches!(address_cells, 1 | 2) || !matches!(size_cells, 1 | 2) {
            return Ok(());
        }
        let entry_len = (address_cells + size_cells) as usize * 4;
        // A single MMIO extent is required; an enabled malformed UART node is
        // rejected by SerialBuilder::finish rather than silently misdecoded.
        if len != entry_len {
            return Ok(());
        }
        builder.address = Some(self.read_cells(data, address_cells)?);
        builder.size = Some(self.read_cells(data + address_cells as usize * 4, size_cells)?);
        Ok(())
    }

    fn parse_display_reg(
        &self,
        data: usize,
        len: usize,
        address_cells: u32,
        size_cells: u32,
        builder: &mut DisplayBuilder,
    ) -> Result<(), DtbError> {
        if !matches!(address_cells, 1 | 2) || !matches!(size_cells, 1 | 2) {
            builder.invalid_reg = true;
            return Ok(());
        }
        let entry_len = (address_cells + size_cells) as usize * 4;
        if len == 0 || len % entry_len != 0 || len / entry_len > builder.extents.len() {
            builder.invalid_reg = true;
            return Ok(());
        }
        builder.extent_count = len / entry_len;
        for (index, extent) in builder.extents[..builder.extent_count].iter_mut().enumerate() {
            let offset = index * entry_len;
            extent.address = self.read_cells(data + offset, address_cells)?;
            extent.size = self.read_cells(
                data + offset + address_cells as usize * 4,
                size_cells,
            )?;
        }
        Ok(())
    }

    fn parse_reg(
        &mut self,
        data: usize,
        len: usize,
        address_cells: u32,
        size_cells: u32,
        is_memory: bool,
    ) -> Result<(), DtbError> {
        if !matches!(address_cells, 1 | 2) {
            return Err(DtbError::InvalidCellCount(address_cells));
        }
        if !matches!(size_cells, 1 | 2) {
            return Err(DtbError::InvalidCellCount(size_cells));
        }
        let entry_cells = (address_cells + size_cells) as usize;
        let entry_len = entry_cells * 4;
        if len == 0 || len % entry_len != 0 {
            return Err(DtbError::InvalidRegLength);
        }

        let mut offset = 0usize;
        while offset < len {
            let start = self.read_cells(data + offset, address_cells)?;
            let size_offset = offset + address_cells as usize * 4;
            let size = self.read_cells(data + size_offset, size_cells)?;
            offset += entry_len;
            if size == 0 {
                continue;
            }
            let end = start.checked_add(size).ok_or(DtbError::AddressOverflow)?;
            if is_memory {
                self.info.memory.push(PhysicalRange { start, end })?;
            } else {
                self.info.reserved.push(PhysicalRange { start, end })?;
            }
        }
        Ok(())
    }

    fn read_cells(&self, offset: usize, cells: u32) -> Result<u64, DtbError> {
        match cells {
            1 => Ok(self.read_u32(offset)? as u64),
            2 => self.read_u64(offset),
            other => Err(DtbError::InvalidCellCount(other)),
        }
    }

    fn read_integer_property(&self, offset: usize, len: usize) -> Result<u64, DtbError> {
        match len {
            4 => Ok(self.read_u32(offset)? as u64),
            8 => self.read_u64(offset),
            _ => Err(DtbError::InvalidCellProperty),
        }
    }

    fn string_equals(&self, offset: usize, len: usize, expected: &[u8]) -> Result<bool, DtbError> {
        if len != expected.len() + 1 || self.byte(offset + len - 1)? != 0 {
            return Ok(false);
        }
        for (index, expected_byte) in expected.iter().enumerate() {
            if self.byte(offset + index)? != *expected_byte {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn string_list_contains(
        &self,
        offset: usize,
        len: usize,
        expected: &[u8],
    ) -> Result<bool, DtbError> {
        let end = offset.checked_add(len).ok_or(DtbError::OffsetOverflow)?;
        let mut cursor = offset;
        while cursor < end {
            let item_len = self.find_nul(cursor, end)
                .ok_or(DtbError::UnterminatedPropertyName)?;
            if item_len == expected.len() && self.string_equals(cursor, item_len + 1, expected)? {
                return Ok(true);
            }
            cursor += item_len + 1;
        }
        Ok(false)
    }

    fn property_equals(&self, name_offset: usize, expected: &[u8]) -> Result<bool, DtbError> {
        let start = self.strings_start.checked_add(name_offset)
            .ok_or(DtbError::UnterminatedPropertyName)?;
        if start >= self.strings_end {
            return Err(DtbError::UnterminatedPropertyName);
        }
        for (index, expected_byte) in expected.iter().enumerate() {
            let current = start.checked_add(index)
                .ok_or(DtbError::UnterminatedPropertyName)?;
            if current >= self.strings_end {
                return Err(DtbError::UnterminatedPropertyName);
            }
            if self.byte(current)? != *expected_byte {
                return Ok(false);
            }
        }
        let terminator = start.checked_add(expected.len())
            .ok_or(DtbError::UnterminatedPropertyName)?;
        if terminator >= self.strings_end {
            return Err(DtbError::UnterminatedPropertyName);
        }
        Ok(self.byte(terminator)? == 0)
    }

    fn find_nul(&self, start: usize, end: usize) -> Option<usize> {
        let mut cursor = start;
        while cursor < end {
            match self.byte(cursor) {
                Ok(0) => return Some(cursor - start),
                Ok(_) => cursor += 1,
                Err(_) => return None,
            }
        }
        None
    }
}

fn node_kind(
    parser: &Parser,
    name: usize,
    len: usize,
    parent: Option<NodeKind>,
) -> Result<NodeKind, DtbError> {
    if parent.is_none() {
        return Ok(if len == 0 { NodeKind::Root } else { NodeKind::Other });
    }
    if parent == Some(NodeKind::ReservedMemory) {
        return Ok(NodeKind::ReservedRange);
    }
    if parent == Some(NodeKind::Root) {
        if name_equals(parser, name, len, b"memory")?
            || name_starts_with_memory_at(parser, name, len)?
        {
            return Ok(NodeKind::Memory);
        }
        if name_equals(parser, name, len, b"reserved-memory")? {
            return Ok(NodeKind::ReservedMemory);
        }
        if name_equals(parser, name, len, b"chosen")? {
            return Ok(NodeKind::Chosen);
        }
    }
    Ok(NodeKind::Other)
}

fn name_equals(parser: &Parser, name: usize, len: usize, expected: &[u8]) -> Result<bool, DtbError> {
    if len != expected.len() {
        return Ok(false);
    }
    for (index, expected_byte) in expected.iter().enumerate() {
        if parser.byte(name + index)? != *expected_byte {
            return Ok(false);
        }
    }
    Ok(true)
}

fn name_starts_with_memory_at(parser: &Parser, name: usize, len: usize) -> Result<bool, DtbError> {
    const PREFIX: &[u8] = b"memory@";
    if len <= PREFIX.len() {
        return Ok(false);
    }
    for (index, expected_byte) in PREFIX.iter().enumerate() {
        if parser.byte(name + index)? != *expected_byte {
            return Ok(false);
        }
    }
    Ok(true)
}

fn checked_end(start: usize, size: usize, limit: usize) -> Option<usize> {
    let end = start.checked_add(size)?;
    if start >= FDT_HEADER_SIZE && end <= limit { Some(end) } else { None }
}

fn align_up_4(value: usize) -> Result<usize, DtbError> {
    value.checked_add(3).map(|v| v & !3).ok_or(DtbError::OffsetOverflow)
}
