//! Allwinner D1 (sun20i) hardware configuration and stage hooks.
//!
//! The D1 BROM loads the eGON bootblock into SRAM at `0x0002_0000` and enters
//! it in RISC-V M-mode (the C906 vendor-CSR setup lives in the platform's
//! `entry_riscv64.S`).

use crate::facts::{SunxiBoardSpec, SunxiConfig, SunxiSoc, SunxiSocMarker};
use fstart_driver_sunxi::d1_ccu::D1CcuConfig;
use fstart_driver_sunxi::d1_dramc::D1DramcConfig;
use fstart_driver_sunxi::mmc::{SunxiMmcConfig, SunxiMmcController};

/// Allwinner D1 (RISC-V) SoC marker.
pub struct D1;

impl SunxiSocMarker for D1 {
    const SOC: SunxiSoc = SunxiSoc::D1;
    type Hw = D1Hw;
}

/// D1-specific hardware policy (clocks, DRAM timings, boot media).
#[derive(Debug, Clone, Copy)]
pub struct D1Hw {
    pub ccu: D1CcuConfig,
    pub dram: D1DramcConfig,
    pub mmc0: SunxiMmcConfig,
}

impl D1Hw {
    /// Start a D1 hardware policy with UART0 clocks and MMC0.
    #[must_use]
    pub const fn new(dram: D1DramcConfig) -> Self {
        Self {
            ccu: D1CcuConfig::new(0),
            dram,
            mmc0: SunxiMmcConfig::new(SunxiMmcController::Mmc0),
        }
    }

    const fn build(self) -> Self {
        if self.dram.dram_clk < 24 || self.dram.dram_clk > 1200 {
            panic!("D1 DRAM clock is unusable");
        }
        if self.dram.dram_zq == 0 {
            panic!("D1 DRAM ZQ calibration is incomplete");
        }
        self
    }
}

impl SunxiConfig<D1> {
    /// Validate and construct a static D1 board configuration at compile time.
    #[must_use]
    pub const fn new(spec: SunxiBoardSpec<D1Hw>) -> Self {
        spec.validate_board(SunxiSoc::D1);
        Self::from_validated(SunxiBoardSpec {
            hw: spec.hw.build(),
            ..spec
        })
    }
}

#[cfg(all(feature = "stage", target_arch = "riscv64"))]
mod stage {
    use super::*;
    use crate::egon::{BootDevice, boot_device_at};
    use crate::layout::{OPENSBI_ADDR, OPENSBI_SIZE};
    use crate::stage::{DramStage, SunxiSocOps};
    use fstart_core::description::Range;
    use fstart_core::handoff::StageHandoff;
    use fstart_core::services::{MemoryInit, ServiceError};
    use fstart_driver_sunxi::d1_ccu::D1Ccu;
    use fstart_driver_sunxi::d1_dramc::D1Dramc;
    use fstart_driver_sunxi::mmc::D1Mmc;
    use fstart_driver_uart::ns16550::Ns16550;

    impl SunxiSocOps for D1 {
        const NAME: &'static str = "d1";
        type Media = D1Mmc;

        #[inline(always)]
        fn init_clocks(hw: &'static Self::Hw) -> Result<(), ServiceError> {
            D1Ccu::new_from_config(&hw.ccu).init();
            Ok(())
        }

        #[inline(always)]
        fn init_dram(hw: &'static Self::Hw) -> Result<Range, ServiceError> {
            D1Dramc::new_from_config(&hw.dram).bring_up(())
        }

        #[inline(always)]
        fn open_boot_media(hw: &'static Self::Hw) -> Result<(Self::Media, u64), ServiceError> {
            let layout = Self::SOC.layout();
            if boot_device_at(layout.sram_base as usize) != BootDevice::Mmc0 {
                fstart_log::error!("d1: only eGON MMC0 boot is supported");
                return Err(ServiceError::NotSupported);
            }
            let mut mmc0 = D1Mmc::new_from_config(&hw.mmc0);
            mmc0.init()?;
            Ok((mmc0, layout.egon_mmc_offset))
        }

        /// OpenSBI takes over M-mode and enters the kernel in S-mode.
        fn launch_main_stage(
            spec: &'static SunxiBoardSpec<Self::Hw>,
            console: &'static Ns16550,
            handoff: StageHandoff,
        ) -> ! {
            let layout = Self::SOC.layout();
            let Ok((media, media_base)) = Self::open_boot_media(&spec.hw) else {
                fstart_stage::fail("d1 boot media")
            };
            DramStage::<D1Mmc>::new(
                Self::NAME,
                console,
                media,
                media_base,
                &handoff,
                layout.dram_base,
            )
            .with_firmware_window(OPENSBI_ADDR, OPENSBI_SIZE)
            .boot(
                layout.handoff_addr,
                spec.kernel_load_addr,
                spec.bootargs,
                spec.dtb_addr,
            )
        }
    }
}
