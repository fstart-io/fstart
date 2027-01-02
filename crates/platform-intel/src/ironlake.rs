pub use fstart_driver_intel::ibexpeak::{
    EhciController, GpiRoute, GpioPin, HdaConfig, HdaVerbTable, IntelIbexPeakConfig,
    LpcGenericIoDecode, PchFunction, SataConfig, SataMode, UsbCurrent, UsbPort,
};
pub use fstart_driver_intel::ironlake::{
    IntelIronlakeConfig, IronlakeChipset, IronlakeIgdConfig, PanelPort,
};
use fstart_driver_intel::southbridge::{gpio_ich as gpio, hda};

pub const IRONLAKE_MCHBAR: u64 = fstart_driver_intel::ironlake::DEFAULT_MCHBAR;
pub const IRONLAKE_DMIBAR: u64 = fstart_driver_intel::ironlake::DEFAULT_DMIBAR;
pub const IRONLAKE_ECAM_BASE: u64 = fstart_driver_intel::ironlake::DEFAULT_ECAM_BASE;
pub const IBEXPEAK_RCBA: u64 = fstart_driver_intel::ibexpeak::DEFAULT_RCBA;
pub const IBEXPEAK_PMBASE: u16 = fstart_driver_intel::ibexpeak::DEFAULT_PMBASE;
pub const IBEXPEAK_GPIOBASE: u16 = fstart_driver_intel::ibexpeak::DEFAULT_GPIOBASE;

#[derive(Debug, Clone, Copy)]
pub struct IronlakeIbexPeakConfig {
    northbridge: IntelIronlakeConfig,
    southbridge: IntelIbexPeakConfig,
    max_cpus: u16,
    pcie_attached: [Option<&'static fstart_core::smbios::Attached<'static>>; 8],
    pci_subsystem_ids: &'static [crate::facts::PciSubsystemId],
}

impl IronlakeIbexPeakConfig {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            northbridge: IntelIronlakeConfig::new(),
            southbridge: IntelIbexPeakConfig::new(),
            max_cpus: 4,
            pcie_attached: [None; 8],
            pci_subsystem_ids: &[],
        }
    }

    /// coreboot `SYSTEM_TYPE_LAPTOP`: the mobile ACPI PM profile.
    #[must_use]
    pub const fn laptop(mut self) -> Self {
        self.southbridge.laptop = true;
        self
    }

    /// Clarkdale/Lynnfield desktop CIR programming and DID override.
    #[must_use]
    pub const fn desktop(mut self) -> Self {
        self.northbridge.chipset = IronlakeChipset::Desktop;
        self.southbridge.desktop = true;
        self
    }

    /// coreboot `mainboard_get_spd_map()`: channel 0 slot 0/1, channel 1
    /// slot 0/1; zero means absent. Only one DIMM per channel is currently
    /// supported, so the second-slot entries (1 and 3) must remain zero.
    #[must_use]
    pub const fn spd_addresses(mut self, addresses: [u8; 4]) -> Self {
        if addresses[1] != 0 || addresses[3] != 0 {
            panic!("Ironlake raminit supports one DIMM per channel");
        }
        self.northbridge.spd_addresses = addresses;
        self
    }

    /// IGD stolen memory (coreboot `gfx_uma_size`).
    #[must_use]
    pub const fn gfx_uma_size(mut self, selector: u8) -> Self {
        if selector > 8 {
            panic!("Ironlake gfx_uma_size selects 0..8");
        }
        self.northbridge.gfx_uma_size = selector;
        self
    }

    #[must_use]
    pub const fn peg(mut self, enabled: bool) -> Self {
        self.northbridge.peg = enabled;
        self
    }

    #[must_use]
    pub const fn igd(mut self, igd: IronlakeIgdConfig) -> Self {
        self.northbridge.igd = igd;
        self.northbridge.igd_enabled = true;
        self
    }

    /// TCC activation offset in degrees below TjMax (coreboot
    /// `cpu_intel_model_2065x_config.tcc_offset`); 0 keeps the default.
    #[must_use]
    pub const fn tcc_offset(mut self, degrees: u8) -> Self {
        if degrees > 15 {
            panic!("the TCC offset is a 4-bit value");
        }
        self.northbridge.tcc_offset = degrees;
        self
    }

    #[must_use]
    pub const fn max_cpus(mut self, max_cpus: u16) -> Self {
        if max_cpus == 0 {
            panic!("max_cpus must be non-zero");
        }
        self.max_cpus = max_cpus;
        self
    }

    /// The slot or onboard device the board attaches to PCIe root port
    /// `index` (00:1c.`index`).
    #[must_use]
    pub const fn pcie_attached(
        mut self,
        index: usize,
        attached: &'static fstart_core::smbios::Attached<'static>,
    ) -> Self {
        if index >= self.pcie_attached.len() {
            panic!("Ibex Peak PCIe port index out of range");
        }
        self.pcie_attached[index] = Some(attached);
        self
    }

    #[must_use]
    pub const fn pci_subsystem_ids(mut self, ids: &'static [crate::facts::PciSubsystemId]) -> Self {
        self.pci_subsystem_ids = ids;
        self
    }

    #[must_use]
    pub const fn gpio_pins<const N: usize>(mut self, pins: [gpio::GpioPin; N]) -> Self {
        let mut index = 0;
        while index < N {
            self.southbridge.gpio.pins = self.southbridge.gpio.pins.push(pins[index]);
            index += 1;
        }
        self
    }

    #[must_use]
    pub const fn gpi_routing(mut self, routing: [GpiRoute; 16]) -> Self {
        self.southbridge.gpi_routing = routing;
        self
    }

    #[must_use]
    pub const fn gpe0_en(mut self, value: u32) -> Self {
        self.southbridge.gpe0_en = value;
        self
    }

    #[must_use]
    pub const fn alt_gp_smi_en(mut self, value: u16) -> Self {
        self.southbridge.alt_gp_smi_en = value;
        self
    }

    #[must_use]
    pub const fn lpc_generic_io<const N: usize>(
        mut self,
        windows: [LpcGenericIoDecode; N],
    ) -> Self {
        let mut index = 0;
        while index < N {
            self.southbridge.lpc_generic_io = self.southbridge.lpc_generic_io.push(windows[index]);
            index += 1;
        }
        LpcGenericIoDecode::validate_all(&self.southbridge.lpc_generic_io);
        self
    }

    #[must_use]
    pub const fn sata(mut self, sata: SataConfig) -> Self {
        if sata.ports & !0x3f != 0 || sata.interface_speed > 3 {
            panic!("SATA has ports 0..5 and speeds 0..3");
        }
        self.southbridge.sata = Some(sata);
        self
    }

    /// coreboot `mainboard_usb_ports`.
    #[must_use]
    pub const fn usb_ports(mut self, ports: [UsbPort; 14]) -> Self {
        let mut index = 0;
        while index < 14 {
            if let Some(pin) = ports[index].oc_pin
                && pin > 7
            {
                panic!("USB over-current pins are 0..7");
            }
            index += 1;
        }
        self.southbridge.usb_ports = ports;
        self
    }

    /// One codec verb table (coreboot `cim_verb_data`), matched by vendor ID.
    #[must_use]
    pub const fn hda_verb<const P: usize, const E: usize>(
        mut self,
        vendor_id: u32,
        subsystem_id: u32,
        pins: [hda::PinConfig; P],
        extra_verbs: [u32; E],
    ) -> Self {
        let mut table = HdaVerbTable::new(vendor_id, subsystem_id);
        let mut index = 0;
        while index < P {
            table = table.pin(pins[index]);
            index += 1;
        }
        index = 0;
        while index < E {
            table = table.extra_verb(extra_verbs[index]);
            index += 1;
        }
        let hda = match self.southbridge.hda {
            Some(hda) => hda,
            None => HdaConfig::new(),
        };
        self.southbridge.hda = Some(hda.verb(table));
        self
    }

    #[must_use]
    pub const fn pcie_hotplug(mut self, port: usize) -> Self {
        if port >= 8 {
            panic!("the PCH has root ports 0..7");
        }
        self.southbridge.pcie_hotplug[port] = true;
        self
    }

    /// Devicetree `off` functions.
    #[must_use]
    pub const fn disable<const N: usize>(mut self, functions: [PchFunction; N]) -> Self {
        let mut index = 0;
        while index < N {
            if let PchFunction::PcieRootPort(port) = functions[index]
                && port > 7
            {
                panic!("the PCH has root ports 0..7");
            }
            self.southbridge.disabled = self.southbridge.disabled.push(functions[index]);
            index += 1;
        }
        self
    }

    #[must_use]
    pub const fn docking_supported(mut self) -> Self {
        self.southbridge.docking_supported = true;
        self
    }

    /// After G3: 0 = stay off, 1 = power on, 2 = previous state.
    #[must_use]
    pub const fn power_on_after_fail(mut self, state: u8) -> Self {
        if state > 2 {
            panic!("power_on_after_fail is off/on/keep");
        }
        self.southbridge.power_on_after_fail = state;
        self
    }

    #[must_use]
    pub const fn nmi(mut self, enabled: bool) -> Self {
        self.southbridge.nmi = enabled;
        self
    }

    /// coreboot `DRAM_RESET_GATE_GPIO`.
    #[must_use]
    pub const fn dram_reset_gate_gpio(mut self, gpio: u8) -> Self {
        if gpio > 75 {
            panic!("the PCH has GPIOs 0..75");
        }
        self.southbridge.dram_reset_gate_gpio = Some(gpio);
        self
    }

    /// The EHCI controller wired to the board's debug connector (coreboot
    /// `USBDEBUG_HCD_INDEX`). Without one, EHCI2 is preferred.
    #[must_use]
    pub const fn ehci_debug_controller(mut self, controller: EhciController) -> Self {
        self.southbridge.ehci_debug_controller = Some(controller);
        self
    }

    #[must_use]
    pub const fn build(self) -> IronlakeIbexPeakPlatform {
        crate::require_spd_addresses(self.northbridge.spd_addresses);
        let mut southbridge = self.southbridge;
        southbridge.rcba = IBEXPEAK_RCBA;
        southbridge.dmibar = self.northbridge.dmibar;
        let mut northbridge = self.northbridge;
        northbridge.rcba = southbridge.rcba;
        northbridge.pmbase = southbridge.pmbase;
        northbridge.gpiobase = southbridge.gpiobase;
        northbridge.chipset = if southbridge.desktop {
            IronlakeChipset::Desktop
        } else {
            IronlakeChipset::Mobile
        };
        IronlakeIbexPeakPlatform {
            northbridge,
            southbridge,
            max_cpus: self.max_cpus,
            pcie_attached: self.pcie_attached,
            pci_subsystem_ids: self.pci_subsystem_ids,
        }
    }
}

impl Default for IronlakeIbexPeakConfig {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct IronlakeIbexPeakPlatform {
    pub northbridge: IntelIronlakeConfig,
    pub southbridge: IntelIbexPeakConfig,
    pub max_cpus: u16,
    pub pcie_attached: [Option<&'static fstart_core::smbios::Attached<'static>>; 8],
    pub pci_subsystem_ids: &'static [crate::facts::PciSubsystemId],
}

pub struct IronlakeIbexPeak;

impl fstart_acpi::PcNamespace for IronlakeIbexPeak {
    const LPC: fstart_acpi::AcpiPath = fstart_driver_intel::namespace::lpc::<
        fstart_driver_intel::ironlake::IntelIronlake,
        fstart_driver_intel::ibexpeak::IntelIbexPeak,
    >();
    const IGD: fstart_acpi::AcpiPath =
        fstart_driver_intel::namespace::igd::<fstart_driver_intel::ironlake::IntelIronlake>();
}

impl crate::IntelPlatform for IronlakeIbexPeak {
    type Config = IronlakeIbexPeakPlatform;
    const NAME: &'static str = "ironlake/ibexpeak";
    /// coreboot `DCACHE_RAM_BASE`/`DCACHE_RAM_SIZE` for Ironlake.
    const CAR_BASE: u64 = 0xfefc_0000;
    const CAR_SIZE: u64 = 0x10000;
    const BOOTBLOCK_STACK: u64 = 0x6000;
    const FIT: bool = false;
    const RETAINING_WARM_RESET: bool = false;
    const MICROCODE_SIGNATURES: &'static [&'static str] = &["06-25-02", "06-25-05"];
}

impl crate::IntelPlatformConfig for IronlakeIbexPeakPlatform {
    type Southbridge = fstart_driver_intel::ibexpeak::IntelIbexPeak;
    fn describe_options(&self, each: &mut dyn FnMut(fstart_options::Entry)) {
        crate::facts::describe_chipset::<
            fstart_driver_intel::ironlake::IntelIronlake,
            fstart_driver_intel::ibexpeak::IntelIbexPeak,
        >(&self.northbridge, &self.southbridge, each);
    }

    fn max_cpus(&self) -> u16 {
        self.max_cpus
    }

    fn pcie_attached(&self) -> &[Option<&'static fstart_core::smbios::Attached<'static>>] {
        &self.pcie_attached
    }

    fn ehci_debug(&self) -> Option<fstart_driver_usbdebug::Config> {
        self.southbridge
            .ehci_debug(self.northbridge.ecam_base as usize)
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
    use fstart_arch::x86::{
        cpu::intel::model_2065x::{Model2065xCpuDriver, Model2065xPolicy},
        mp::MpHandle,
    };
    use fstart_core::services::{
        FramebufferInfo, ServiceError,
        memory_detect::{E820State, MemoryDetector as _},
    };
    use fstart_driver_intel::restart::Stop;
    use fstart_driver_intel::{ibexpeak::IntelIbexPeak, ironlake::IntelIronlake};
    use fstart_pci::PciEcam;
    use fstart_store::Store;

    impl IntelStages for IronlakeIbexPeak {
        type Chipset = IronlakeChipset;
        const CACHE_BIOS_WINDOW: bool = false;

        const TRAINING_BUFFERS: Option<crate::memory_cache::TakeTrainingBuffers> = Some(|| {
            static WORKSPACE: crate::memory_cache::TrainingWorkspace<2048> =
                crate::memory_cache::TrainingWorkspace::new();
            WORKSPACE.take()
        });

        fn bootblock_car_log() -> Option<&'static mut [u8]> {
            static LOG: crate::store::CarLogWorkspace<0x2000> =
                crate::store::CarLogWorkspace::new();
            LOG.take()
        }
    }

    pub struct IronlakeChipset {
        config: &'static IronlakeIbexPeakPlatform,
        north: IntelIronlake,
        pch: IntelIbexPeak,
    }

    impl IronlakeChipset {
        fn bind(config: &'static IronlakeIbexPeakPlatform) -> Result<Self, ServiceError> {
            Ok(Self {
                config,
                north: IntelIronlake::new_from_config(&config.northbridge)?,
                pch: IntelIbexPeak::new_from_config(&config.southbridge)?,
            })
        }
    }

    impl Chipset for IronlakeChipset {
        type Config = IronlakeIbexPeakPlatform;
        type Northbridge = IntelIronlake;
        type Southbridge = IntelIbexPeak;
        /// Replays coreboot's saved training on resume; not hardware-validated.
        const S3_RESUME: bool = true;

        fn chips(&self) -> (&IntelIronlake, &IntelIbexPeak) {
            (&self.north, &self.pch)
        }

        fn chips_mut(&mut self) -> (&mut IntelIronlake, &mut IntelIbexPeak) {
            (&mut self.north, &mut self.pch)
        }

        fn training_identity(&self) -> Option<TrainingIdentity> {
            self.north.training_identity().map(TrainingIdentity::new)
        }

        fn reset(&self) -> ! {
            Self::Southbridge::reset_failed_resume()
        }
    }

    impl BootblockChipset for IronlakeChipset {
        fn open(config: &'static IronlakeIbexPeakPlatform) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.north.pre_console_init()?;
            this.pch.pre_console_init();
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), Stop> {
            self.north.early_init();
            self.pch.early_init();
            Ok(())
        }

        /// Nothing tells whether DRAM kept its content over a warm reset.
        fn boot_path(&mut self) -> BootPath {
            boot_path(self.pch.detect_s3_resume(), || false)
        }

        fn prepare_memory(
            &mut self,
            _boot_path: BootPath,
            _windows: BootstrapWindows,
        ) -> Result<(), Stop> {
            self.pch.early_pch_init();
            Ok(())
        }

        unsafe fn train_memory(
            &mut self,
            boot_path: BootPath,
            cached: Option<&[u8]>,
            capture: &mut [u8],
        ) -> Result<Option<usize>, Stop> {
            crate::train_from_spds(&mut self.north, &mut self.pch, boot_path, cached, capture)
        }

        fn post_dram(&mut self) -> Result<(), Stop> {
            Ok(())
        }

        fn ram_end(&self) -> Result<u64, ServiceError> {
            self.north.total_ram_bytes()
        }

        /// The memory init keeps no inventory.
        fn publish_memory(&self, _store: &mut Store) -> Result<(), ServiceError> {
            Ok(())
        }
    }

    impl RamstageChipset for IronlakeChipset {
        type Cpus = Cpus<Model2065xCpuDriver>;

        fn open(
            config: &'static IronlakeIbexPeakPlatform,
            resume: bool,
        ) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.pch.set_resume(resume);
            this.north.pre_console_init()?;
            this.pch.pre_console_init();
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), Stop> {
            self.north.ramstage_early_init();
            self.pch.early_init();
            Ok(())
        }

        unsafe fn detect_memory(
            &mut self,
            e820: &mut E820State,
            _store: &mut Store,
        ) -> Result<(), Stop> {
            detect_dram(IronlakeIbexPeak::NAME, &self.north, e820)?;
            self.north.bound_pci_memory(e820);
            self.north.hide_unused();
            self.pch.enable_devices();
            Ok(())
        }

        fn set_s3(&mut self, enabled: bool) {
            self.pch.set_s3_enabled(enabled);
        }

        unsafe fn start_cpus(&mut self, smm_image: Option<Vec<u8>>) -> Result<Self::Cpus, Stop> {
            let driver = Model2065xCpuDriver::new(
                fstart_stage::microcode_blob(),
                Model2065xPolicy {
                    tcc_offset: self.config.northbridge.tcc_offset,
                },
            );
            Ok(Cpus::start::<IronlakeIbexPeak, _>(
                driver,
                &self.pch,
                self.config.max_cpus,
                smm_image,
            )?)
        }

        fn scan_pci(&mut self) -> Result<Box<PciEcam>, Stop> {
            Ok(crate::pci::scan(&self.north, &self.pch, &[])?)
        }

        fn init_devices(&mut self, _pci: &PciEcam, _store: &mut Store) -> Result<(), Stop> {
            crate::pci::set_subsystem_ids(
                self.config.pci_subsystem_ids,
                fstart_driver_intel::southbridge::set_subsystem,
            );
            self.north.tune_dmi();
            self.pch.init_devices();
            Ok(())
        }

        fn finish_cpus(&mut self, cpus: Self::Cpus) -> Result<MpHandle, ServiceError> {
            cpus.finish::<IronlakeIbexPeak>(
                Relocation::AfterSetup,
                self.pch.is_resume(),
                &self.north,
                &self.pch,
            )
        }

        fn init_graphics(
            &mut self,
            boot: Graphics<'_>,
        ) -> Result<Option<FramebufferInfo>, ServiceError> {
            match boot {
                Graphics::Cold(memory) => {
                    self.north.init_graphics()?;
                    self.north.init_display(memory);
                    Ok(self.north.framebuffer_info())
                }
                Graphics::Resume(opregion) => {
                    self.north.resume_graphics(opregion)?;
                    Ok(None)
                }
            }
        }

        fn lock_memory(&mut self) -> Result<(), ServiceError> {
            Ok(())
        }

        unsafe fn finish(&mut self, mp: MpHandle) -> Result<Parked, Stop> {
            self.pch.lock();
            Ok(park(self, mp))
        }
    }

    impl IntelChipsetConfig for IronlakeIbexPeakPlatform {
        type Northbridge = IntelIronlake;
        fn northbridge(&'static self) -> &'static IntelIronlakeConfig {
            &self.northbridge
        }

        fn southbridge(&'static self) -> &'static IntelIbexPeakConfig {
            &self.southbridge
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_shares_pch_resources_with_the_uncore() {
        const CONFIG: IronlakeIbexPeakPlatform = IronlakeIbexPeakConfig::new()
            .laptop()
            .spd_addresses([0x50, 0, 0x51, 0])
            .lpc_generic_io([
                LpcGenericIoDecode {
                    base: 0x1600,
                    size: 0x80,
                },
                LpcGenericIoDecode {
                    base: 0x15e0,
                    size: 0x10,
                },
            ])
            .build();
        assert_eq!(CONFIG.northbridge.rcba, CONFIG.southbridge.rcba);
        assert_eq!(CONFIG.southbridge.dmibar, IRONLAKE_DMIBAR);
        assert_eq!(CONFIG.northbridge.spd_addresses, [0x50, 0, 0x51, 0]);
        const { assert!(CONFIG.southbridge.laptop) };
    }

    #[test]
    #[should_panic(expected = "one DIMM per channel")]
    fn rejects_channel_zero_second_slot() {
        let _ = IronlakeIbexPeakConfig::new().spd_addresses([0x50, 0x52, 0x51, 0]);
    }

    #[test]
    #[should_panic(expected = "one DIMM per channel")]
    fn rejects_channel_one_second_slot() {
        let _ = IronlakeIbexPeakConfig::new().spd_addresses([0x50, 0, 0x51, 0x53]);
    }

    #[test]
    #[should_panic(expected = "LPC generic I/O decodes overlap")]
    fn rejects_overlapping_decodes_across_calls() {
        let _ = IronlakeIbexPeakConfig::new()
            .lpc_generic_io([LpcGenericIoDecode {
                base: 0x200,
                size: 0x20,
            }])
            .lpc_generic_io([LpcGenericIoDecode {
                base: 0x210,
                size: 0x10,
            }]);
    }
}
