//! Allwinner A20 (sun7i) hardware configuration and stage hooks.

use crate::facts::{SunxiBoardSpec, SunxiConfig, SunxiSoc, SunxiSocMarker};
use fstart_driver_sunxi::a20_ccu::{A20CcuConfig, A20Uart};
use fstart_driver_sunxi::a20_dramc::A20DramcConfig;
use fstart_driver_sunxi::mmc::{SunxiMmcConfig, SunxiMmcController};
use fstart_driver_sunxi::spi::{A20_SPI_DEFAULT_FREQ, SUNXI_SPI_DEFAULT_SIZE, SunxiSpiConfig};

/// Allwinner A20 SoC marker.
pub struct A20;

impl SunxiSocMarker for A20 {
    const SOC: SunxiSoc = SunxiSoc::A20;
    type Hw = A20Hw;
}

/// A20-specific hardware policy (clocks, DRAM timings, boot media).
#[derive(Debug, Clone, Copy)]
pub struct A20Hw {
    pub ccu: A20CcuConfig,
    pub dram: A20DramcConfig,
    pub mmc0: SunxiMmcConfig,
    pub spi: SunxiSpiConfig,
}

impl A20Hw {
    /// Start an A20 hardware policy with UART0 clocks and default MMC0/SPI0.
    #[must_use]
    pub const fn new(dram: A20DramcConfig) -> Self {
        Self {
            ccu: A20CcuConfig::new(A20Uart::Uart0),
            dram,
            mmc0: SunxiMmcConfig::new(SunxiMmcController::Mmc0),
            spi: SunxiSpiConfig::new(A20_SPI_DEFAULT_FREQ, SUNXI_SPI_DEFAULT_SIZE),
        }
    }

    const fn build(self) -> Self {
        match self.mmc0.controller {
            SunxiMmcController::Mmc0 => {}
        }
        if self.dram.clock < 24 || self.dram.clock > 600 {
            panic!("A20 DRAM clock is unusable");
        }
        if self.dram.cas < 4 || self.dram.cas > 10 {
            panic!("A20 DRAM CAS is unusable");
        }
        if self.dram.zq == 0 || self.dram.tpr0 == 0 || self.dram.tpr1 == 0 || self.dram.tpr2 == 0 {
            panic!("A20 DRAM timing is incomplete");
        }
        Self {
            spi: self.spi.build(),
            ..self
        }
    }
}

impl SunxiConfig<A20> {
    /// Validate and construct a static A20 board configuration at compile time.
    #[must_use]
    pub const fn new(spec: SunxiBoardSpec<A20Hw>) -> Self {
        spec.validate_board(SunxiSoc::A20);
        Self::from_validated(SunxiBoardSpec {
            hw: spec.hw.build(),
            ..spec
        })
    }
}

#[cfg(all(feature = "stage", target_arch = "arm"))]
mod stage {
    use super::*;
    use crate::egon::{BootDevice, boot_device_at};
    use crate::stage::{BootMedia, SunxiSocOps, launch_arm_main_stage};
    use fstart_core::description::Range;
    use fstart_core::handoff::StageHandoff;
    use fstart_core::services::{MemoryInit, ServiceError};
    use fstart_driver_sunxi::a20_ccu::A20Ccu;
    use fstart_driver_sunxi::a20_dramc::A20Dramc;
    use fstart_driver_sunxi::mmc::A20Mmc;
    use fstart_driver_sunxi::spi::{A20Spi, A20SpiFlash};
    use fstart_driver_sunxi::spi_nor::SpiNorFlash;
    use fstart_driver_uart::ns16550::Ns16550;

    pub type A20BootMedia = BootMedia<A20Mmc, A20SpiFlash>;

    impl SunxiSocOps for A20 {
        const NAME: &'static str = "a20";
        type Media = A20BootMedia;

        #[inline(always)]
        fn init_clocks(hw: &'static Self::Hw) -> Result<(), ServiceError> {
            A20Ccu::new_from_config(&hw.ccu).init_early()
        }

        #[inline(always)]
        fn init_dram(hw: &'static Self::Hw) -> Result<Range, ServiceError> {
            A20Dramc::new_from_config(&hw.dram).bring_up(())
        }

        #[inline(always)]
        fn open_boot_media(hw: &'static Self::Hw) -> Result<(Self::Media, u64), ServiceError> {
            let layout = Self::SOC.layout();
            match boot_device_at(layout.sram_base as usize) {
                BootDevice::Mmc0 => {
                    let mut mmc0 = A20Mmc::new_from_config(&hw.mmc0);
                    mmc0.init()?;
                    Ok((BootMedia::Mmc(mmc0), layout.egon_mmc_offset))
                }
                BootDevice::Spi => {
                    let mut spi = A20Spi::new_from_config(&hw.spi);
                    spi.init()?;
                    let flash = SpiNorFlash::from_controller(spi, hw.spi.flash_size);
                    flash.probe()?;
                    Ok((BootMedia::Spi(flash), 0))
                }
                _ => {
                    fstart_log::error!("a20: unsupported eGON boot device");
                    Err(ServiceError::NotSupported)
                }
            }
        }

        fn launch_main_stage(
            spec: &'static SunxiBoardSpec<Self::Hw>,
            console: &'static Ns16550,
            handoff: StageHandoff,
        ) -> ! {
            launch_arm_main_stage::<Self, _, _>(spec, console, handoff, || None)
        }
    }
}

#[cfg(all(feature = "stage", target_arch = "arm"))]
pub use stage::A20BootMedia;
