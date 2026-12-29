//! Unified board configuration for the Allwinner sunxi family.
//!
//! Both the host build plan and the firmware stages read [`SunxiBoard::CONFIG`],
//! eliminating drift between packaged payload addresses / bootargs and runtime
//! stage parameters. Each SoC marker type (`a20::A20`, `h3::H3`, `h3::H5`,
//! `d1::D1`) binds its [`SunxiSoc`], fixed [`crate::layout::Layout`], and
//! hardware config type together so mismatched SoC/architecture pairs cannot
//! compile.

use crate::layout::FDT_WORKSPACE_SIZE;
use fstart_core::FirmwareKind;

/// Supported Allwinner sunxi SoC generations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SunxiSoc {
    A20,
    H3,
    H5,
    D1,
}

/// Type-level sunxi SoC identity shared by the host build plan and stages.
pub trait SunxiSocMarker: 'static {
    const SOC: SunxiSoc;
    type Hw: 'static;
}

/// Optional trusted-firmware blob packaged with the Linux/UEFI payload.
#[derive(Debug, Clone, Copy)]
pub struct SunxiFirmware {
    pub kind: FirmwareKind,
    pub file: &'static str,
    pub load_addr: u64,
}

/// A QEMU machine that runs the board's image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SunxiEmulator {
    /// `orangepi-pc`: an H3 whose BROM reads the eGON image from SD
    /// byte 0x2000.
    OrangePiPc,
}

/// Unvalidated board policy passed to `SunxiConfig::<S>::new`.
#[derive(Debug, Clone, Copy)]
pub struct SunxiBoardSpec<H> {
    /// Populated DRAM size from `S::SOC.layout().dram_base`; the controller detects it live.
    pub dram_size: u64,
    pub kernel_load_addr: u64,
    /// The device tree the Linux/UEFI payload is handed: the plan's `dtb`
    /// input, by default this file in the board directory.
    pub dtb: &'static str,
    /// DRAM address where the FDT is loaded and patched in place.
    pub dtb_addr: u64,
    /// Kernel command line patched into the FDT chosen node for Linux/UEFI boot.
    pub bootargs: &'static str,
    pub firmware: Option<SunxiFirmware>,
    /// The QEMU machine the board runs on, if any.
    pub emulator: Option<SunxiEmulator>,
    /// SoC-specific hardware configuration.
    pub hw: H,
}

impl<H> SunxiBoardSpec<H> {
    /// Validate board-level memory and payload placement invariants at compile time.
    pub(crate) const fn validate_board(&self, soc: SunxiSoc) {
        let layout = soc.layout();
        let Some(dram_end) = layout.dram_base.checked_add(self.dram_size) else {
            panic!("sunxi DRAM window overflows");
        };
        if self.dram_size == 0
            || dram_end > layout.dram_end
            || dram_end <= layout.mainstage_load_addr
        {
            panic!("sunxi DRAM must cover the fixed mainstage window");
        }
        if self.kernel_load_addr <= layout.mainstage_load_addr || self.kernel_load_addr >= dram_end
        {
            panic!("sunxi kernel load address must lie in DRAM above the mainstage base");
        }
        if !self.dtb_addr.is_multiple_of(4) {
            panic!("sunxi DTB address must be 4-byte aligned");
        }
        let Some(dtb_end) = self.dtb_addr.checked_add(FDT_WORKSPACE_SIZE) else {
            panic!("sunxi DTB workspace overflows");
        };
        if self.dtb_addr < layout.dram_base || dtb_end > dram_end {
            panic!("sunxi DTB workspace (64 KiB) must fit inside DRAM");
        }
        if self.dtb_addr <= self.kernel_load_addr {
            panic!("sunxi DTB address must lie above the kernel load address");
        }
    }
}

/// Validated board configuration read by both the host build plan and the
/// firmware stages. Can only be constructed through the SoC-specific
/// `SunxiConfig::<S>::new` constructors.
#[derive(Debug, Clone, Copy)]
pub struct SunxiConfig<S: SunxiSocMarker> {
    #[cfg_attr(
        not(any(feature = "host", feature = "stage")),
        expect(dead_code, reason = "read by host plan and stage flows")
    )]
    pub(crate) spec: SunxiBoardSpec<S::Hw>,
}

impl<S: SunxiSocMarker> SunxiConfig<S> {
    pub(crate) const fn from_validated(spec: SunxiBoardSpec<S::Hw>) -> Self {
        Self { spec }
    }
}

/// A board built on an Allwinner sunxi SoC. Its configuration is read by
/// both the host build plan and the firmware stages.
pub trait SunxiBoard {
    type Soc: SunxiSocMarker;
    const CONFIG: &'static SunxiConfig<Self::Soc>;
}
