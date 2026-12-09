//! OnePlus 6 Synaptics RMI4 touchscreen support.
//!
//! The enchilada board connects a Synaptics S3706B-compatible controller to
//! I2C12 at address 0x20. This module implements the controller's real RMI4
//! register protocol: page selection, Page Description Table discovery, F12
//! register descriptors, and eight-byte F12 Data1 object records. It does not
//! pretend that Qualcomm QUP I2C12, TLMM GPIO125 interrupts, regulators, or
//! physical-panel timing are already operational. QEMU uses the RAM-backed
//! transaction mock at the bottom of this file.
//!
//! Mainline references:
//! - `arch/arm64/boot/dts/qcom/sdm845-oneplus-common.dtsi` (I2C12, 0x20, F12)
//! - `arch/arm64/boot/dts/qcom/sdm845-oneplus-enchilada.dts` (Y clipping)
//! - `drivers/input/rmi4/rmi_i2c.c` (page-select I2C transactions)
//! - `drivers/input/rmi4/rmi_driver.c` (PDT and register descriptors)
//! - `drivers/input/rmi4/rmi_f12.c` (Data1 object layout and decoding)

use core::mem::MaybeUninit;

pub const ONEPLUS6_TOUCH_I2C_BUS: u8 = 12;
pub const ONEPLUS6_TOUCH_I2C_ADDRESS: u8 = 0x20;
pub const ONEPLUS6_TOUCH_IRQ_GPIO: u16 = 125;
pub const ONEPLUS6_TOUCH_CLIP_X_HIGH: u16 = 1079;
pub const ONEPLUS6_TOUCH_CLIP_Y_HIGH: u16 = 2279;

pub const RMI_PAGE_SELECT_REGISTER: u8 = 0xff;
pub const RMI_PDT_ENTRY_SIZE: usize = 6;
pub const RMI_PDT_SCAN_START: u16 = 0x00e9;
pub const RMI_PDT_SCAN_END: u16 = 0x0005;
pub const RMI_FUNCTION_F01: u8 = 0x01;
pub const RMI_FUNCTION_F12: u8 = 0x12;
pub const F12_DATA1_BYTES_PER_OBJECT: usize = 8;
pub const MAX_TOUCH_CONTACTS: usize = 10;
pub const MAX_DATA_PACKET_SIZE: usize = 128;

const MAX_DESCRIPTOR_PRESENCE_SIZE: usize = 35;
const MAX_DESCRIPTOR_STRUCT_SIZE: usize = 256;
const MAX_DESCRIPTOR_SUBPACKET_BYTES: usize = 37;
const MAX_EMPTY_PDT_PAGES: u8 = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum I2cError {
    /// The controller or bus rejected or failed the transaction.
    Bus,
}

/// Minimal blocking I2C interface required by the RMI4 transport.
///
/// A successful `write_read` must fill the entire read slice. The future QUP
/// implementation must also configure I2C12 clocks, pinctrl, and bus timing;
/// this trait deliberately does not hide those board bring-up requirements.
pub trait I2cBus {
    fn write(&mut self, address: u8, bytes: &[u8]) -> Result<(), I2cError>;
    fn write_read(
        &mut self,
        address: u8,
        bytes: &[u8],
        read: &mut [u8],
    ) -> Result<(), I2cError>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TouchError {
    I2c(I2cError),
    AddressOverflow,
    RegisterRangeOverflow,
    DuplicateFunction,
    MissingF01,
    MissingF12,
    MissingRegisterDescriptors,
    MalformedDescriptor,
    DescriptorTooLarge,
    MissingData1,
    InvalidData1,
    PacketTooLarge,
    OutputTooSmall,
}

impl From<I2cError> for TouchError {
    fn from(error: I2cError) -> Self {
        Self::I2c(error)
    }
}

/// Absolute addresses discovered from one six-byte PDT entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RmiFunction {
    pub query_base: u16,
    pub command_base: u16,
    pub control_base: u16,
    pub data_base: u16,
    pub interrupt_source_count: u8,
    pub function_version: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TouchEventKind {
    /// A finger, stylus, palm, or unclassified object is present.
    Contact,
    /// RMI4 object type zero (or an unsupported type) released this slot.
    Release,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TouchEvent {
    pub slot: u8,
    pub kind: TouchEventKind,
    pub x: u16,
    pub y: u16,
    pub z: u8,
    pub wx: u8,
    pub wy: u8,
}

impl TouchEvent {
    pub const EMPTY: Self = Self {
        slot: 0,
        kind: TouchEventKind::Release,
        x: 0,
        y: 0,
        z: 0,
        wx: 0,
        wy: 0,
    };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RegisterItem {
    offset: u16,
    size: u16,
    subpackets: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RegisterDescriptor {
    packet_size: u16,
    data1: Option<RegisterItem>,
}

/// Probed RMI4 device with a transport and a decoded F12 Data1 layout.
pub struct Rmi4Touch<B: I2cBus> {
    bus: B,
    device_address: u8,
    selected_page: Option<u8>,
    f01: Option<RmiFunction>,
    f12: Option<RmiFunction>,
    data1_offset: u16,
    data1_objects: u8,
    packet_size: u16,
}

impl<B: I2cBus> Rmi4Touch<B> {
    /// Discover F01/F12 and decode F12 without resetting or reconfiguring the
    /// controller. Board power and reset sequencing remain transport setup.
    pub fn probe(bus: B, device_address: u8) -> Result<Self, TouchError> {
        let mut touch = Self {
            bus,
            device_address,
            selected_page: None,
            f01: None,
            f12: None,
            data1_offset: 0,
            data1_objects: 0,
            packet_size: 0,
        };
        touch.scan_pdt()?;
        if touch.f01.is_none() {
            return Err(TouchError::MissingF01);
        }
        let f12 = touch.f12.ok_or(TouchError::MissingF12)?;

        // F12 Query0 bit zero declares the presence of register descriptors.
        if touch.read_u8(f12.query_base)? & 1 == 0 {
            return Err(TouchError::MissingRegisterDescriptors);
        }
        let query_descriptor = checked_register(f12.query_base, 1)?;
        let control_descriptor = checked_register(f12.query_base, 4)?;
        let data_descriptor = checked_register(f12.query_base, 7)?;
        touch.read_register_descriptor(query_descriptor)?;
        touch.read_register_descriptor(control_descriptor)?;
        let data = touch.read_register_descriptor(data_descriptor)?;
        let data1 = data.data1.ok_or(TouchError::MissingData1)?;
        let expected_size = (data1.subpackets as usize)
            .checked_mul(F12_DATA1_BYTES_PER_OBJECT)
            .ok_or(TouchError::InvalidData1)?;
        if data1.subpackets == 0
            || data1.subpackets as usize > MAX_TOUCH_CONTACTS
            || data1.size as usize != expected_size
        {
            return Err(TouchError::InvalidData1);
        }
        if data.packet_size == 0 || data.packet_size as usize > MAX_DATA_PACKET_SIZE {
            return Err(TouchError::PacketTooLarge);
        }

        touch.data1_offset = data1.offset;
        touch.data1_objects = data1.subpackets as u8;
        touch.packet_size = data.packet_size;
        Ok(touch)
    }

    pub const fn contact_count(&self) -> usize {
        self.data1_objects as usize
    }

    pub const fn f01(&self) -> Option<RmiFunction> {
        self.f01
    }

    pub const fn f12(&self) -> Option<RmiFunction> {
        self.f12
    }

    pub const fn bus(&self) -> &B {
        &self.bus
    }

    pub fn bus_mut(&mut self) -> &mut B {
        &mut self.bus
    }

    /// Read one complete F12 attention packet and decode all Data1 objects.
    /// The caller supplies storage so the no_std driver never allocates.
    pub fn poll(&mut self, events: &mut [TouchEvent]) -> Result<usize, TouchError> {
        let count = self.contact_count();
        if events.len() < count {
            return Err(TouchError::OutputTooSmall);
        }

        // The bus contract initializes exactly packet_size bytes. MaybeUninit
        // avoids a large zeroing operation in early AArch64 code, where LLVM
        // could otherwise emit SIMD before FP/SIMD is enabled.
        let mut storage = MaybeUninit::<[u8; MAX_DATA_PACKET_SIZE]>::uninit();
        let packet = unsafe {
            core::slice::from_raw_parts_mut(
                storage.as_mut_ptr().cast::<u8>(),
                self.packet_size as usize,
            )
        };
        let data_base = self.f12.ok_or(TouchError::MissingF12)?.data_base;
        self.read_block(data_base, packet)?;

        let data1 = self.data1_offset as usize;
        for slot in 0..count {
            let start = data1 + slot * F12_DATA1_BYTES_PER_OBJECT;
            let object = &packet[start..start + F12_DATA1_BYTES_PER_OBJECT];
            let kind = match object[0] {
                0x01 | 0x02 | 0x03 | 0x04 => TouchEventKind::Contact,
                _ => TouchEventKind::Release,
            };
            events[slot] = TouchEvent {
                slot: slot as u8,
                kind,
                x: u16::from_le_bytes([object[1], object[2]])
                    .min(ONEPLUS6_TOUCH_CLIP_X_HIGH),
                y: u16::from_le_bytes([object[3], object[4]])
                    .min(ONEPLUS6_TOUCH_CLIP_Y_HIGH),
                z: object[5],
                wx: object[6],
                wy: object[7],
            };
        }
        Ok(count)
    }

    fn scan_pdt(&mut self) -> Result<(), TouchError> {
        let entries = ((RMI_PDT_SCAN_START - RMI_PDT_SCAN_END)
            / RMI_PDT_ENTRY_SIZE as u16) + 1;
        let mut empty_pages = 0u8;

        for page in 0..=u8::MAX {
            let page_start = (page as u16) << 8;
            let mut saw_function = false;
            for index in 0..entries {
                let offset = RMI_PDT_SCAN_START - index * RMI_PDT_ENTRY_SIZE as u16;
                let address = page_start + offset;
                let mut bytes = [0u8; RMI_PDT_ENTRY_SIZE];
                self.read_block(address, &mut bytes)?;
                let function_number = bytes[5];
                if function_number == 0 || function_number == 0xff {
                    break;
                }
                saw_function = true;
                let function = RmiFunction {
                    query_base: page_start + bytes[0] as u16,
                    command_base: page_start + bytes[1] as u16,
                    control_base: page_start + bytes[2] as u16,
                    data_base: page_start + bytes[3] as u16,
                    interrupt_source_count: bytes[4] & 0x1f,
                    function_version: bytes[4] >> 5,
                };
                match function_number {
                    RMI_FUNCTION_F01 => {
                        if self.f01.replace(function).is_some() {
                            return Err(TouchError::DuplicateFunction);
                        }
                    }
                    RMI_FUNCTION_F12 => {
                        if self.f12.replace(function).is_some() {
                            return Err(TouchError::DuplicateFunction);
                        }
                    }
                    _ => {}
                }
                if self.f01.is_some() && self.f12.is_some() {
                    return Ok(());
                }
            }

            if saw_function {
                empty_pages = 0;
            } else {
                empty_pages += 1;
                if empty_pages == MAX_EMPTY_PDT_PAGES {
                    break;
                }
            }
        }
        Ok(())
    }

    fn read_register_descriptor(
        &mut self,
        address: u16,
    ) -> Result<RegisterDescriptor, TouchError> {
        let presence_size = self.read_u8(address)? as usize;
        if presence_size == 0 || presence_size > MAX_DESCRIPTOR_PRESENCE_SIZE {
            return Err(TouchError::MalformedDescriptor);
        }

        let presence_address = checked_register(address, 1)?;
        let mut presence_storage =
            MaybeUninit::<[u8; MAX_DESCRIPTOR_PRESENCE_SIZE]>::uninit();
        let presence = unsafe {
            core::slice::from_raw_parts_mut(
                presence_storage.as_mut_ptr().cast::<u8>(),
                presence_size,
            )
        };
        self.read_block(presence_address, presence)?;

        let (presence_offset, struct_size) = if presence[0] == 0 {
            if presence_size < 3 {
                return Err(TouchError::MalformedDescriptor);
            }
            (3, u16::from_le_bytes([presence[1], presence[2]]) as usize)
        } else {
            (1, presence[0] as usize)
        };
        if struct_size > MAX_DESCRIPTOR_STRUCT_SIZE {
            return Err(TouchError::DescriptorTooLarge);
        }

        // Mainline advances one register after the presence block read, not by
        // presence_size. Keep the same wire address for the structure read.
        let struct_address = checked_register(presence_address, 1)?;
        let mut struct_storage = MaybeUninit::<[u8; MAX_DESCRIPTOR_STRUCT_SIZE]>::uninit();
        let structure = unsafe {
            core::slice::from_raw_parts_mut(
                struct_storage.as_mut_ptr().cast::<u8>(),
                struct_size,
            )
        };
        self.read_block(struct_address, structure)?;

        let mut descriptor_offset = 0usize;
        let mut packet_offset = 0usize;
        let mut data1 = None;
        let mut register = 0usize;
        for &bits in &presence[presence_offset..] {
            for bit in 0..8 {
                if bits & (1 << bit) != 0 {
                    if descriptor_offset >= structure.len() {
                        return Err(TouchError::MalformedDescriptor);
                    }
                    let item = parse_register_item(&structure[descriptor_offset..])?;
                    descriptor_offset = descriptor_offset
                        .checked_add(item.consumed)
                        .ok_or(TouchError::MalformedDescriptor)?;
                    if item.size == 0 || packet_offset > u16::MAX as usize {
                        return Err(TouchError::MalformedDescriptor);
                    }
                    if register == 1 {
                        data1 = Some(RegisterItem {
                            offset: packet_offset as u16,
                            size: u16::try_from(item.size)
                                .map_err(|_| TouchError::PacketTooLarge)?,
                            subpackets: item.subpackets,
                        });
                    }
                    packet_offset = packet_offset
                        .checked_add(item.size as usize)
                        .ok_or(TouchError::PacketTooLarge)?;
                    if packet_offset > u16::MAX as usize {
                        return Err(TouchError::PacketTooLarge);
                    }
                }
                register += 1;
            }
        }
        // Like mainline, tolerate unused trailing structure bytes. Every item
        // selected by the presence map was nevertheless parsed and bounded.
        Ok(RegisterDescriptor {
            packet_size: packet_offset as u16,
            data1,
        })
    }

    fn read_u8(&mut self, register: u16) -> Result<u8, TouchError> {
        let mut byte = [0u8; 1];
        self.read_block(register, &mut byte)?;
        Ok(byte[0])
    }

    fn read_block(&mut self, register: u16, read: &mut [u8]) -> Result<(), TouchError> {
        if read.is_empty() {
            return Ok(());
        }
        let offset = register as u8 as usize;
        let end = offset
            .checked_add(read.len())
            .ok_or(TouchError::RegisterRangeOverflow)?;
        if end > 0x100 {
            return Err(TouchError::RegisterRangeOverflow);
        }
        self.select_page((register >> 8) as u8)?;
        self.bus
            .write_read(self.device_address, &[register as u8], read)?;
        Ok(())
    }

    fn select_page(&mut self, page: u8) -> Result<(), TouchError> {
        if self.selected_page == Some(page) {
            return Ok(());
        }
        self.bus.write(
            self.device_address,
            &[RMI_PAGE_SELECT_REGISTER, page],
        )?;
        // Cache only successful writes; a failed page change is always retried.
        self.selected_page = Some(page);
        Ok(())
    }
}

fn checked_register(base: u16, offset: u16) -> Result<u16, TouchError> {
    base.checked_add(offset).ok_or(TouchError::AddressOverflow)
}

struct ParsedRegisterItem {
    consumed: usize,
    size: u32,
    subpackets: u16,
}

fn parse_register_item(bytes: &[u8]) -> Result<ParsedRegisterItem, TouchError> {
    let mut offset = 0usize;
    let first = *bytes.first().ok_or(TouchError::MalformedDescriptor)?;
    offset += 1;
    let size = if first != 0 {
        first as u32
    } else {
        if bytes.len() < offset + 2 {
            return Err(TouchError::MalformedDescriptor);
        }
        let short = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
        offset += 2;
        if short != 0 {
            short as u32
        } else {
            if bytes.len() < offset + 4 {
                return Err(TouchError::MalformedDescriptor);
            }
            let long = u32::from_le_bytes([
                bytes[offset],
                bytes[offset + 1],
                bytes[offset + 2],
                bytes[offset + 3],
            ]);
            offset += 4;
            long
        }
    };

    let mut subpackets = 0u16;
    let mut subpacket_bytes = 0usize;
    loop {
        let map = *bytes.get(offset).ok_or(TouchError::MalformedDescriptor)?;
        offset += 1;
        subpacket_bytes += 1;
        if subpacket_bytes > MAX_DESCRIPTOR_SUBPACKET_BYTES {
            return Err(TouchError::MalformedDescriptor);
        }
        // Do not use u8::count_ones here: LLVM lowers it to Advanced SIMD CNT
        // on AArch64, but early boot has not enabled FP/SIMD at EL1.
        for bit in 0..7 {
            if map & (1 << bit) != 0 {
                subpackets = subpackets
                    .checked_add(1)
                    .ok_or(TouchError::MalformedDescriptor)?;
            }
        }
        if map & 0x80 == 0 {
            break;
        }
    }
    Ok(ParsedRegisterItem { consumed: offset, size, subpackets })
}

// Two static pages avoid a large stack array and its early-boot SIMD zeroing.
// QEMU tests are single-core and non-reentrant, just like the DTB parser.
static mut MOCK_PAGE0: [u8; 256] = [0; 256];
static mut MOCK_PAGE1: [u8; 256] = [0; 256];

struct MockI2c {
    page: u8,
    page_selects: usize,
    fail_next: bool,
}

impl MockI2c {
    fn new() -> Self {
        for page in 0..2 {
            for offset in 0..256 {
                unsafe { mock_write(page, offset, 0) };
            }
        }
        Self { page: 0xff, page_selects: 0, fail_next: false }
    }

    fn set(&mut self, page: usize, offset: usize, bytes: &[u8]) {
        for (index, &byte) in bytes.iter().enumerate() {
            unsafe { mock_write(page, offset + index, byte) };
        }
    }

    fn install_oneplus6_touch(&mut self) {
        // F01 and F12 PDT entries at the first two mainline scan positions.
        self.set(0, 0xe9, &[0x04, 0x08, 0x0c, 0x10, 0x21, RMI_FUNCTION_F01]);
        self.set(0, 0xe3, &[0x20, 0x24, 0x28, 0x60, 0x22, RMI_FUNCTION_F12]);
        self.set(0, 0x20, &[0x01]);

        // Empty Query and Control descriptors retain one unused structure byte.
        self.set(0, 0x21, &[1, 1, 0]);
        self.set(0, 0x24, &[1, 1, 0]);
        // Data0 and Data1 are present. The structure starts at original+2,
        // exactly as in mainline, so Data0's size shares the presence-map byte.
        self.set(0, 0x27, &[2, 4, 0x03]);
        self.set(0, 0x2a, &[0x01, 16, 0x03]);

        // Data0 is three bytes. Data1 then has one clipped contact and release.
        self.set(0, 0x60, &[0; 3]);
        self.set(0, 0x63, &[0x01, 0xb0, 0x04, 0x60, 0x09, 42, 5, 6]);
        self.set(0, 0x6b, &[0; 8]);
    }
}

impl I2cBus for MockI2c {
    fn write(&mut self, address: u8, bytes: &[u8]) -> Result<(), I2cError> {
        if self.fail_next {
            self.fail_next = false;
            return Err(I2cError::Bus);
        }
        if address != ONEPLUS6_TOUCH_I2C_ADDRESS
            || bytes.len() != 2
            || bytes[0] != RMI_PAGE_SELECT_REGISTER
            || bytes[1] > 1
        {
            return Err(I2cError::Bus);
        }
        self.page = bytes[1];
        self.page_selects += 1;
        Ok(())
    }

    fn write_read(
        &mut self,
        address: u8,
        bytes: &[u8],
        read: &mut [u8],
    ) -> Result<(), I2cError> {
        if self.fail_next {
            self.fail_next = false;
            return Err(I2cError::Bus);
        }
        if address != ONEPLUS6_TOUCH_I2C_ADDRESS
            || bytes.len() != 1
            || self.page > 1
            || bytes[0] as usize + read.len() > 256
        {
            return Err(I2cError::Bus);
        }
        for (index, byte) in read.iter_mut().enumerate() {
            *byte = unsafe { mock_read(self.page as usize, bytes[0] as usize + index) };
        }
        Ok(())
    }
}

unsafe fn mock_write(page: usize, offset: usize, value: u8) {
    let base = if page == 0 {
        core::ptr::addr_of_mut!(MOCK_PAGE0).cast::<u8>()
    } else {
        core::ptr::addr_of_mut!(MOCK_PAGE1).cast::<u8>()
    };
    core::ptr::write_volatile(base.add(offset), value);
}

unsafe fn mock_read(page: usize, offset: usize) -> u8 {
    let base = if page == 0 {
        core::ptr::addr_of!(MOCK_PAGE0).cast::<u8>()
    } else {
        core::ptr::addr_of!(MOCK_PAGE1).cast::<u8>()
    };
    core::ptr::read_volatile(base.add(offset))
}

/// Run the production RMI4 parser and packet decoder against RAM-backed I2C.
/// No QEMU or SDM845 physical MMIO is accessed by this test.
pub fn test_mock() {
    {
        let mut mock = MockI2c::new();
        mock.fail_next = true;
        assert!(matches!(
            Rmi4Touch::probe(mock, ONEPLUS6_TOUCH_I2C_ADDRESS),
            Err(TouchError::I2c(I2cError::Bus))
        ));
    }
    {
        let mut mock = MockI2c::new();
        mock.install_oneplus6_touch();
        mock.set(0, 0x27, &[0]);
        assert!(matches!(
            Rmi4Touch::probe(mock, ONEPLUS6_TOUCH_I2C_ADDRESS),
            Err(TouchError::MalformedDescriptor)
        ));
    }
    {
        let mut mock = MockI2c::new();
        mock.install_oneplus6_touch();
        mock.set(0, 0x2b, &[15]);
        assert!(matches!(
            Rmi4Touch::probe(mock, ONEPLUS6_TOUCH_I2C_ADDRESS),
            Err(TouchError::InvalidData1)
        ));
    }
    {
        let mut mock = MockI2c::new();
        mock.install_oneplus6_touch();
        let mut touch = Rmi4Touch::probe(mock, ONEPLUS6_TOUCH_I2C_ADDRESS)
            .expect("valid RMI4 F12 mock");
        assert_eq!(touch.contact_count(), 2);
        assert_eq!(touch.f01().map(|function| function.data_base), Some(0x10));
        assert_eq!(touch.f12().map(|function| function.data_base), Some(0x60));
        assert_eq!(touch.bus().page_selects, 1);

        let mut events = [TouchEvent::EMPTY, TouchEvent::EMPTY];
        assert_eq!(touch.poll(&mut events), Ok(2));
        assert_eq!(events[0].slot, 0);
        assert_eq!(events[0].kind, TouchEventKind::Contact);
        assert_eq!(events[0].x, ONEPLUS6_TOUCH_CLIP_X_HIGH);
        assert_eq!(events[0].y, ONEPLUS6_TOUCH_CLIP_Y_HIGH);
        assert_eq!((events[0].z, events[0].wx, events[0].wy), (42, 5, 6));
        assert_eq!(events[1].slot, 1);
        assert_eq!(events[1].kind, TouchEventKind::Release);
        assert!(matches!(
            touch.poll(&mut events[..1]),
            Err(TouchError::OutputTooSmall)
        ));

        // Direct reads exercise page 0 -> 1 -> 0 transitions and cache updates.
        touch.bus_mut().set(1, 0x05, &[0x5a]);
        touch.bus_mut().set(0, 0x05, &[0xa5]);
        let mut byte = [0u8; 1];
        touch.read_block(0x0105, &mut byte).expect("page one read");
        assert_eq!(byte[0], 0x5a);
        touch.read_block(0x0005, &mut byte).expect("page zero read");
        assert_eq!(byte[0], 0xa5);
        assert_eq!(touch.bus().page_selects, 3);
    }
}
