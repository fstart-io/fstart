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

#[derive(Debug, Clone, Copy)]
pub struct BaytrailPlatform {
    pub north: NorthConfig,
    pub south: SouthConfig,
    pub max_cpus: u16,
}

pub struct Baytrail;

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
    const RETAINING_WARM_RESET: bool = true;
    const RAMSTAGE_COMPRESSION: fstart_core::Compression = fstart_core::Compression::Lzma;
    const FIT: bool = false;
    const MICROCODE_SIGNATURES: &'static [&'static str] = &["06-37-08", "06-37-09"];
}

impl crate::IntelPlatformConfig for BaytrailPlatform {
    type Southbridge = fstart_driver_intel::baytrail::BaytrailSouth;
    fn describe_options(&self, each: &mut dyn FnMut(fstart_options::Entry)) {
        crate::facts::describe_chipset::<
            fstart_driver_intel::baytrail::BaytrailNorth,
            fstart_driver_intel::baytrail::BaytrailSouth,
        >(&self.north, &self.south, each);
    }

    fn max_cpus(&self) -> u16 {
        self.max_cpus
    }
}

#[cfg(feature = "bundle")]
mod stage {
    extern crate alloc;

    use super::*;
    use crate::{
        BootPath, BootblockChipset, Chipset, IntelChipsetConfig, IntelNorthbridgeDriver,
        IntelPlatform, IntelSouthbridgeDriver, IntelStages, RamstageChipset,
        chipset::{
            BootstrapWindows, Graphics, Parked, TrainingIdentity, boot_path, detect_dram, park,
        },
        mp::{Cpus, Relocation},
    };
    use alloc::{boxed::Box, vec::Vec};
    use fstart_arch::x86::{cpu::intel::silvermont::SilvermontCpuDriver, mp::MpHandle};
    use fstart_core::services::{FramebufferInfo, ServiceError, memory_detect::E820State};
    use fstart_driver_intel::baytrail::{BaytrailNorth, BaytrailSouth};
    use fstart_driver_intel::restart::Stop;
    use fstart_pci::PciEcam;
    use fstart_store::Store;

    impl IntelStages for Baytrail {
        type Chipset = BaytrailChipset;
        const CACHE_BIOS_WINDOW: bool = false;

        const TRAINING_BUFFERS: Option<crate::memory_cache::TakeTrainingBuffers> = Some(|| {
            static WORK: crate::memory_cache::TrainingWorkspace<
                { fstart_driver_intel::baytrail::raminit::CACHE_BYTES },
            > = crate::memory_cache::TrainingWorkspace::new();
            WORK.take()
        });

        fn bootblock_car_log() -> Option<&'static mut [u8]> {
            static LOG: crate::store::CarLogWorkspace<0x2000> =
                crate::store::CarLogWorkspace::new();
            LOG.take()
        }
    }

    pub struct BaytrailChipset {
        config: &'static BaytrailPlatform,
        north: BaytrailNorth,
        south: BaytrailSouth,
    }

    impl BaytrailChipset {
        fn bind(config: &'static BaytrailPlatform) -> Result<Self, ServiceError> {
            Ok(Self {
                config,
                north: BaytrailNorth::new_from_config(&config.north)?,
                south: BaytrailSouth::new_from_config(&config.south)?,
            })
        }
    }

    impl Chipset for BaytrailChipset {
        type Config = BaytrailPlatform;
        type Northbridge = BaytrailNorth;
        type Southbridge = BaytrailSouth;
        const S3_RESUME: bool = true;

        fn chips(&self) -> (&BaytrailNorth, &BaytrailSouth) {
            (&self.north, &self.south)
        }

        fn chips_mut(&mut self) -> (&mut BaytrailNorth, &mut BaytrailSouth) {
            (&mut self.north, &mut self.south)
        }

        fn training_identity(&self) -> Option<TrainingIdentity> {
            self.north.training_identity().map(TrainingIdentity::new)
        }

        fn reset(&self) -> ! {
            self.south.system_reset()
        }
    }

    impl BootblockChipset for BaytrailChipset {
        fn open(config: &'static BaytrailPlatform) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.north.pre_console_init()?;
            this.south.pre_console_init();
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), Stop> {
            self.south.early_init();
            Ok(())
        }

        fn boot_path(&mut self) -> BootPath {
            boot_path(self.south.detect_s3_resume(), || {
                self.north.detect_warm_reset()
            })
        }

        fn prepare_memory(
            &mut self,
            _boot_path: BootPath,
            _windows: BootstrapWindows,
        ) -> Result<(), Stop> {
            Ok(())
        }

        unsafe fn train_memory(
            &mut self,
            boot_path: BootPath,
            cached: Option<&[u8]>,
            capture: &mut [u8],
        ) -> Result<Option<usize>, Stop> {
            crate::train_from_spds(&mut self.north, &mut self.south, boot_path, cached, capture)
        }

        fn post_dram(&mut self) -> Result<(), Stop> {
            Ok(())
        }

        fn ram_end(&self) -> Result<u64, ServiceError> {
            self.north.bootstrap_ram_end()
        }

        fn publish_memory(&self, store: &mut Store) -> Result<(), ServiceError> {
            crate::memory_info::publish(store, self.north.memory_info().as_ref())
        }
    }

    impl RamstageChipset for BaytrailChipset {
        type Cpus = Cpus<SilvermontCpuDriver>;

        fn open(config: &'static BaytrailPlatform, resume: bool) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.south.set_resume(resume);
            this.north.pre_console_init()?;
            this.south.pre_console_init();
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), Stop> {
            self.south.early_init();
            Ok(())
        }

        unsafe fn detect_memory(
            &mut self,
            e820: &mut E820State,
            _store: &mut Store,
        ) -> Result<(), Stop> {
            detect_dram(Baytrail::NAME, &self.north, e820)?;
            self.north.read_memory_limits();
            self.north.set_refresh_rate();
            self.south.enable_devices();
            Ok(())
        }

        fn set_s3(&mut self, enabled: bool) {
            self.south.set_s3_enabled(enabled);
        }

        unsafe fn start_cpus(&mut self, smm_image: Option<Vec<u8>>) -> Result<Self::Cpus, Stop> {
            let driver = SilvermontCpuDriver::new(fstart_stage::microcode_blob());
            Ok(Cpus::start::<Baytrail, _>(
                driver,
                &self.south,
                self.config.max_cpus,
                smm_image,
            )?)
        }

        fn scan_pci(&mut self) -> Result<Box<PciEcam>, Stop> {
            Ok(crate::pci::scan(&self.north, &self.south, &[])?)
        }

        fn init_devices(&mut self, _pci: &PciEcam, _store: &mut Store) -> Result<(), Stop> {
            self.north.allow_smm_evictions();
            self.north.init_graphics()?;
            Ok(self.south.init_devices()?)
        }

        fn finish_cpus(&mut self, cpus: Self::Cpus) -> Result<MpHandle, ServiceError> {
            cpus.finish::<Baytrail>(
                Relocation::AfterSetup,
                self.south.is_resume(),
                &self.north,
                &self.south,
            )
        }

        fn init_graphics(
            &mut self,
            boot: Graphics<'_>,
        ) -> Result<Option<FramebufferInfo>, ServiceError> {
            match boot {
                Graphics::Cold(memory) => {
                    self.north.publish_opregion(memory);
                    Ok(None)
                }
                Graphics::Resume(opregion) => {
                    self.north.restore_opregion(opregion);
                    Ok(None)
                }
            }
        }

        fn lock_memory(&mut self) -> Result<(), ServiceError> {
            Ok(())
        }

        unsafe fn finish(&mut self, mp: MpHandle) -> Result<Parked, Stop> {
            self.south.lock();
            Ok(park(self, mp))
        }
    }

    impl IntelChipsetConfig for BaytrailPlatform {
        type Northbridge = BaytrailNorth;
        fn northbridge(&'static self) -> &'static NorthConfig {
            &self.north
        }

        fn southbridge(&'static self) -> &'static SouthConfig {
            &self.south
        }
    }
}
