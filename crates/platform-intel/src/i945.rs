use fstart_driver_intel::i945;
pub use fstart_driver_intel::i945::{I945IgdConfig, I945Variant, IntelI945Config};
use fstart_driver_intel::ich7;
pub use fstart_driver_intel::ich7::{
    GpiRoute, HdaConfig, HdaVerbTable, IdeConfig, IntelIch7Config, LpcDecodeConfig,
    LpcFixedIoDecode, LpcFloppyDecode, LpcGenericIoDecode, LpcParallelDecode, LpcSerialDecode,
    PinColor, PinConfig, PinConn, PinConnector, PinDevice, PinGeoLoc, PinLoc, SataConfig, SataMode,
    UsbConfig,
};
use fstart_driver_intel::southbridge::gpio_ich as gpio;
pub use fstart_driver_intel::southbridge::pirq::PirqRouting;
pub use fstart_driver_intel::southbridge::pmio_ich::Ich7Gpe;

pub const I945_MCHBAR: u64 = 0xFED1_4000;
pub const I945_DMIBAR: u64 = 0xFED1_8000;
pub const I945_EPBAR: u64 = 0xFED1_9000;
pub const I945_ECAM_BASE: u64 = 0xF000_0000;
pub const I945_ECAM_BUSES: u16 = 64;
pub const ICH7_RCBA: u64 = 0xFED1_C000;
pub const ICH7_PMBASE: u32 = 0x0500;
pub const ICH7_SMBUS_BASE: u16 = 0x0400;

#[derive(Debug, Clone, Copy)]
pub struct I945Ich7Config(I945Ich7Platform);

impl I945Ich7Config {
    #[must_use]
    pub const fn new() -> Self {
        let mut northbridge = IntelI945Config::new();
        northbridge.mchbar = I945_MCHBAR;
        northbridge.dmibar = I945_DMIBAR;
        northbridge.epbar = I945_EPBAR;
        northbridge.ecam_base = I945_ECAM_BASE;
        northbridge.ecam_buses = I945_ECAM_BUSES;
        northbridge.rcba = ICH7_RCBA;
        let mut southbridge = IntelIch7Config::new();
        southbridge.rcba = ICH7_RCBA;
        southbridge.smbus_base = ICH7_SMBUS_BASE;
        Self(I945Ich7Platform {
            northbridge,
            southbridge,
            max_cpus: 1,
        })
    }

    #[must_use]
    pub const fn igd(mut self, igd: i945::I945IgdConfig) -> Self {
        self.0.northbridge.igd = igd;
        self
    }

    #[must_use]
    pub const fn max_cpus(mut self, max_cpus: u16) -> Self {
        self.0.max_cpus = max_cpus;
        self
    }
    #[must_use]
    pub const fn variant(mut self, variant: I945Variant) -> Self {
        self.0.northbridge.variant = variant;
        self
    }
    #[must_use]
    pub const fn gfx_gms(mut self, gms: u8) -> Self {
        self.0.northbridge.gfx_gms = gms;
        self
    }
    #[must_use]
    pub const fn pci_mmio_size(mut self, size_mb: u32) -> Self {
        self.0.northbridge.pci_mmio_size = size_mb;
        self
    }
    #[must_use]
    pub const fn pcie_port(mut self, port_index: usize, enabled: bool) -> Self {
        if port_index >= self.0.southbridge.pcie_ports.len() {
            panic!("ICH7 PCIe port index out of range");
        }
        self.0.southbridge.pcie_ports[port_index] = enabled;
        self
    }
    #[must_use]
    pub const fn pirq_routing(mut self, routing: [u8; 8]) -> Self {
        self.0.southbridge.pirq_routing = routing;
        self
    }
    #[must_use]
    pub const fn pirq(mut self, routing: PirqRouting) -> Self {
        self.0.southbridge.pirq = routing;
        self
    }
    #[must_use]
    pub const fn ide(mut self, ide: IdeConfig) -> Self {
        self.0.southbridge.ide = Some(ide);
        self
    }
    #[must_use]
    pub const fn c4_on_c3(mut self, enable: bool) -> Self {
        self.0.southbridge.c4_on_c3 = enable;
        self
    }
    #[must_use]
    pub const fn spd_addresses(mut self, addresses: [u8; 4]) -> Self {
        self.0.northbridge.spd_addresses = addresses;
        self
    }
    #[must_use]
    pub const fn gpi_routing(mut self, routing: [GpiRoute; 16]) -> Self {
        self.0.southbridge.gpi_routing = routing;
        self
    }
    #[must_use]
    pub const fn lan(mut self, present: bool) -> Self {
        self.0.southbridge.lan = present;
        self
    }
    #[must_use]
    pub const fn ac97_audio(mut self, present: bool) -> Self {
        self.0.southbridge.ac97_audio = present;
        self
    }
    #[must_use]
    pub const fn ac97_modem(mut self, present: bool) -> Self {
        self.0.southbridge.ac97_modem = present;
        self
    }
    #[must_use]
    pub const fn lpc_fixed_io(mut self, fixed_io: LpcFixedIoDecode) -> Self {
        self.0.southbridge.lpc_decode.fixed_io = fixed_io;
        self
    }
    #[must_use]
    pub const fn lpc_generic_io<const N: usize>(mut self, ranges: [LpcGenericIoDecode; N]) -> Self {
        let mut idx = 0;
        while idx < N {
            self.0.southbridge.lpc_decode.generic_io =
                self.0.southbridge.lpc_decode.generic_io.push(ranges[idx]);
            idx += 1;
        }
        self
    }
    #[must_use]
    pub const fn gpe0_en(mut self, value: u32) -> Self {
        self.0.southbridge.gpe0_en = value;
        self
    }

    /// Enable named ACPI events; GPIO events use physical pin numbers.
    #[must_use]
    pub const fn gpe_events<const N: usize>(mut self, events: [Ich7Gpe; N]) -> Self {
        self.0.southbridge.gpe0_en = 0;
        let mut index = 0;
        while index < N {
            self.0.southbridge.gpe0_en |= events[index].encode();
            index += 1;
        }
        self
    }
    #[must_use]
    pub const fn sata(mut self, sata: SataConfig) -> Self {
        self.0.southbridge.sata = Some(sata);
        self
    }
    #[must_use]
    pub const fn usb(mut self, usb: UsbConfig) -> Self {
        self.0.southbridge.usb = Some(usb);
        self
    }
    #[must_use]
    pub const fn hda(mut self, hda: HdaConfig) -> Self {
        self.0.southbridge.hda = Some(hda);
        self
    }
    #[must_use]
    pub const fn gpio_pins<const N: usize>(mut self, pins: [gpio::GpioPin; N]) -> Self {
        let mut idx = 0;
        while idx < N {
            self.0.southbridge.gpio.pins = self.0.southbridge.gpio.pins.push(pins[idx]);
            idx += 1;
        }
        self
    }
    #[must_use]
    pub const fn build(self) -> I945Ich7Platform {
        if self.0.southbridge.lpc_decode.fixed_io.com_a as u8
            == self.0.southbridge.lpc_decode.fixed_io.com_b as u8
        {
            panic!("ICH7 COMA and COMB decode the same port");
        }
        if let Some(sata) = self.0.southbridge.sata
            && !ich7::valid_sata_ports(sata.ports)
        {
            panic!("ICH7 SATA enabled with invalid ports");
        }
        LpcGenericIoDecode::validate_all(&self.0.southbridge.lpc_decode.generic_io);
        validate_pirq_routing(&self.0.southbridge.pirq_routing);
        if !ich7::valid_gpe0_en(self.0.southbridge.gpe0_en) {
            panic!("ICH7 GPE0 enable has reserved bits set");
        }
        if self.0.northbridge.gfx_gms > 7 {
            panic!("i945 GMS must be 0..=7");
        }
        if self.0.max_cpus == 0 {
            panic!("i945 max_cpus must be non-zero");
        }
        crate::require_spd_addresses(self.0.northbridge.spd_addresses);
        self.0
    }
}

const fn validate_pirq_routing(routing: &[u8; 8]) {
    if konst::iter::eval!(
        0..routing.len(),
        any(|idx| { !ich7::valid_pirq_route(routing[idx]) })
    ) {
        panic!("ICH7 PIRQ route is invalid");
    }
}

#[derive(Debug, Clone, Copy)]
pub struct I945Ich7Platform {
    pub northbridge: IntelI945Config,
    pub southbridge: IntelIch7Config,
    pub max_cpus: u16,
}

impl Default for I945Ich7Config {
    fn default() -> Self {
        Self::new()
    }
}

pub struct I945Ich7<C>(core::marker::PhantomData<C>);

impl<C> fstart_acpi::PcNamespace for I945Ich7<C> {
    const LPC: fstart_acpi::AcpiPath = fstart_driver_intel::namespace::lpc::<
        fstart_driver_intel::i945::IntelI945,
        fstart_driver_intel::ich7::IntelIch7,
    >();
    const IGD: fstart_acpi::AcpiPath =
        fstart_driver_intel::namespace::igd::<fstart_driver_intel::i945::IntelI945>();
}

impl<C: crate::legacy_cpu::LegacyCpu> crate::IntelPlatform for I945Ich7<C> {
    type Config = I945Ich7Platform;
    const NAME: &'static str = "i945/ich7";
    const CAR_BASE: u64 = C::CAR_BASE;
    const CAR_SIZE: u64 = C::CAR_SIZE;
    const FIT: bool = false;
    const RETAINING_WARM_RESET: bool = false;
    const MICROCODE_SIGNATURES: &'static [&'static str] = C::MICROCODE_SIGNATURES;
    const MICROCODE_PLATFORMS: fstart_core::intel_microcode::PlatformFlags = C::MICROCODE_PLATFORMS;
}

impl crate::IntelPlatformConfig for I945Ich7Platform {
    fn describe_options(&self, each: &mut dyn FnMut(fstart_options::Entry)) {
        crate::facts::describe_chipset::<
            fstart_driver_intel::i945::IntelI945,
            fstart_driver_intel::ich7::IntelIch7,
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
    use fstart_driver_intel::{i945::IntelI945, ich7::IntelIch7};
    use fstart_pci::PciEcam;
    use fstart_store::Store;

    impl<C: LegacyCpu> IntelStages for I945Ich7<C> {
        type Chipset = I945Chipset<C>;
        const CACHE_BIOS_WINDOW: bool = false;

        const TRAINING_BUFFERS: Option<crate::memory_cache::TakeTrainingBuffers> = None;
    }

    pub struct I945Chipset<C> {
        config: &'static I945Ich7Platform,
        gmch: IntelI945,
        ich: IntelIch7,
        _cpu: PhantomData<C>,
    }

    impl<C> I945Chipset<C> {
        fn bind(config: &'static I945Ich7Platform) -> Result<Self, ServiceError> {
            Ok(Self {
                config,
                gmch: IntelI945::new_from_config(&config.northbridge)?,
                ich: IntelIch7::new_from_config(&config.southbridge)?,
                _cpu: PhantomData,
            })
        }
    }

    impl<C: LegacyCpu> Chipset for I945Chipset<C> {
        type Config = I945Ich7Platform;
        type Northbridge = IntelI945;
        type Southbridge = IntelIch7;
        /// Nothing keeps the training of its memory.
        const S3_RESUME: bool = false;

        fn chips(&self) -> (&IntelI945, &IntelIch7) {
            (&self.gmch, &self.ich)
        }

        fn chips_mut(&mut self) -> (&mut IntelI945, &mut IntelIch7) {
            (&mut self.gmch, &mut self.ich)
        }

        fn training_identity(&self) -> Option<TrainingIdentity> {
            None
        }

        fn reset(&self) -> ! {
            Self::Southbridge::reset_failed_resume()
        }
    }

    impl<C: LegacyCpu> BootblockChipset for I945Chipset<C> {
        fn open(config: &'static I945Ich7Platform) -> Result<Self, ServiceError> {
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

        fn boot_path(&mut self) -> BootPath {
            boot_path(self.ich.detect_s3_resume(), || {
                self.gmch.detect_warm_reset()
            })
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

        fn post_dram(&mut self) -> Result<(), ServiceError> {
            self.gmch.late_initialization();
            self.ich.route_interrupts();
            Ok(())
        }

        fn ram_end(&self) -> Result<u64, ServiceError> {
            self.gmch.total_ram_bytes()
        }

        fn publish_memory(&self, store: &mut Store) -> Result<(), ServiceError> {
            crate::memory_info::publish(store, self.gmch.memory_info().as_ref())
        }
    }

    impl<C: LegacyCpu> RamstageChipset for I945Chipset<C> {
        type Cpus = Cpus<C::Driver>;

        fn open(config: &'static I945Ich7Platform, resume: bool) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.ich.set_resume(resume);
            this.gmch.pre_console_init()?;
            this.ich.pre_console_init();
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), ServiceError> {
            self.gmch.early_init();
            self.ich.early_init();
            Ok(())
        }

        unsafe fn detect_memory(
            &mut self,
            e820: &mut E820State,
            _store: &mut Store,
        ) -> Result<(), ServiceError> {
            detect_dram(I945Ich7::<C>::NAME, &self.gmch, e820)?;
            self.gmch.bound_pci_memory(e820);
            Ok(())
        }

        fn set_s3(&mut self, enabled: bool) {
            self.ich.set_s3_enabled(enabled);
        }

        unsafe fn start_cpus(
            &mut self,
            smm_image: Option<Vec<u8>>,
        ) -> Result<Self::Cpus, ServiceError> {
            let driver = C::cpu_driver(
                ICH7_PMBASE,
                fstart_stage::microcode_blob(),
                CpuPowerPolicy::default(),
            );
            Cpus::start::<I945Ich7<C>, _>(driver, &self.ich, self.config.max_cpus, smm_image)
        }

        fn scan_pci(&mut self) -> Result<Box<PciEcam>, ServiceError> {
            crate::pci::scan(&self.gmch, &self.ich, &[])
        }

        fn init_devices(&mut self, _pci: &PciEcam, _store: &mut Store) -> Result<(), ServiceError> {
            self.ich.init_devices();
            Ok(())
        }

        fn finish_cpus(&mut self, cpus: Self::Cpus) -> Result<MpHandle, ServiceError> {
            cpus.finish::<I945Ich7<C>>(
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
            let Graphics::Cold(memory) = boot else {
                return Ok(None);
            };
            self.gmch.init_display(memory)?;
            Ok(self.gmch.framebuffer_info())
        }

        fn lock_memory(&mut self) -> Result<(), ServiceError> {
            Ok(())
        }

        unsafe fn finish(&mut self, mp: MpHandle) -> Result<Parked, ServiceError> {
            self.ich.lock();
            Ok(park(self, mp))
        }
    }

    impl IntelChipsetConfig for I945Ich7Platform {
        type Northbridge = IntelI945;
        type Southbridge = IntelIch7;
        fn northbridge(&'static self) -> &'static IntelI945Config {
            &self.northbridge
        }

        fn southbridge(&'static self) -> &'static IntelIch7Config {
            &self.southbridge
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_gpe_events_replace_raw_policy_and_encode_physical_gpio() {
        let config = I945Ich7Config::new()
            .spd_addresses([0x50, 0, 0, 0])
            .gpe0_en(u32::MAX)
            .gpe_events([Ich7Gpe::TcoSci, Ich7Gpe::Gpio(13)])
            .build();
        assert_eq!(config.southbridge.gpe0_en, 0x2000_0040);
        assert_eq!(
            I945Ich7Config::new()
                .spd_addresses([0x50, 0, 0, 0])
                .gpe0_en(0x441)
                .gpe_events([])
                .build()
                .southbridge
                .gpe0_en,
            0
        );
    }
}
