use fstart_driver_intel::gm965;
pub use fstart_driver_intel::gm965::{Gm965IgdConfig, IntelGm965Config};
use fstart_driver_intel::ich8;
pub use fstart_driver_intel::ich8::{
    HdaConfig, HdaVerbTable, IdeConfig, IntelIch8Config, IoTrapAccess, IoTrapConfig,
    LpcDecodeConfig, LpcFixedIoDecode, LpcFloppyDecode, LpcGenericIoDecode, LpcParallelDecode,
    LpcSerialDecode, PinColor, PinConfig, PinConn, PinConnector, PinDevice, PinGeoLoc, PinLoc,
    SataConfig, SataMode, UsbConfig,
};
use fstart_driver_intel::southbridge::gpio_ich as gpio;
pub use fstart_driver_intel::southbridge::pirq::PirqRouting;
pub use gpio::GpiRoute;

pub const GM965_MCHBAR: u64 = 0xFED1_4000;
pub const GM965_DMIBAR: u64 = 0xFED1_8000;
pub const GM965_EPBAR: u64 = 0xFED1_9000;
pub const GM965_ECAM_BASE: u64 = 0xE000_0000;
pub const GM965_ECAM_BUSES: u16 = 64;
pub const ICH8_RCBA: u64 = 0xFED1_C000;
pub const ICH8_PMBASE: u32 = 0x0500;
pub const ICH8_SMBUS_BASE: u16 = 0x0400;

#[derive(Debug, Clone, Copy)]
pub struct Gm965Ich8Config {
    pub igd: gm965::Gm965IgdConfig,
    pub enable_peg: bool,
    southbridge: IntelIch8Config,
    /// Channel 0 slot 0/1, then channel 1 slot 0/1; zero means absent.
    pub spd_addresses: [u8; 4],
    pub max_cpus: u16,
}

impl Gm965Ich8Config {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            igd: gm965::Gm965IgdConfig::new(),
            enable_peg: false,
            southbridge: IntelIch8Config::new(),
            spd_addresses: [0; 4],
            max_cpus: 1,
        }
    }

    #[must_use]
    pub const fn pirq(mut self, routing: PirqRouting) -> Self {
        self.southbridge.pirq = routing;
        self
    }

    #[must_use]
    pub const fn spd_addresses(mut self, addresses: [u8; 4]) -> Self {
        self.spd_addresses = addresses;
        self
    }

    #[must_use]
    pub const fn max_cpus(mut self, max_cpus: u16) -> Self {
        self.max_cpus = max_cpus;
        self
    }

    #[must_use]
    pub const fn northbridge_config(self) -> gm965::IntelGm965Config {
        let mut config = gm965::IntelGm965Config::new();
        config.mchbar = GM965_MCHBAR;
        config.dmibar = GM965_DMIBAR;
        config.epbar = GM965_EPBAR;
        config.ecam_base = GM965_ECAM_BASE;
        config.ecam_buses = GM965_ECAM_BUSES;
        config.enable_peg = self.enable_peg;
        config.igd = self.igd;
        config.spd_addresses = self.spd_addresses;
        config
    }

    #[must_use]
    pub const fn southbridge_config(self) -> ich8::IntelIch8Config {
        let mut config = self.southbridge;
        config.rcba = ICH8_RCBA;
        config.dmibar = GM965_DMIBAR;
        config.smbus_base = ICH8_SMBUS_BASE;
        config
    }

    /// Probe PEG for a display controller, falling back to the integrated GPU.
    #[must_use]
    pub const fn peg(mut self, enabled: bool) -> Self {
        self.enable_peg = enabled;
        self
    }

    /// SPI hardware-sequencer erase capabilities for the fitted flash.
    #[must_use]
    pub const fn spi_vscc(mut self, value: u16) -> Self {
        self.southbridge.spi_vscc = Some(value);
        self
    }

    #[must_use]
    pub const fn igd(mut self, igd: gm965::Gm965IgdConfig) -> Self {
        self.igd = igd;
        self
    }

    #[must_use]
    pub const fn pcie_port(mut self, port_index: usize, enabled: bool) -> Self {
        if port_index >= self.southbridge.pcie_ports.len() {
            panic!("ICH8 PCIe port index out of range");
        }
        self.southbridge.pcie_ports[port_index] = enabled;
        self
    }

    #[must_use]
    pub const fn lpc_fixed_io(mut self, fixed_io: LpcFixedIoDecode) -> Self {
        self.southbridge.lpc_decode.fixed_io = fixed_io;
        self
    }

    #[must_use]
    pub const fn lpc_generic_io<const N: usize>(mut self, ranges: [LpcGenericIoDecode; N]) -> Self {
        let mut idx = 0;
        while idx < N {
            self.southbridge.lpc_decode.generic_io =
                self.southbridge.lpc_decode.generic_io.push(ranges[idx]);
            idx += 1;
        }
        self
    }

    #[must_use]
    pub const fn gpe0_en(mut self, value: u32) -> Self {
        self.southbridge.gpe0_en = value;
        self
    }

    #[must_use]
    pub const fn gpi_routing(mut self, routing: [GpiRoute; 16]) -> Self {
        self.southbridge.gpi_routing = routing;
        self
    }

    #[must_use]
    pub const fn ide(mut self, ide: IdeConfig) -> Self {
        self.southbridge.ide = Some(ide);
        self
    }

    #[must_use]
    pub const fn sata(mut self, sata: SataConfig) -> Self {
        self.southbridge.sata = Some(sata);
        self
    }

    #[must_use]
    pub const fn usb(mut self, usb: UsbConfig) -> Self {
        self.southbridge.usb = Some(usb);
        self
    }

    #[must_use]
    pub const fn io_traps<const N: usize>(mut self, traps: [IoTrapConfig; N]) -> Self {
        let mut idx = 0;
        while idx < N {
            self.southbridge.io_traps = self.southbridge.io_traps.push(traps[idx]);
            idx += 1;
        }
        self
    }

    #[must_use]
    pub const fn gpio_pins<const N: usize>(mut self, pins: [gpio::GpioPin; N]) -> Self {
        let mut idx = 0;
        while idx < N {
            self.southbridge.gpio.pins = self.southbridge.gpio.pins.push(pins[idx]);
            idx += 1;
        }
        self
    }

    #[must_use]
    pub const fn hda_verb<const P: usize, const E: usize>(
        mut self,
        vendor_id: u32,
        subsystem_id: u32,
        pins: [PinConfig; P],
        extra_verbs: [u32; E],
    ) -> Self {
        let mut table = HdaVerbTable::new(vendor_id, subsystem_id);

        let mut idx = 0;
        while idx < P {
            table = table.pin(pins[idx]);
            idx += 1;
        }
        idx = 0;
        while idx < E {
            table = table.extra_verb(extra_verbs[idx]);
            idx += 1;
        }

        let mut hda = match self.southbridge.hda {
            Some(hda) => hda,
            None => HdaConfig::new(),
        };
        hda = hda.verb(table);
        self.southbridge.hda = Some(hda);
        self
    }

    #[must_use]
    pub const fn build(self) -> Gm965Ich8Platform {
        if self.southbridge.lpc_decode.fixed_io.com_a as u8
            == self.southbridge.lpc_decode.fixed_io.com_b as u8
        {
            panic!("ICH8 COMA and COMB decode the same port");
        }
        if let Some(sata) = self.southbridge.sata
            && sata.ports == 0
        {
            panic!("ICH8 SATA enabled with no ports");
        }

        LpcGenericIoDecode::validate_all(&self.southbridge.lpc_decode.generic_io);
        validate_io_traps(&self.southbridge.io_traps);
        if self.max_cpus == 0 {
            panic!("GM965 max_cpus must be non-zero");
        }

        crate::require_spd_addresses(self.spd_addresses);
        Gm965Ich8Platform {
            northbridge: self.northbridge_config(),
            southbridge: self.southbridge_config(),
            max_cpus: self.max_cpus,
        }
    }
}

const fn validate_io_traps(traps: &fstart_core::ConstVec<IoTrapConfig, 4>) {
    if konst::iter::eval!(
        0..traps.len(),
        any(|idx| { !ich8::valid_io_trap(traps.get(idx)) })
    ) {
        panic!("ICH8 I/O trap is invalid");
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Gm965Ich8Platform {
    pub northbridge: IntelGm965Config,
    pub southbridge: IntelIch8Config,
    pub max_cpus: u16,
}

impl Default for Gm965Ich8Config {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Gm965Ich8<C>(core::marker::PhantomData<C>);

impl<C> fstart_acpi::PcNamespace for Gm965Ich8<C> {
    const LPC: fstart_acpi::AcpiPath = fstart_driver_intel::namespace::lpc::<
        fstart_driver_intel::gm965::IntelGm965,
        fstart_driver_intel::ich8::IntelIch8,
    >();
    const IGD: fstart_acpi::AcpiPath =
        fstart_driver_intel::namespace::igd::<fstart_driver_intel::gm965::IntelGm965>();
}

impl<C: crate::legacy_cpu::LegacyCpu> crate::IntelPlatform for Gm965Ich8<C> {
    type Config = Gm965Ich8Platform;
    const NAME: &'static str = "gm965/ich8";
    const CAR_BASE: u64 = C::CAR_BASE;
    const CAR_SIZE: u64 = C::CAR_SIZE;
    const FIT: bool = false;
    const RETAINING_WARM_RESET: bool = false;
    const MICROCODE_SIGNATURES: &'static [&'static str] = C::MICROCODE_SIGNATURES;
    const MICROCODE_PLATFORMS: fstart_core::intel_microcode::PlatformFlags = C::MICROCODE_PLATFORMS;
}

impl crate::IntelPlatformConfig for Gm965Ich8Platform {
    fn describe_options(&self, each: &mut dyn FnMut(fstart_options::Entry)) {
        crate::facts::describe_chipset::<
            fstart_driver_intel::gm965::IntelGm965,
            fstart_driver_intel::ich8::IntelIch8,
        >(&self.northbridge, &self.southbridge, each);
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
        legacy_cpu::{CpuPowerPolicy, LegacyCpu},
        mp::{Cpus, Relocation},
    };
    use alloc::{boxed::Box, vec::Vec};
    use core::marker::PhantomData;
    use fstart_arch::x86::mp::MpHandle;
    use fstart_core::services::{
        FramebufferInfo, ServiceError,
        memory_detect::{E820State, MemoryDetector as _},
    };
    use fstart_driver_intel::{gm965::IntelGm965, ich8::IntelIch8};
    use fstart_pci::PciEcam;
    use fstart_store::Store;

    impl<C: LegacyCpu> IntelStages for Gm965Ich8<C> {
        type Chipset = Gm965Chipset<C>;
        const CACHE_BIOS_WINDOW: bool = false;

        const TRAINING_BUFFERS: Option<crate::memory_cache::TakeTrainingBuffers> = Some(|| {
            static WORKSPACE: crate::memory_cache::TrainingWorkspace<768> =
                crate::memory_cache::TrainingWorkspace::new();
            WORKSPACE.take()
        });
    }

    pub struct Gm965Chipset<C> {
        config: &'static Gm965Ich8Platform,
        gmch: IntelGm965,
        ich: IntelIch8,
        _cpu: PhantomData<C>,
    }

    impl<C> Gm965Chipset<C> {
        fn bind(config: &'static Gm965Ich8Platform) -> Result<Self, ServiceError> {
            Ok(Self {
                config,
                gmch: IntelGm965::new_from_config(&config.northbridge)?,
                ich: IntelIch8::new_from_config(&config.southbridge)?,
                _cpu: PhantomData,
            })
        }
    }

    impl<C: LegacyCpu> Chipset for Gm965Chipset<C> {
        type Config = Gm965Ich8Platform;
        type Northbridge = IntelGm965;
        type Southbridge = IntelIch8;
        /// Enable the implemented retained-memory path for hardware testing.
        /// Training identity/frequency and retained-stage checks still apply.
        const S3_RESUME: bool = true;

        fn chips(&self) -> (&IntelGm965, &IntelIch8) {
            (&self.gmch, &self.ich)
        }

        fn chips_mut(&mut self) -> (&mut IntelGm965, &mut IntelIch8) {
            (&mut self.gmch, &mut self.ich)
        }

        fn training_identity(&self) -> Option<TrainingIdentity> {
            self.gmch.training_identity().map(TrainingIdentity::new)
        }

        fn reset(&self) -> ! {
            if self.ich.is_resume() {
                self.gmch.prepare_resume_reset();
            }
            Self::Southbridge::reset_failed_resume()
        }
    }

    impl<C: LegacyCpu> BootblockChipset for Gm965Chipset<C> {
        fn open(config: &'static Gm965Ich8Platform) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.gmch.pre_console_init()?;
            this.ich.pre_console_init();
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), ServiceError> {
            self.gmch.early_init();
            self.ich.early_init();
            Ok(())
        }

        /// Nothing tells whether DRAM kept its content over a warm reset.
        fn boot_path(&mut self) -> BootPath {
            boot_path(self.ich.detect_s3_resume(), || false)
        }

        fn prepare_memory(
            &mut self,
            _boot_path: BootPath,
            _windows: BootstrapWindows,
        ) -> Result<(), ServiceError> {
            Ok(())
        }

        unsafe fn train_memory(
            &mut self,
            boot_path: BootPath,
            cached: Option<&[u8]>,
            capture: &mut [u8],
        ) -> Result<Option<usize>, ServiceError> {
            crate::train_from_spds(&mut self.gmch, &mut self.ich, boot_path, cached, capture)
        }

        /// The two ends of DMI wait for each other.
        fn post_dram(&mut self) -> Result<(), ServiceError> {
            self.ich.setup_dmi();
            self.gmch.negotiate_dmi()?;
            self.ich.poll_vc1()?;
            self.gmch.init_pm_and_igd();
            Ok(())
        }

        fn ram_end(&self) -> Result<u64, ServiceError> {
            self.gmch.total_ram_bytes()
        }

        fn publish_memory(&self, store: &mut Store) -> Result<(), ServiceError> {
            crate::memory_info::publish(store, self.gmch.memory_info().as_ref())
        }
    }

    impl<C: LegacyCpu> RamstageChipset for Gm965Chipset<C> {
        type Cpus = Cpus<C::Driver>;

        fn open(config: &'static Gm965Ich8Platform, resume: bool) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.ich.set_resume(resume);
            this.gmch.pre_console_init()?;
            this.ich.pre_console_init();
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), ServiceError> {
            self.gmch.ramstage_early_init();
            self.ich.early_init();
            Ok(())
        }

        unsafe fn detect_memory(
            &mut self,
            e820: &mut E820State,
            _store: &mut Store,
        ) -> Result<(), ServiceError> {
            detect_dram(Gm965Ich8::<C>::NAME, &self.gmch, e820)?;
            self.gmch.bound_pci_memory(e820);
            Ok(())
        }

        /// The tables of the GMCH offer S3, not those of the ICH.
        fn set_s3(&mut self, enabled: bool) {
            self.gmch.set_s3_enabled(enabled);
        }

        unsafe fn start_cpus(
            &mut self,
            smm_image: Option<Vec<u8>>,
        ) -> Result<Self::Cpus, ServiceError> {
            let driver = C::cpu_driver(
                ICH8_PMBASE,
                fstart_stage::microcode_blob(),
                CpuPowerPolicy::default(),
            );
            Cpus::start::<Gm965Ich8<C>, _>(driver, &self.ich, self.config.max_cpus, smm_image)
        }

        fn scan_pci(&mut self) -> Result<Box<PciEcam>, ServiceError> {
            crate::pci::scan(&self.gmch, &self.ich, &[])
        }

        fn init_devices(&mut self, _pci: &PciEcam, _store: &mut Store) -> Result<(), ServiceError> {
            self.gmch.init_dma_remap_and_peg();
            self.ich.init_devices();
            Ok(())
        }

        fn finish_cpus(&mut self, cpus: Self::Cpus) -> Result<MpHandle, ServiceError> {
            cpus.finish::<Gm965Ich8<C>>(
                Relocation::AfterSetup,
                self.ich.is_resume(),
                &self.gmch,
                &self.ich,
            )
        }

        fn init_graphics(
            &mut self,
            boot: Graphics<'_>,
        ) -> Result<Option<FramebufferInfo>, ServiceError> {
            match boot {
                Graphics::Cold(memory) => {
                    self.gmch.init_graphics();
                    self.gmch.init_display(memory)?;
                    Ok(self.gmch.framebuffer_info())
                }
                Graphics::Resume(opregion) => {
                    self.gmch.restore_opregion(opregion);
                    Ok(None)
                }
            }
        }

        fn lock_memory(&mut self) -> Result<(), ServiceError> {
            Ok(())
        }

        unsafe fn finish(&mut self, mp: MpHandle) -> Result<Parked, ServiceError> {
            self.ich.lock();
            Ok(park(self, mp))
        }
    }

    impl IntelChipsetConfig for Gm965Ich8Platform {
        type Northbridge = IntelGm965;
        type Southbridge = IntelIch8;
        fn northbridge(&'static self) -> &'static IntelGm965Config {
            &self.northbridge
        }

        fn southbridge(&'static self) -> &'static IntelIch8Config {
            &self.southbridge
        }
    }
}
