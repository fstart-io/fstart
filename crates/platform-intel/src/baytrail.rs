//! Bay Trail SoC platform: the board's policy built into the north and
//! south cluster configurations the fixed Intel flow binds.
//!
//! The SoC integrates the CPU, so unlike the legacy chipset pairs there is
//! no CPU-package parameter: Silvermont is the CPU.

pub use fstart_driver_intel::baytrail::devices::gfx::{GfxConfig, PanelPipe};
pub use fstart_driver_intel::baytrail::devices::lpe::{CodecClock, LpeConfig};
pub use fstart_driver_intel::baytrail::devices::pcie::PcieConfig;
pub use fstart_driver_intel::baytrail::devices::sata::SataConfig;
pub use fstart_driver_intel::baytrail::devices::scc::SccConfig;
pub use fstart_driver_intel::baytrail::devices::usb::{Usb2Phy, UsbConfig};
pub use fstart_driver_intel::baytrail::devices::{Function, Functions};
pub use fstart_driver_intel::baytrail::gpio::{self, GpioConfig, Pad, Pull, Strength};
pub use fstart_driver_intel::baytrail::lpc::SpiLockdown;
pub use fstart_driver_intel::baytrail::north::SpdSource;
pub use fstart_driver_intel::baytrail::punit::VrPs2;
pub use fstart_driver_intel::baytrail::{NorthConfig, SouthConfig};
pub use fstart_driver_intel::southbridge::pirq::PirqRouting;

/// Board policy for a Bay Trail SoC (coreboot's `soc/intel/baytrail`
/// chip config and the devicetree's function switches).
#[derive(Debug, Clone, Copy)]
pub struct BaytrailConfig {
    north: NorthConfig,
    south: SouthConfig,
    max_cpus: u16,
}

impl BaytrailConfig {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            north: NorthConfig::new(),
            south: SouthConfig::new(),
            max_cpus: 4,
        }
    }

    #[must_use]
    pub const fn max_cpus(mut self, max_cpus: u16) -> Self {
        self.max_cpus = max_cpus;
        self
    }

    /// Where raminit finds the SPD.
    #[must_use]
    pub const fn spd(mut self, spd: SpdSource) -> Self {
        self.north.spd = spd;
        self
    }

    #[must_use]
    pub const fn vr_ps2(mut self, ps2: VrPs2) -> Self {
        self.north.vr_ps2 = ps2;
        self
    }

    /// Keep the DDR3 refresh rate at 1x (`disable_ddr_2x_refresh_rate`).
    #[must_use]
    pub const fn ddr_1x_refresh(mut self) -> Self {
        self.north.ddr_2x_refresh = false;
        self
    }

    #[must_use]
    pub const fn gfx(mut self, gfx: GfxConfig) -> Self {
        self.north.gfx = gfx;
        self
    }

    /// Turn a south cluster function off. Turning the TXE off also skips
    /// its UMA handshake: a TXE hidden after DRAM Init Done locks up.
    #[must_use]
    pub const fn disable(mut self, function: Function) -> Self {
        self.south.disabled = self.south.disabled.with(function);
        if matches!(function, Function::Txe) {
            self.north.txe = false;
        }
        self
    }

    /// Turn several south cluster functions off.
    #[must_use]
    pub const fn disable_all<const N: usize>(mut self, functions: [Function; N]) -> Self {
        let mut i = 0;
        while i < N {
            self = self.disable(functions[i]);
            i += 1;
        }
        self
    }

    /// Bring out the PCU's legacy COM1 (on by default).
    #[must_use]
    pub const fn com1(mut self, enabled: bool) -> Self {
        self.south.com1 = enabled;
        self
    }

    #[must_use]
    pub const fn gpio(mut self, gpio: GpioConfig) -> Self {
        self.south.gpio = gpio;
        self
    }

    #[must_use]
    pub const fn pirq(mut self, routing: PirqRouting) -> Self {
        self.south.pirq = routing;
        self
    }

    /// PIC IRQ per PIRQ in legacy mode; 0 leaves a PIRQ unrouted.
    #[must_use]
    pub const fn pic_routes(mut self, routes: [u8; 8]) -> Self {
        self.south.pic_routes = routes;
        self
    }

    #[must_use]
    pub const fn sata(mut self, sata: SataConfig) -> Self {
        self.south.sata = sata;
        self
    }

    #[must_use]
    pub const fn usb(mut self, usb: UsbConfig) -> Self {
        self.south.usb = usb;
        self
    }

    #[must_use]
    pub const fn pcie(mut self, pcie: PcieConfig) -> Self {
        self.south.pcie = pcie;
        self
    }

    #[must_use]
    pub const fn pcie_wake(mut self, wake: bool) -> Self {
        self.south.pcie_wake = wake;
        self
    }

    #[must_use]
    pub const fn scc(mut self, scc: SccConfig) -> Self {
        self.south.scc = scc;
        self
    }

    #[must_use]
    pub const fn lpss_acpi_mode(mut self, acpi: bool) -> Self {
        self.south.lpss_acpi_mode = acpi;
        self
    }

    #[must_use]
    pub const fn lpe(mut self, lpe: LpeConfig) -> Self {
        self.south.lpe = lpe;
        self
    }

    #[must_use]
    pub const fn disable_slp_x_stretch_sus_fail(mut self, disable: bool) -> Self {
        self.south.disable_slp_x_stretch_sus_fail = disable;
        self
    }

    #[must_use]
    pub const fn spi_lockdown(mut self, lockdown: SpiLockdown) -> Self {
        self.south.spi_lockdown = Some(lockdown);
        self
    }

    #[must_use]
    pub const fn build(self) -> BaytrailPlatform {
        if self.max_cpus == 0 {
            panic!("Bay Trail max_cpus must be non-zero");
        }
        if self.south.sata.port_map & !0x3 != 0 {
            panic!("Bay Trail SATA has two ports");
        }
        if self.south.disabled.hides_function_zero_of_enabled() {
            panic!("Bay Trail: disabling function 0 needs its sibling functions disabled too");
        }
        if self.south.disabled.contains(Function::Txe) == self.north.txe {
            panic!("the TXE handshake must follow the TXE function switch");
        }
        BaytrailPlatform {
            north: self.north,
            south: self.south,
            max_cpus: self.max_cpus,
        }
    }
}

impl Default for BaytrailConfig {
    fn default() -> Self {
        Self::new()
    }
}

/// Built Bay Trail policy: the cluster configs the fixed flow binds.
#[derive(Debug, Clone, Copy)]
pub struct BaytrailPlatform {
    pub north: NorthConfig,
    pub south: SouthConfig,
    pub max_cpus: u16,
}

/// The Bay Trail SoC.
pub struct Baytrail;

/// The Bay Trail devices boards attach to, from the names the drivers give
/// them.
impl fstart_acpi::PcNamespace for Baytrail {
    const LPC: fstart_acpi::AcpiPath = fstart_driver_intel::namespace::lpc::<
        fstart_driver_intel::baytrail::BaytrailNorth,
        fstart_driver_intel::baytrail::BaytrailSouth,
    >();
    const IGD: fstart_acpi::AcpiPath =
        fstart_driver_intel::namespace::igd::<fstart_driver_intel::baytrail::BaytrailNorth>();
}

impl crate::IntelPlatform for Baytrail {
    type Config = BaytrailPlatform;
    const NAME: &'static str = "baytrail";
    /// coreboot's DCACHE_RAM_BASE with its CAR and MRC areas combined.
    const CAR_BASE: u64 = 0xfe00_0000;
    const CAR_SIZE: u64 = 0x1_0000;
    const SLOTS: bool = true;
    /// The choice of a slot checks signatures: 20 KiB in the worst case.
    const BOOTBLOCK_STACK: u64 = 0x5800;
    const RETAINING_WARM_RESET: bool = true;
    const RAMSTAGE_COMPRESSION: fstart_core::Compression = fstart_core::Compression::Lzma;
    const MICROCODE_SIGNATURES: &'static [&'static str] = &["06-37-08", "06-37-09"];
}

impl crate::IntelPlatformConfig for BaytrailPlatform {
    fn describe_options(&self, _each: &mut dyn FnMut(fstart_options::Entry)) {}

    fn max_cpus(&self) -> u16 {
        self.max_cpus
    }
}

#[cfg(feature = "bundle")]
mod stage {
    use super::*;
    use crate::{IntelChipsetConfig, IntelEarlyPlatform};
    use fstart_driver_intel::baytrail::{BaytrailNorth, BaytrailSouth};

    impl IntelEarlyPlatform for Baytrail {
        const RESUME_DISPLAY_INIT: bool = false;

        fn reset_failed_postcar_resume() -> ! {
            BaytrailSouth::reset_failed_resume()
        }

        type Northbridge = BaytrailNorth;
        type Southbridge = BaytrailSouth;
        type Cpu = fstart_arch::x86::cpu::intel::silvermont::SilvermontCpuDriver;
        fn cpu_driver(
            microcode: Option<&'static [u8]>,
            _northbridge: &Self::Northbridge,
            _southbridge: &Self::Southbridge,
        ) -> Self::Cpu {
            Self::Cpu::new(microcode)
        }

        fn training_buffers() -> Option<crate::memory_cache::TrainingBuffers<'static>> {
            static WORK: crate::memory_cache::TrainingWorkspace<
                { fstart_driver_intel::baytrail::raminit::CACHE_BYTES },
            > = crate::memory_cache::TrainingWorkspace::new();
            WORK.take()
        }

        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        unsafe fn slot_flash(
            extent: fstart_driver_intel::southbridge::spi::FlashExtent,
        ) -> Result<crate::SlotFlash, fstart_core::services::ServiceError> {
            // SAFETY: the caller's contract.
            unsafe { crate::SlotFlash::new(extent) }
        }

        #[cfg(feature = "bundle")]
        fn bootblock_car_log() -> Option<&'static mut [u8]> {
            static LOG: crate::store::CarLogWorkspace<0x2000> =
                crate::store::CarLogWorkspace::new();
            LOG.take()
        }
    }

    impl IntelChipsetConfig for BaytrailPlatform {
        type Northbridge = BaytrailNorth;
        type Southbridge = BaytrailSouth;
        fn northbridge(&'static self) -> &'static NorthConfig {
            &self.north
        }
        fn southbridge(&'static self) -> &'static SouthConfig {
            &self.south
        }
    }
}
