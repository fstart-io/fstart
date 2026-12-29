//! Allwinner H3/H5 (sun8i/sun50i) hardware configuration and stage hooks.

use crate::facts::{SunxiBoardSpec, SunxiConfig, SunxiSoc, SunxiSocMarker};
use fstart_driver_sunxi::h3_ccu::H3CcuConfig;
use fstart_driver_sunxi::h3_dramc::{H3DramcConfig, SunxiDramcVariant};
use fstart_driver_sunxi::mmc::{SunxiMmcConfig, SunxiMmcController};
use fstart_driver_sunxi::spi::{H3_SPI_DEFAULT_FREQ, SUNXI_SPI_DEFAULT_SIZE, SunxiSpiConfig};

/// Allwinner H3/H2+ (ARMv7) SoC marker.
pub struct H3;

impl SunxiSocMarker for H3 {
    const SOC: SunxiSoc = SunxiSoc::H3;
    type Hw = H3Hw;
}

/// Allwinner H5 (AArch64) SoC marker.
pub struct H5;

impl SunxiSocMarker for H5 {
    const SOC: SunxiSoc = SunxiSoc::H5;
    type Hw = H3Hw;
}

/// H3/H5-specific hardware policy (clocks, DRAM timings, boot media).
#[derive(Debug, Clone, Copy)]
pub struct H3Hw {
    pub ccu: H3CcuConfig,
    pub dram: H3DramcConfig,
    pub mmc0: SunxiMmcConfig,
    pub spi: SunxiSpiConfig,
}

impl H3Hw {
    /// Start an H3/H5 hardware policy with UART0 clocks and default MMC0/SPI0.
    #[must_use]
    pub const fn new(dram: H3DramcConfig) -> Self {
        Self {
            ccu: H3CcuConfig::new(0),
            dram,
            mmc0: SunxiMmcConfig::new(SunxiMmcController::Mmc0),
            spi: SunxiSpiConfig::new(H3_SPI_DEFAULT_FREQ, SUNXI_SPI_DEFAULT_SIZE),
        }
    }

    const fn build(self) -> Self {
        match self.mmc0.controller {
            SunxiMmcController::Mmc0 => {}
        }
        // H3 boards train up to ~600 MHz; the H5 variant's known-good
        // policy is 672 MHz (Orange Pi PC2).
        if self.dram.clock < 24 || self.dram.clock > 768 {
            panic!("H3 DRAM clock is unusable");
        }
        if self.dram.zq == 0 {
            panic!("H3 DRAM ZQ calibration is incomplete");
        }
        Self {
            spi: self.spi.build(),
            ..self
        }
    }
}

impl SunxiConfig<H3> {
    /// Validate and construct a static H3 board configuration at compile time.
    #[must_use]
    pub const fn new(spec: SunxiBoardSpec<H3Hw>) -> Self {
        assert!(
            matches!(spec.hw.dram.variant, SunxiDramcVariant::H3),
            "H3 config requires SunxiDramcVariant::H3"
        );
        spec.validate_board(SunxiSoc::H3);
        Self::from_validated(SunxiBoardSpec {
            hw: spec.hw.build(),
            ..spec
        })
    }
}

impl SunxiConfig<H5> {
    /// Validate and construct a static H5 board configuration at compile time.
    #[must_use]
    pub const fn new(spec: SunxiBoardSpec<H3Hw>) -> Self {
        assert!(
            matches!(spec.hw.dram.variant, SunxiDramcVariant::H5),
            "H5 config requires SunxiDramcVariant::H5"
        );
        spec.validate_board(SunxiSoc::H5);
        Self::from_validated(SunxiBoardSpec {
            hw: spec.hw.build(),
            ..spec
        })
    }
}

#[cfg(all(feature = "stage", any(target_arch = "arm", target_arch = "aarch64")))]
mod stage {
    use super::*;
    use crate::egon::{BootDevice, boot_device_at};
    use crate::layout::{EGON_MMC_HIGH_OFFSET, Layout};
    use crate::stage::{BootMedia, SunxiSocOps, launch_arm_main_stage};
    use fstart_core::description::Range;
    use fstart_core::handoff::StageHandoff;
    use fstart_core::services::{MemoryInit, ServiceError};
    use fstart_driver_sunxi::h3_ccu::H3Ccu;
    use fstart_driver_sunxi::h3_dramc::H3Dramc;
    use fstart_driver_sunxi::mmc::H3Mmc;
    use fstart_driver_sunxi::spi::{H3Spi, H3SpiFlash};
    use fstart_driver_sunxi::spi_nor::SpiNorFlash;
    use fstart_driver_uart::ns16550::Ns16550;

    pub type H3BootMedia = BootMedia<H3Mmc, H3SpiFlash>;

    #[inline(always)]
    fn open_h3_boot_media(
        hw: &'static H3Hw,
        layout: Layout,
    ) -> Result<(H3BootMedia, u64), ServiceError> {
        match boot_device_at(layout.sram_base as usize) {
            BootDevice::Mmc0 => {
                let mut mmc0 = H3Mmc::new_from_config(&hw.mmc0);
                mmc0.init()?;
                Ok((BootMedia::Mmc(mmc0), layout.egon_mmc_offset))
            }
            BootDevice::Mmc0High => {
                let mut mmc0 = H3Mmc::new_from_config(&hw.mmc0);
                mmc0.init()?;
                Ok((BootMedia::Mmc(mmc0), EGON_MMC_HIGH_OFFSET))
            }
            BootDevice::Spi => {
                let mut spi = H3Spi::new_from_config(&hw.spi);
                spi.init()?;
                let flash = SpiNorFlash::from_controller(spi, hw.spi.flash_size);
                flash.probe()?;
                Ok((BootMedia::Spi(flash), 0))
            }
            _ => {
                fstart_log::error!("h3: unsupported eGON boot device");
                Err(ServiceError::NotSupported)
            }
        }
    }

    #[cfg(target_arch = "arm")]
    impl SunxiSocOps for H3 {
        const NAME: &'static str = "h3";
        type Media = H3BootMedia;

        #[inline(always)]
        fn init_clocks(hw: &'static Self::Hw) -> Result<(), ServiceError> {
            H3Ccu::new_from_config(&hw.ccu).init_early()
        }

        #[inline(always)]
        fn init_dram(hw: &'static Self::Hw) -> Result<Range, ServiceError> {
            H3Dramc::new_from_config(&hw.dram).bring_up(())
        }

        #[inline(always)]
        fn open_boot_media(hw: &'static Self::Hw) -> Result<(Self::Media, u64), ServiceError> {
            open_h3_boot_media(hw, Self::SOC.layout())
        }

        fn launch_main_stage(
            spec: &'static SunxiBoardSpec<Self::Hw>,
            console: &'static Ns16550,
            handoff: StageHandoff,
        ) -> ! {
            launch_arm_main_stage::<Self, _, _>(spec, console, handoff, || None)
        }
    }

    #[cfg(target_arch = "aarch64")]
    impl SunxiSocOps for H5 {
        const NAME: &'static str = "h3";
        type Media = H3BootMedia;

        #[inline(always)]
        fn init_clocks(hw: &'static Self::Hw) -> Result<(), ServiceError> {
            H3Ccu::new_from_config(&hw.ccu).init_early()
        }

        #[inline(always)]
        fn init_dram(hw: &'static Self::Hw) -> Result<Range, ServiceError> {
            H3Dramc::new_from_config(&hw.dram).bring_up(())
        }

        #[inline(always)]
        fn open_boot_media(hw: &'static Self::Hw) -> Result<(Self::Media, u64), ServiceError> {
            open_h3_boot_media(hw, Self::SOC.layout())
        }

        fn launch_main_stage(
            spec: &'static SunxiBoardSpec<Self::Hw>,
            console: &'static Ns16550,
            handoff: StageHandoff,
            mmu: crate::mmu::El3Mmu,
        ) -> ! {
            launch_arm_main_stage::<Self, _, _>(
                spec,
                console,
                handoff,
                || {
                    let mut mmc0 = H3Mmc::new_from_config(&spec.hw.mmc0);
                    if mmc0.init().is_ok() {
                        fstart_log::info!("h3 mainstage: SD card detected for UEFI boot");
                        Some(mmc0)
                    } else {
                        fstart_log::info!("h3 mainstage: no SD card detected");
                        None
                    }
                },
                mmu,
            )
        }
    }
}

#[cfg(all(feature = "stage", any(target_arch = "arm", target_arch = "aarch64")))]
pub use stage::H3BootMedia;
