use fstart_core::ConstVec;
pub use fstart_driver_intel::cpu::{CState, Core2Cstates};
pub use fstart_driver_intel::gm45::{
    BacklightPwm, Gm45GraphicsPolicy, Gm45IgdConfig, IntelGm45Config,
};
use fstart_driver_intel::ich9;
pub use fstart_driver_intel::ich9::{
    GpiRoute, HdaConfig, HdaVerbTable, IntelIch9Config, IoTrapAccess, IoTrapConfig,
    LpcDecodeConfig, LpcFixedIoDecode, LpcFloppyDecode, LpcGenericIoDecode, LpcParallelDecode,
    LpcSerialDecode, PciePowerLimit, PinColor, PinConfig, PinConn, PinConnector, PinDevice,
    PinGeoLoc, PinLoc, SataConfig, SataMode, UsbConfig,
};
pub use fstart_driver_intel::southbridge::ehci_debug::EhciController;
use fstart_driver_intel::southbridge::gpio_ich as gpio;
use fstart_driver_intel::southbridge::pirq::PinRoute;
pub use fstart_driver_intel::southbridge::pirq::PirqRouting;

pub const GM45_MCHBAR: u64 = 0xFED1_4000;
pub const GM45_DMIBAR: u64 = 0xFED1_8000;
pub const GM45_EPBAR: u64 = 0xFED1_9000;
pub const GM45_ECAM_BASE: u64 = 0xE000_0000;
pub const GM45_ECAM_BUSES: u16 = 64;
pub const ICH9_RCBA: u64 = 0xFED1_C000;
/// ICH9 SPIBAR is at RCBA + 0x3800, not a separately programmed BAR.
pub const ICH9_SPIBAR: u64 = ICH9_RCBA + 0x3800;
pub const ICH9_PMBASE: u16 = ich9::ich9::DEFAULT_PMBASE;
pub const ICH9_SMBUS_BASE: u16 = ich9::ich9::DEFAULT_SMBUS_BASE;

#[derive(Debug, Clone, Copy)]
pub struct Gm45Ich9Config(Gm45Ich9Platform);

impl Gm45Ich9Config {
    #[must_use]
    pub const fn new() -> Self {
        let mut northbridge = IntelGm45Config::new();
        northbridge.mchbar = GM45_MCHBAR;
        northbridge.dmibar = GM45_DMIBAR;
        northbridge.epbar = GM45_EPBAR;
        northbridge.ecam_base = GM45_ECAM_BASE;
        northbridge.ecam_buses = GM45_ECAM_BUSES;
        northbridge.pmbase = ICH9_PMBASE;
        northbridge.rcba = ICH9_RCBA;
        let mut southbridge = IntelIch9Config::new();
        southbridge.rcba = ICH9_RCBA;
        southbridge.dmibar = GM45_DMIBAR;
        southbridge.smbus_base = ICH9_SMBUS_BASE;
        // A board enables the root ports and PIRQs it wires.
        southbridge.pcie_ports = [false; 6];
        southbridge.pirq_routing = [0x80; 8];
        Self(Gm45Ich9Platform {
            northbridge,
            southbridge,
            max_cpus: 1,
            pcie_attached: [None; 6],
            pci_subsystem_ids: &[],
        })
    }

    #[must_use]
    pub const fn slfm(mut self, enabled: bool) -> Self {
        self.0.northbridge.slfm = enabled;
        self
    }

    #[must_use]
    pub const fn igd(mut self, igd: Gm45IgdConfig) -> Self {
        self.0.northbridge.igd = igd;
        self
    }

    /// Devicetree-disabled ME functions (bit n is 03.n), hidden in DEVEN
    /// by the mainstage after raminit sized the ME memory.
    #[must_use]
    pub const fn disabled_me_functions(mut self, mask: u8) -> Self {
        if mask & !0xf != 0 {
            panic!("GM45 has ME functions 03.0-03.3 only");
        }
        self.0.northbridge.disabled_me_functions = mask;
        self
    }

    /// Board `_CST` tables; battery states require a non-empty AC table.
    #[must_use]
    pub const fn cstates(mut self, cstates: Core2Cstates) -> Self {
        if cstates.ac.is_empty() {
            panic!("GM45 _CST needs AC C-states");
        }
        self.0.northbridge.cstates = cstates;
        self
    }

    #[must_use]
    pub const fn graphics(mut self, graphics: Gm45GraphicsPolicy) -> Self {
        self.0.northbridge.graphics = graphics;
        self
    }

    #[must_use]
    pub const fn spd_addresses(mut self, addresses: [u8; 4]) -> Self {
        self.0.northbridge.spd_addresses = addresses;
        self
    }

    /// Preserve the root-bus router and describe the board's separate
    /// conventional PCI bus wiring behind 00:1e.0.
    #[must_use]
    pub const fn preserve_hardware_pirq(mut self, pci_bridge_routes: &'static [PinRoute]) -> Self {
        self.0.southbridge.pirq = None;
        self.0.southbridge.preserve_hardware_pirq = true;
        self.0.southbridge.pci_bridge_routes = pci_bridge_routes;
        self
    }

    #[must_use]
    pub const fn pirq(mut self, routing: PirqRouting) -> Self {
        self.0.southbridge.pirq = Some(routing);
        self.0.southbridge.preserve_hardware_pirq = false;
        self.0.southbridge.pci_bridge_routes = &[];
        self
    }

    #[must_use]
    pub const fn pirq_routing(mut self, routing: [u8; 8]) -> Self {
        self.0.southbridge.pirq_routing = routing;
        self
    }

    #[must_use]
    pub const fn pcie_port(mut self, index: usize, enabled: bool) -> Self {
        if index >= self.0.southbridge.pcie_ports.len() {
            panic!("ICH9 PCIe port index out of range");
        }
        self.0.southbridge.pcie_ports[index] = enabled;
        self
    }

    #[must_use]
    pub const fn pcie_slot(
        mut self,
        index: usize,
        power_limit: PciePowerLimit,
        hotplug: bool,
    ) -> Self {
        if index >= self.0.southbridge.pcie_slots.len() {
            panic!("ICH9 PCIe slot index out of range");
        }
        self.0.southbridge.pcie_slots[index] = true;
        self.0.southbridge.pcie_power_limits[index] = power_limit;
        self.0.southbridge.pcie_hotplug[index] = hotplug;
        self
    }

    #[must_use]
    pub const fn disable_lan(mut self, disabled: bool) -> Self {
        self.0.southbridge.disable_lan = disabled;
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

    #[must_use]
    pub const fn gpi_routing(mut self, routing: [GpiRoute; 16]) -> Self {
        self.0.southbridge.gpi_routing = routing;
        self
    }

    #[must_use]
    pub const fn alt_gp_smi_en(mut self, value: u16) -> Self {
        self.0.southbridge.alt_gp_smi_en = value;
        self
    }

    /// Board power-state policy; C6 requires C5 support on ICH9.
    #[must_use]
    pub const fn c_states(mut self, c4_on_c3: bool, c5: bool, c6: bool) -> Self {
        if c6 && !c5 {
            panic!("ICH9 C6 requires C5");
        }
        self.0.southbridge.c4_on_c3 = c4_on_c3;
        self.0.southbridge.c5_enable = c5;
        self.0.southbridge.c6_enable = c6;
        self
    }

    #[must_use]
    pub const fn throttle_duty(mut self, duty: u8) -> Self {
        if duty > 7 {
            panic!("ICH9 throttle duty is a 3-bit value");
        }
        self.0.southbridge.throttle_duty = duty;
        self
    }

    /// Coreboot `SYSTEM_TYPE_LAPTOP`: mobile ACPI PM profile.
    #[must_use]
    pub const fn laptop(mut self) -> Self {
        self.0.southbridge.laptop = true;
        self
    }

    /// Board default for coreboot's `power_on_after_fail` CMOS option.
    #[must_use]
    pub const fn power_on_after_fail(mut self, state: u8) -> Self {
        if state > 2 {
            panic!("ICH9 power_on_after_fail is off/on/keep");
        }
        self.0.southbridge.power_on_after_fail = state;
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

    /// The EHCI controller wired to the board's debug connector (coreboot
    /// `USBDEBUG_HCD_INDEX`). Without one, EHCI2 is preferred.
    #[must_use]
    pub const fn ehci_debug_controller(mut self, controller: EhciController) -> Self {
        self.0.southbridge.ehci_debug_controller = Some(controller);
        self
    }

    #[must_use]
    pub const fn hda(mut self, hda: HdaConfig) -> Self {
        self.0.southbridge.hda = Some(hda);
        self
    }

    #[must_use]
    pub const fn io_traps<const N: usize>(mut self, traps: [IoTrapConfig; N]) -> Self {
        let mut idx = 0;
        while idx < N {
            self.0.southbridge.io_traps = self.0.southbridge.io_traps.push(traps[idx]);
            idx += 1;
        }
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
        let mut hda = match self.0.southbridge.hda {
            Some(hda) => hda,
            None => HdaConfig::new(),
        };
        hda = hda.verb(table);
        self.0.southbridge.hda = Some(hda);
        self
    }

    /// Checks decode policy at build time; ICH9 validates the required PIRQ
    /// map against enabled devices when binding the runtime driver.
    #[must_use]
    pub const fn build(self) -> Gm45Ich9Platform {
        if self.0.southbridge.lpc_decode.fixed_io.com_a as u8
            == self.0.southbridge.lpc_decode.fixed_io.com_b as u8
        {
            panic!("ICH9 COMA and COMB decode the same port");
        }
        LpcGenericIoDecode::validate_all(&self.0.southbridge.lpc_decode.generic_io);
        validate_io_traps(&self.0.southbridge.io_traps);
        if konst::iter::eval!(
            0..self.0.southbridge.pirq_routing.len(),
            any(|idx| { !ich9::valid_pirq_route(self.0.southbridge.pirq_routing[idx]) })
        ) {
            panic!("ICH9 PIRQ route is invalid");
        }
        if self.0.max_cpus == 0 {
            panic!("GM45 max_cpus must be non-zero");
        }
        crate::require_spd_addresses(self.0.northbridge.spd_addresses);
        self.0
    }

    /// The slot or onboard device the board attaches to PCIe root port
    /// `index` (00:1c.`index`).
    #[must_use]
    pub const fn pcie_attached(
        mut self,
        index: usize,
        attached: &'static fstart_core::smbios::Attached<'static>,
    ) -> Self {
        if index >= self.0.pcie_attached.len() {
            panic!("ICH9 PCIe port index out of range");
        }
        self.0.pcie_attached[index] = Some(attached);
        self
    }

    #[must_use]
    pub const fn pci_subsystem_ids(mut self, ids: &'static [crate::facts::PciSubsystemId]) -> Self {
        self.0.pci_subsystem_ids = ids;
        self
    }

    #[must_use]
    pub const fn max_cpus(mut self, max_cpus: u16) -> Self {
        self.0.max_cpus = max_cpus;
        self
    }
}

const fn validate_io_traps(traps: &ConstVec<IoTrapConfig, 4>) {
    if konst::iter::eval!(
        0..traps.len(),
        any(|idx| { !ich9::valid_io_trap(traps.get(idx)) })
    ) {
        panic!("ICH9 I/O trap is invalid");
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Gm45Ich9Platform {
    pub northbridge: IntelGm45Config,
    pub southbridge: IntelIch9Config,
    pub max_cpus: u16,
    pub pcie_attached: [Option<&'static fstart_core::smbios::Attached<'static>>; 6],
    pub pci_subsystem_ids: &'static [crate::facts::PciSubsystemId],
}

impl Default for Gm45Ich9Config {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Gm45Ich9<C = crate::legacy_cpu::Bga956>(core::marker::PhantomData<C>);

impl<C> fstart_acpi::PcNamespace for Gm45Ich9<C> {
    const LPC: fstart_acpi::AcpiPath = fstart_driver_intel::namespace::lpc::<
        fstart_driver_intel::gm45::IntelGm45,
        fstart_driver_intel::ich9::IntelIch9,
    >();
    const IGD: fstart_acpi::AcpiPath =
        fstart_driver_intel::namespace::igd::<fstart_driver_intel::gm45::IntelGm45>();
}

impl<C: crate::legacy_cpu::LegacyCpu> crate::IntelPlatform for Gm45Ich9<C> {
    type Config = Gm45Ich9Platform;
    const NAME: &'static str = "gm45/ich9";
    const CAR_BASE: u64 = C::CAR_BASE;
    const CAR_SIZE: u64 = C::CAR_SIZE;
    const FIT: bool = false;
    const RETAINING_WARM_RESET: bool = false;
    const MICROCODE_SIGNATURES: &'static [&'static str] = C::MICROCODE_SIGNATURES;
    const MICROCODE_PLATFORMS: fstart_core::intel_microcode::PlatformFlags = C::MICROCODE_PLATFORMS;
}

impl crate::IntelPlatformConfig for Gm45Ich9Platform {
    fn describe_options(&self, each: &mut dyn FnMut(fstart_options::Entry)) {
        crate::facts::describe_chipset::<
            fstart_driver_intel::gm45::IntelGm45,
            fstart_driver_intel::ich9::IntelIch9,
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
    use fstart_driver_intel::{gm45::IntelGm45, ich9::IntelIch9};
    use fstart_pci::PciEcam;
    use fstart_store::Store;

    impl<C: LegacyCpu> IntelStages for Gm45Ich9<C> {
        type Chipset = Gm45Chipset<C>;
        const CACHE_BIOS_WINDOW: bool = false;

        const TRAINING_BUFFERS: Option<crate::memory_cache::TakeTrainingBuffers> = Some(|| {
            static WORKSPACE: crate::memory_cache::TrainingWorkspace<768> =
                crate::memory_cache::TrainingWorkspace::new();
            WORKSPACE.take()
        });
    }

    pub struct Gm45Chipset<C> {
        config: &'static Gm45Ich9Platform,
        gmch: IntelGm45,
        ich: IntelIch9,
        _cpu: PhantomData<C>,
    }

    impl<C> Gm45Chipset<C> {
        fn bind(config: &'static Gm45Ich9Platform) -> Result<Self, ServiceError> {
            Ok(Self {
                config,
                gmch: IntelGm45::new_from_config(&config.northbridge)?,
                ich: IntelIch9::new_from_config(&config.southbridge)?,
                _cpu: PhantomData,
            })
        }
    }

    impl<C: LegacyCpu> Chipset for Gm45Chipset<C> {
        type Config = Gm45Ich9Platform;
        type Northbridge = IntelGm45;
        type Southbridge = IntelIch9;
        /// Implemented after coreboot's resume raminit; not hardware-validated.
        const S3_RESUME: bool = true;

        fn chips(&self) -> (&IntelGm45, &IntelIch9) {
            (&self.gmch, &self.ich)
        }

        fn chips_mut(&mut self) -> (&mut IntelGm45, &mut IntelIch9) {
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

    impl<C: LegacyCpu> BootblockChipset for Gm45Chipset<C> {
        fn open(config: &'static Gm45Ich9Platform) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.gmch.pre_console_init()?;
            this.ich.pre_console_init();
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), ServiceError> {
            self.gmch.early_init();
            self.ich.early_init()
        }

        /// Nothing tells whether DRAM kept its content over a warm reset.
        fn boot_path(&mut self) -> BootPath {
            boot_path(self.ich.detect_s3_resume(), || false)
        }

        fn prepare_memory(
            &mut self,
            _boot_path: BootPath,
            windows: BootstrapWindows,
        ) -> Result<(), ServiceError> {
            self.gmch
                .set_bootstrap_windows(windows.postcar, windows.ramstage)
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
            self.gmch.init_iommu()
        }

        fn ram_end(&self) -> Result<u64, ServiceError> {
            self.gmch.total_ram_bytes()
        }

        fn publish_memory(&self, store: &mut Store) -> Result<(), ServiceError> {
            crate::memory_info::publish(store, self.gmch.memory_info().as_ref())
        }
    }

    impl<C: LegacyCpu> RamstageChipset for Gm45Chipset<C> {
        type Cpus = Cpus<C::Driver>;

        fn open(config: &'static Gm45Ich9Platform, resume: bool) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.ich.set_resume(resume);
            this.gmch.pre_console_init()?;
            this.ich.pre_console_init();
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), ServiceError> {
            self.gmch.ramstage_early_init();
            self.ich.early_init()
        }

        unsafe fn detect_memory(
            &mut self,
            e820: &mut E820State,
            _store: &mut Store,
        ) -> Result<(), ServiceError> {
            detect_dram(Gm45Ich9::<C>::NAME, &self.gmch, e820)?;
            self.gmch.bound_pci_memory(e820);
            self.gmch.hide_me_functions();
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
                ICH9_PMBASE as u32,
                fstart_stage::microcode_blob(),
                CpuPowerPolicy {
                    c5: self.config.southbridge.c5_enable,
                    c6: self.config.southbridge.c6_enable,
                    slfm: self.config.northbridge.slfm,
                },
            );
            Cpus::start::<Gm45Ich9<C>, _>(driver, &self.ich, self.config.max_cpus, smm_image)
        }

        fn scan_pci(&mut self) -> Result<Box<PciEcam>, ServiceError> {
            crate::pci::scan(&self.gmch, &self.ich, &[])
        }

        fn init_devices(&mut self, _pci: &PciEcam, _store: &mut Store) -> Result<(), ServiceError> {
            crate::pci::set_subsystem_ids(
                self.config.pci_subsystem_ids,
                fstart_driver_intel::southbridge::set_subsystem,
            );
            self.ich.init_devices();
            Ok(())
        }

        fn finish_cpus(&mut self, cpus: Self::Cpus) -> Result<MpHandle, ServiceError> {
            cpus.finish::<Gm45Ich9<C>>(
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
                    self.gmch.init_graphics()?;
                    self.gmch.init_display(memory);
                    Ok(self.gmch.framebuffer_info())
                }
                Graphics::Resume(opregion) => {
                    self.gmch.resume_graphics(opregion);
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

    impl IntelChipsetConfig for Gm45Ich9Platform {
        type Northbridge = IntelGm45;
        type Southbridge = IntelIch9;
        fn northbridge(&'static self) -> &'static IntelGm45Config {
            &self.northbridge
        }

        fn southbridge(&'static self) -> &'static IntelIch9Config {
            &self.southbridge
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gm45_ich9_config_preserves_board_policy_and_requires_pirq() {
        const CONFIG: Gm45Ich9Platform = Gm45Ich9Config::new()
            .spd_addresses([0x50, 0, 0x52, 0])
            .pcie_port(0, true)
            .c_states(true, true, true)
            .throttle_duty(2)
            .build();
        assert_eq!(CONFIG.northbridge.spd_addresses, [0x50, 0, 0x52, 0]);
        assert_eq!(CONFIG.northbridge.pmbase, ICH9_PMBASE);
        assert_eq!(CONFIG.southbridge.smbus_base, ICH9_SMBUS_BASE);
        assert_eq!(CONFIG.southbridge.rcba + 0x3800, ICH9_SPIBAR);
        const { assert!(CONFIG.southbridge.pcie_ports[0]) };
        const { assert!(CONFIG.southbridge.c4_on_c3) };
        const { assert!(CONFIG.southbridge.c5_enable) };
        const { assert!(CONFIG.southbridge.c6_enable) };
        assert_eq!(CONFIG.southbridge.throttle_duty, 2);
        assert!(CONFIG.southbridge.pirq.is_none());
    }

    #[test]
    #[should_panic(expected = "the board must wire its DIMMs")]
    fn a_board_wires_its_dimms() {
        let _ = Gm45Ich9Config::new().build();
    }

    #[test]
    #[should_panic(expected = "ICH9 PIRQ route is invalid")]
    fn gm45_ich9_rejects_reserved_pirq_encoding() {
        let _ = Gm45Ich9Config::new().pirq_routing([8; 8]).build();
    }

    #[test]
    #[should_panic(expected = "ICH9 C6 requires C5")]
    fn gm45_ich9_rejects_c6_without_c5() {
        let _ = Gm45Ich9Config::new().c_states(true, false, true);
    }

    #[test]
    #[should_panic(expected = "LPC generic I/O decode is invalid")]
    fn gm45_ich9_rejects_invalid_lpc_decode() {
        let _ = Gm45Ich9Config::new()
            .lpc_generic_io([LpcGenericIoDecode {
                base: 0x123,
                size: 4,
            }])
            .build();
    }

    #[test]
    #[should_panic(expected = "LPC generic I/O decodes overlap")]
    fn gm45_ich9_rejects_overlapping_lpc_decodes() {
        let _ = Gm45Ich9Config::new()
            .lpc_generic_io([
                LpcGenericIoDecode {
                    base: 0x200,
                    size: 0x20,
                },
                LpcGenericIoDecode {
                    base: 0x210,
                    size: 0x10,
                },
            ])
            .build();
    }

    #[test]
    #[should_panic(expected = "ICH9 I/O trap is invalid")]
    fn gm45_ich9_rejects_invalid_io_trap() {
        let _ = Gm45Ich9Config::new()
            .io_traps([IoTrapConfig {
                index: 0,
                base: 0x201,
                size: 4,
                access: IoTrapAccess::Any,
            }])
            .build();
    }
}
