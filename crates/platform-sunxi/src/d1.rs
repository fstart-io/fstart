use fstart_core::handoff::HANDOFF_MAX_SIZE;
use fstart_driver_sunxi::d1_ccu::D1CcuConfig;
use fstart_driver_sunxi::d1_dramc::D1DramcConfig;
use fstart_driver_sunxi::mmc::{
    SunxiMmcConfig as D1MmcConfig, SunxiMmcController as D1MmcController,
};

pub const D1_DRAM_BASE: u64 = 0x4000_0000;
pub const D1_DRAM_END: u64 = 0x8000_0000;

#[derive(Debug, Clone, Copy)]
pub struct D1Config {
    pub ccu: D1CcuConfig,
    pub dram: D1DramcConfig,
    pub mmc0: D1MmcConfig,
    pub mainstage_load_addr: u64,
    pub handoff_addr: u64,
    /// Kernel command line patched into the FDT chosen node for Linux boot.
    pub bootargs: &'static str,
    /// DRAM scratch address the patched FDT is written to (0 = no patching).
    pub fdt_dst_addr: u64,
}

impl D1Config {
    #[must_use]
    pub const fn new(dram: D1DramcConfig, mainstage_load_addr: u64, handoff_addr: u64) -> Self {
        Self {
            ccu: D1CcuConfig::new(0),
            dram,
            mmc0: D1MmcConfig::new(D1MmcController::Mmc0),
            mainstage_load_addr,
            handoff_addr,
            bootargs: "",
            fdt_dst_addr: 0,
        }
    }

    #[must_use]
    pub const fn ccu(mut self, ccu: D1CcuConfig) -> Self {
        self.ccu = ccu;
        self
    }

    #[must_use]
    pub const fn bootargs(mut self, bootargs: &'static str) -> Self {
        self.bootargs = bootargs;
        self
    }

    #[must_use]
    pub const fn fdt_dst_addr(mut self, fdt_dst_addr: u64) -> Self {
        self.fdt_dst_addr = fdt_dst_addr;
        self
    }

    #[must_use]
    pub const fn build(self) -> Self {
        if !in_d1_dram(self.mainstage_load_addr) {
            panic!("D1 mainstage load address must be in DRAM");
        }
        if !in_d1_dram(self.handoff_addr) {
            panic!("D1 handoff must be in DRAM");
        }
        match self.handoff_addr.checked_add(HANDOFF_MAX_SIZE as u64) {
            Some(end) if end <= self.mainstage_load_addr => {}
            _ => panic!("D1 handoff must not overlap mainstage load address"),
        }
        if self.dram.dram_clk < 24 || self.dram.dram_clk > 1200 {
            panic!("D1 DRAM clock is unusable");
        }
        if self.dram.dram_zq == 0 {
            panic!("D1 DRAM ZQ calibration is incomplete");
        }
        self
    }
}

const fn in_d1_dram(addr: u64) -> bool {
    addr >= D1_DRAM_BASE && addr < D1_DRAM_END
}

#[cfg(all(feature = "stage", target_arch = "riscv64"))]
mod stage {
    use super::*;
    use fstart_core::services::{MemoryInit, ServiceError};
    use fstart_driver_sunxi::d1_ccu::{D1_EGON_MMC_OFFSET, D1_SRAM_BASE, D1Ccu};
    use fstart_driver_sunxi::d1_dramc::D1Dramc;
    use fstart_driver_sunxi::mmc::D1Mmc;
    use fstart_driver_uart::ns16550::{Ns16550, Ns16550Config};
    use fstart_log::StaticConsole;

    use crate::egon::{BootDevice, boot_device_at};

    #[inline(always)]
    pub fn bootblock(
        config: &'static D1Config,
        slot: &'static StaticConsole<Ns16550>,
        console: Ns16550Config,
    ) -> ! {
        let Err(error) = run_bootblock(config, slot, console);
        fstart_log::error!("d1 bootblock failed: {}", error as u8);
        fstart_arch::halt()
    }

    #[inline(always)]
    fn run_bootblock(
        config: &'static D1Config,
        slot: &'static StaticConsole<Ns16550>,
        console: Ns16550Config,
    ) -> Result<core::convert::Infallible, ServiceError> {
        fstart_stage::anchor::initial_stage();
        D1Ccu::new_from_config(&config.ccu).init();
        crate::stage::console(slot, console)?;
        fstart_log::info!("d1 bootblock: entered");
        let dram = D1Dramc::new_from_config(&config.dram).bring_up(())?;

        let mut mmc0 = D1Mmc::new_from_config(&config.mmc0);
        mmc0.init()?;
        if boot_device_at(D1_SRAM_BASE as usize) != BootDevice::Mmc0 {
            fstart_log::error!("d1: only eGON MMC0 boot is supported");
            return Err(ServiceError::NotSupported);
        }
        crate::stage::enter_dram_stage(
            &mmc0,
            D1_EGON_MMC_OFFSET,
            dram,
            config.mainstage_load_addr,
            config.handoff_addr,
        )
    }

    pub fn main_stage(
        config: &'static D1Config,
        slot: &'static StaticConsole<Ns16550>,
        console: Ns16550Config,
        handoff: usize,
    ) -> ! {
        let handoff = crate::stage::handoff(handoff, config.handoff_addr);
        if crate::stage::console(slot, console).is_err() {
            fstart_arch::halt();
        }
        fstart_log::info!("d1 mainstage: entered");
        fstart_log::info!("d1 mainstage: {} MiB DRAM", handoff.dram_size.get() >> 20);
        fstart_log::info!("d1 mainstage: ready for payload");
        fstart_arch::halt()
    }
}

#[cfg(all(feature = "stage", target_arch = "riscv64"))]
pub use stage::{bootblock, main_stage};
