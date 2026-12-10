//! Snapdragon 845 DPU/DSI discovery and checked register access.
//!
//! This is deliberately a bring-up skeleton, not a claim of working panel
//! output. Firmware's enabled DT nodes select the hardware topology. Missing,
//! disabled, or incomplete nodes select the existing `simple-framebuffer`.
//! No clock, power-domain, PHY, panel, or MMIO write is attempted by discovery.
//!
//! Mainline references (register offsets below are byte offsets):
//! - `arch/arm64/boot/dts/qcom/sdm845.dtsi` (MDSS/DPU/DSI physical extents)
//! - `drivers/gpu/drm/msm/registers/display/mdss.xml`
//! - `drivers/gpu/drm/msm/registers/display/dsi.xml`
//! - `drivers/gpu/drm/msm/disp/dpu1/dpu_hwio.h`
//! - `drivers/gpu/drm/msm/dsi/dsi_cfg.c` (SDM845 DSI 6G v2 configuration)

use crate::arch::aarch64::dtb::{DisplayTopology, MmioExtent, SimpleFramebuffer};

// SDM845 physical map from mainline sdm845.dtsi. These constants document the
// expected OnePlus 6 layout and are used by tests; production probing uses DT.
pub const MDSS_PHYSICAL_BASE: u64 = 0x0ae0_0000;
pub const MDSS_PHYSICAL_SIZE: u64 = 0x1000;
pub const DPU_PHYSICAL_BASE: u64 = 0x0ae0_1000;
pub const DPU_PHYSICAL_SIZE: u64 = 0x0008_f000;
pub const DPU_VBIF_PHYSICAL_BASE: u64 = 0x0aeb_0000;
pub const DPU_VBIF_PHYSICAL_SIZE: u64 = 0x3000;
pub const DSI0_PHYSICAL_BASE: u64 = 0x0ae9_4000;
pub const DSI_PHYSICAL_SIZE: u64 = 0x400;
pub const DSI0_PHY_PHYSICAL_BASE: u64 = 0x0ae9_4400;
pub const DSI0_PHY_PHYSICAL_SIZE: u64 = 0x200;
pub const DSI0_PHY_LANE_PHYSICAL_BASE: u64 = 0x0ae9_4600;
pub const DSI0_PHY_LANE_PHYSICAL_SIZE: u64 = 0x280;
pub const DSI0_PHY_PLL_PHYSICAL_BASE: u64 = 0x0ae9_4a00;
pub const DSI0_PHY_PLL_PHYSICAL_SIZE: u64 = 0x1e0;
pub const DSI1_PHYSICAL_BASE: u64 = 0x0ae9_6000;
pub const DSI1_PHY_PHYSICAL_BASE: u64 = 0x0ae9_6400;
pub const DSI1_PHY_PHYSICAL_SIZE: u64 = 0x200;
pub const DSI1_PHY_LANE_PHYSICAL_BASE: u64 = 0x0ae9_6600;
pub const DSI1_PHY_LANE_PHYSICAL_SIZE: u64 = 0x280;
pub const DSI1_PHY_PLL_PHYSICAL_BASE: u64 = 0x0ae9_6a00;
pub const DSI1_PHY_PLL_PHYSICAL_SIZE: u64 = 0x10e;

/// MDSS global registers, relative to `MDSS_PHYSICAL_BASE`.
pub const MDSS_HW_VERSION: usize = 0x000;
pub const MDSS_HW_INTR_STATUS: usize = 0x010;

/// DPU MDP_TOP registers, relative to the DPU `mdp` extent.
pub const DPU_TOP_INTR2_EN: usize = 0x008;
pub const DPU_TOP_INTR2_STATUS: usize = 0x00c;
pub const DPU_TOP_INTR_EN: usize = 0x010;
pub const DPU_TOP_INTR_STATUS: usize = 0x014;
pub const DPU_TOP_INTR_CLEAR: usize = 0x018;
pub const DPU_TOP_INTR2_CLEAR: usize = 0x02c;
pub const DPU_TOP_DANGER_STATUS: usize = 0x360;
pub const DPU_TOP_SAFE_STATUS: usize = 0x364;

/// DSI 6G v2 registers, relative to the selected DSI controller extent.
pub const DSI_HW_VERSION: usize = 0x000;
pub const DSI_CTRL: usize = 0x000;
pub const DSI_STATUS0: usize = 0x004;
pub const DSI_FIFO_STATUS: usize = 0x008;
pub const DSI_CMD_DMA_CTRL: usize = 0x038;
pub const DSI_DMA_BASE: usize = 0x044;
pub const DSI_DMA_LEN: usize = 0x048;
pub const DSI_TRIG_CTRL: usize = 0x080;
pub const DSI_TRIG_DMA: usize = 0x08c;
pub const DSI_LANE_STATUS: usize = 0x0a4;
pub const DSI_LANE_CTRL: usize = 0x0a8;
pub const DSI_CLK_CTRL: usize = 0x118;
pub const DSI_CLK_STATUS: usize = 0x11c;

pub const DSI_CTRL_ENABLE: u32 = 1 << 0;
pub const DSI_CTRL_VIDEO_MODE: u32 = 1 << 1;
pub const DSI_CTRL_COMMAND_MODE: u32 = 1 << 2;
pub const DSI_CTRL_LANES_4: u32 = 0b1111 << 4;
pub const DSI_CTRL_CLOCK: u32 = 1 << 8;
pub const DSI_STATUS0_BUSY: u32 = 1 << 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MmioError {
    Misaligned,
    OutOfBounds,
}

/// One already-mapped, exclusively owned 32-bit MMIO register window.
///
/// Construction is unsafe because a physical address is not sufficient after
/// paging is enabled: the caller must supply a device mapping with the correct
/// memory attributes. Reads and writes are checked and volatile.
pub struct MmioRegisterBlock {
    base: usize,
    size: usize,
}

impl MmioRegisterBlock {
    /// # Safety
    /// `base..base+size` must be a valid device mapping for exclusive MMIO use.
    /// The mapping must remain alive for this object's entire lifetime.
    pub const unsafe fn from_mapped(base: usize, size: usize) -> Self {
        Self { base, size }
    }

    fn extent(&self, offset: usize) -> Result<usize, MmioError> {
        if offset & 3 != 0 {
            return Err(MmioError::Misaligned);
        }
        let end = offset.checked_add(4).ok_or(MmioError::OutOfBounds)?;
        if end > self.size {
            return Err(MmioError::OutOfBounds);
        }
        Ok(self.base + offset)
    }

    pub fn read32(&self, offset: usize) -> Result<u32, MmioError> {
        let address = self.extent(offset)?;
        // SAFETY: `extent` keeps the aligned access inside the caller's mapping.
        Ok(unsafe { core::ptr::read_volatile(address as *const u32) })
    }

    pub fn write32(&mut self, offset: usize, value: u32) -> Result<(), MmioError> {
        let address = self.extent(offset)?;
        // SAFETY: the same mapping and bounds contract as `read32` applies.
        unsafe { core::ptr::write_volatile(address as *mut u32, value) };
        Ok(())
    }

    pub fn update32(&mut self, offset: usize, mask: u32, value: u32) -> Result<(), MmioError> {
        let old = self.read32(offset)?;
        self.write32(offset, (old & !mask) | (value & mask))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    /// Enabled MDSS+DPU/VBIF+DSI nodes were supplied by firmware.
    DpuDsi,
    /// Hardware topology is absent or incomplete; retain firmware scanout.
    SimpleFramebuffer,
    /// Neither hardware topology nor a framebuffer is available.
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Display {
    backend: Backend,
    topology: DisplayTopology,
}

impl Display {
    /// Select a backend without touching any display register.
    pub fn probe(topology: &DisplayTopology, framebuffer: Option<SimpleFramebuffer>) -> Self {
        let backend = if topology.is_complete() {
            Backend::DpuDsi
        } else if framebuffer.is_some() {
            Backend::SimpleFramebuffer
        } else {
            Backend::Unavailable
        };
        Self { backend, topology: *topology }
    }

    pub const fn backend(&self) -> Backend {
        self.backend
    }

    pub const fn topology(&self) -> &DisplayTopology {
        &self.topology
    }

    /// Full panel enable is intentionally gated on the missing board services.
    /// A future implementation must map the DT extents as device memory, enable
    /// DISP_CC/RPMh power, program DSI PHY/timing, and issue the SOFEF00 panel
    /// sequence before changing DSI_CTRL or sourcing pixels from the DPU.
    pub fn hardware_bring_up_ready(&self) -> bool {
        // No clock, regulator, panel, or PHY drivers exist yet.
        false
    }
}

/// Exercise DT selection and the real checked volatile accessors against RAM.
/// This mock never maps or accesses SDM845 physical addresses.
pub fn test_mock() {
    let fallback = Display::probe(
        &DisplayTopology::EMPTY,
        Some(SimpleFramebuffer {
            address: 0x4700_0000,
            size: 0x200000,
            width: 640,
            height: 480,
            stride: 2560,
            format: crate::arch::aarch64::dtb::FramebufferFormat::X8R8G8B8,
        }),
    );
    assert_eq!(fallback.backend(), Backend::SimpleFramebuffer);
    assert!(!fallback.hardware_bring_up_ready());

    let extent = |address, size| MmioExtent { address, size };
    let topology = DisplayTopology {
        mdss: Some(extent(MDSS_PHYSICAL_BASE, MDSS_PHYSICAL_SIZE)),
        dpu: Some(crate::arch::aarch64::dtb::DpuDevice {
            mdp: extent(DPU_PHYSICAL_BASE, DPU_PHYSICAL_SIZE),
            vbif: extent(DPU_VBIF_PHYSICAL_BASE, DPU_VBIF_PHYSICAL_SIZE),
        }),
        dsi: [Some(extent(DSI0_PHYSICAL_BASE, DSI_PHYSICAL_SIZE)), None],
    };
    assert!(topology.is_complete());
    assert_eq!(Display::probe(&topology, None).backend(), Backend::DpuDsi);

    let mut incomplete = topology;
    incomplete.mdss = None;
    assert_eq!(Display::probe(&incomplete, None).backend(), Backend::Unavailable);

    // A small aligned RAM block emulates register storage while preserving the
    // production read32/write32/update32 implementation and all bounds checks.
    let mut words = [0u32; 80];
    let mut block = unsafe {
        MmioRegisterBlock::from_mapped(words.as_mut_ptr() as usize, core::mem::size_of_val(&words))
    };
    block.write32(DSI_CTRL, DSI_CTRL_LANES_4).expect("mock DSI write");
    block.update32(DSI_CTRL, DSI_CTRL_CLOCK, DSI_CTRL_CLOCK).expect("mock DSI RMW");
    assert_eq!(block.read32(DSI_CTRL), Ok(DSI_CTRL_LANES_4 | DSI_CTRL_CLOCK));
    assert_eq!(block.read32(2), Err(MmioError::Misaligned));
    assert_eq!(block.read32(core::mem::size_of_val(&words)), Err(MmioError::OutOfBounds));
}
