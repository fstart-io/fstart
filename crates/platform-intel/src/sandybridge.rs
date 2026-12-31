pub use fstart_driver_intel::bd82x6x::{
    EhciController, GpiRoute, GpioPin, HdaConfig, HdaVerbTable, IntelBd82x6xConfig,
    LpcGenericIoDecode, MeState, PchFunction, PcieAspm, PciePortPolicy, PowerAfterG3, RootPort,
    SataConfig, SataSpeed, UsbPort,
};
pub use fstart_driver_intel::sandybridge::{
    CpuCstate, IntelSandybridgeConfig, Model206axConfig, PanelPort, PsiState, SandybridgeDevices,
    SandybridgeIgdConfig, Vr12Phases,
};
use fstart_driver_intel::southbridge::{gpio_ich as gpio, hda};

pub const SANDYBRIDGE_ECAM_BASE: u64 = fstart_driver_intel::sandybridge::DEFAULT_ECAM_BASE;
pub const SANDYBRIDGE_ECAM_BUSES: u16 = fstart_driver_intel::sandybridge::DEFAULT_ECAM_BUSES;
pub const BD82X6X_RCBA: u64 = fstart_driver_intel::bd82x6x::DEFAULT_RCBA;
pub const BD82X6X_PMBASE: u16 = fstart_driver_intel::bd82x6x::DEFAULT_PMBASE;
pub const BD82X6X_GPIOBASE: u16 = fstart_driver_intel::bd82x6x::DEFAULT_GPIOBASE;

#[derive(Debug, Clone, Copy)]
pub struct SandybridgeBd82x6xConfig {
    northbridge: IntelSandybridgeConfig,
    southbridge: IntelBd82x6xConfig,
    max_cpus: u16,
    pcie_attached: [Option<&'static fstart_core::smbios::Attached<'static>>; 8],
    pci_subsystem_ids: &'static [crate::facts::PciSubsystemId],
}

/// Panther Point xHCI port-routing masks (coreboot `xhci_switchable_ports` /
/// `superspeed_capable_ports`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XhciPorts {
    pub switchable: u32,
    pub superspeed_capable: u32,
}

impl SandybridgeBd82x6xConfig {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            northbridge: IntelSandybridgeConfig::new(),
            southbridge: IntelBd82x6xConfig::new(),
            max_cpus: 8,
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

    /// coreboot `spd_addresses`: channel 0 slot 0/1, channel 1 slot 0/1;
    /// zero means absent.
    #[must_use]
    pub const fn spd_addresses(mut self, addresses: [u8; 4]) -> Self {
        self.northbridge.spd_addresses = addresses;
        self
    }

    /// DDR3 clock cap (devicetree `max_mem_clock_mhz`); zero uses the fuses.
    #[must_use]
    pub const fn max_mem_clock_mhz(mut self, mhz: u16) -> Self {
        self.northbridge.max_mem_clock_mhz = mhz;
        self
    }

    /// IGD stolen memory, 32 MiB steps (coreboot `gfx_uma_size`).
    #[must_use]
    pub const fn gfx_uma_mib(mut self, mib: u32) -> Self {
        if mib == 0 || !mib.is_multiple_of(32) || mib > 512 {
            panic!("Sandy Bridge IGD UMA is 32..512 MiB in 32 MiB steps");
        }
        self.northbridge.gfx_uma_index = (mib / 32 - 1) as u8;
        self
    }

    /// The PEG ports, IGD and devices 4 and 7 the devicetree enables.
    #[must_use]
    pub const fn northbridge_devices(mut self, devices: SandybridgeDevices) -> Self {
        self.northbridge.devices = devices;
        self
    }

    #[must_use]
    pub const fn igd(mut self, igd: SandybridgeIgdConfig) -> Self {
        self.northbridge.igd = igd;
        self
    }

    /// coreboot `cpu_intel_model_206ax_config`, with the CMOS
    /// `hyper_threading` choice the PCH latches through its soft reset.
    #[must_use]
    pub const fn cpu(mut self, cpu: Model206axConfig) -> Self {
        self.northbridge.cpu = cpu;
        self.southbridge.hyper_threading = cpu.hyper_threading;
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
    /// `port`.
    #[must_use]
    pub const fn pcie_attached(
        mut self,
        port: RootPort,
        attached: &'static fstart_core::smbios::Attached<'static>,
    ) -> Self {
        let index = port.index();
        self.pcie_attached[index] = Some(attached);
        // A soldered-down device has no slot number or power limit.
        self.southbridge.pcie_ports[index].onboard =
            matches!(attached, fstart_core::smbios::Attached::Onboard(_));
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
        if sata.ports & !0x3f != 0 || sata.hotplug_ports & !sata.ports != 0 {
            panic!("SATA has ports 0..5 and hot-plug only on enabled ports");
        }
        self.southbridge.sata = Some(sata);
        self
    }

    /// coreboot `usb_port_config`.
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

    /// coreboot `pcie_hotplug_map`.
    #[must_use]
    pub const fn pcie_hotplug(mut self, port: RootPort) -> Self {
        self.southbridge.pcie_ports[port.index()].hotplug = true;
        self
    }

    /// coreboot `pcie_port_coalesce`: zero-based linear root port functions.
    #[must_use]
    pub const fn pcie_port_coalesce(mut self) -> Self {
        self.southbridge.pcie_port_coalesce = true;
        self
    }

    /// Devicetree `off` functions.
    #[must_use]
    pub const fn disable<const N: usize>(mut self, functions: [PchFunction; N]) -> Self {
        let mut index = 0;
        while index < N {
            self.southbridge.disabled = self.southbridge.disabled.push(functions[index]);
            index += 1;
        }
        self
    }

    /// coreboot `spi_uvscc`/`spi_lvscc`.
    #[must_use]
    pub const fn spi_vscc(mut self, upper: u32, lower: u32) -> Self {
        self.southbridge.spi_uvscc = upper;
        self.southbridge.spi_lvscc = lower;
        self
    }

    #[must_use]
    pub const fn docking_supported(mut self) -> Self {
        self.southbridge.docking_supported = true;
        self
    }

    /// coreboot `SERIRQ_CONTINUOUS_MODE`.
    #[must_use]
    pub const fn serirq_continuous(mut self) -> Self {
        self.southbridge.serirq_continuous = true;
        self
    }

    /// Power state after AC power loss (G3).
    #[must_use]
    pub const fn power_on_after_fail(mut self, state: PowerAfterG3) -> Self {
        self.southbridge.power_on_after_fail = state;
        self
    }

    #[must_use]
    pub const fn nmi(mut self, enabled: bool) -> Self {
        self.southbridge.nmi = enabled;
        self
    }

    /// The ME state the firmware enforces by default (coreboot `me_state`;
    /// the `me_state` option overrides it): `None` leaves the ME as it is.
    /// A change needs a global reset; the platform's CMOS option store
    /// keeps coreboot's `me_state_prev` guard against reset loops.
    #[must_use]
    pub const fn me_state(mut self, state: Option<MeState>) -> Self {
        self.southbridge.me_state = state;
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

    /// coreboot `xhci_switchable_ports` / `superspeed_capable_ports` (Panther
    /// Point xHCI USB3 routing). Call `.disable([PchFunction::Xhci])` on
    /// Cougar Point boards that lack xHCI.
    #[must_use]
    pub const fn xhci_ports(mut self, ports: XhciPorts) -> Self {
        self.southbridge.xhci_switchable_ports = ports.switchable;
        self.southbridge.superspeed_capable_ports = ports.superspeed_capable;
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
    pub const fn build(self) -> SandybridgeBd82x6xPlatform {
        let mut northbridge = self.northbridge;
        northbridge.rcba = self.southbridge.rcba;
        northbridge.pmbase = self.southbridge.pmbase;
        northbridge.hda_enabled = self.southbridge.enabled(PchFunction::Hda);
        let mut southbridge = self.southbridge;
        southbridge.me_state_guard = Some(fstart_driver_intel::bd82x6x::MeStateGuard::new(
            crate::facts::OPTION_WINDOW,
        ));
        SandybridgeBd82x6xPlatform {
            northbridge,
            southbridge,
            max_cpus: self.max_cpus,
            pcie_attached: self.pcie_attached,
            pci_subsystem_ids: self.pci_subsystem_ids,
        }
    }
}

impl Default for SandybridgeBd82x6xConfig {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SandybridgeBd82x6xPlatform {
    pub northbridge: IntelSandybridgeConfig,
    pub southbridge: IntelBd82x6xConfig,
    pub max_cpus: u16,
    pub pcie_attached: [Option<&'static fstart_core::smbios::Attached<'static>>; 8],
    pub pci_subsystem_ids: &'static [crate::facts::PciSubsystemId],
}

pub struct SandybridgeBd82x6x;

impl fstart_acpi::PcNamespace for SandybridgeBd82x6x {
    const LPC: fstart_acpi::AcpiPath = fstart_driver_intel::namespace::lpc::<
        fstart_driver_intel::sandybridge::IntelSandybridge,
        fstart_driver_intel::bd82x6x::IntelBd82x6x,
    >();
    const IGD: fstart_acpi::AcpiPath =
        fstart_driver_intel::namespace::igd::<fstart_driver_intel::sandybridge::IntelSandybridge>();
}

impl crate::IntelPlatform for SandybridgeBd82x6x {
    type Config = SandybridgeBd82x6xPlatform;
    const NAME: &'static str = "sandybridge/bd82x6x";
    /// coreboot `DCACHE_RAM_BASE` / `DCACHE_RAM_SIZE`.
    const CAR_BASE: u64 = 0xfefe_0000;
    const CAR_SIZE: u64 = 0x20000;
    /// Native raminit keeps its SPD set and training state on the stack.
    const BOOTBLOCK_STACK: u64 = 0x8000;
    const RETAINING_WARM_RESET: bool = true;
    /// Sandy Bridge D2/J1/Q0 and Ivy Bridge E1/L1.
    const FIT: bool = false;
    const MICROCODE_SIGNATURES: &'static [&'static str] = &["06-2a-07", "06-3a-09"];
}

impl crate::IntelPlatformConfig for SandybridgeBd82x6xPlatform {
    type Southbridge = fstart_driver_intel::bd82x6x::IntelBd82x6x;
    fn describe_options(&self, each: &mut dyn FnMut(fstart_options::Entry)) {
        crate::facts::describe_chipset::<
            fstart_driver_intel::sandybridge::IntelSandybridge,
            fstart_driver_intel::bd82x6x::IntelBd82x6x,
        >(&self.northbridge, &self.southbridge, each);
    }

    fn max_cpus(&self) -> u16 {
        self.max_cpus
    }

    fn pcie_attached(&self) -> &[Option<&'static fstart_core::smbios::Attached<'static>>] {
        &self.pcie_attached
    }

    fn ehci_debug(&self) -> Option<fstart_driver_usbdebug::Config> {
        self.southbridge.ehci_debug(
            self.northbridge.ecam_base as usize,
            self.northbridge.ecam_buses,
        )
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
    use fstart_arch::x86::{cpu::intel::model_206ax::Model206axCpuDriver, mp::MpHandle};
    use fstart_core::services::{
        FramebufferInfo, ServiceError,
        memory_detect::{E820State, MemoryDetector as _},
    };
    use fstart_driver_intel::restart::Stop;
    use fstart_driver_intel::{bd82x6x::IntelBd82x6x, sandybridge::IntelSandybridge};
    use fstart_pci::PciEcam;
    use fstart_store::Store;

    impl IntelStages for SandybridgeBd82x6x {
        type Chipset = SandybridgeChipset;
        const CACHE_BIOS_WINDOW: bool = false;

        const TRAINING_BUFFERS: Option<crate::memory_cache::TakeTrainingBuffers> = Some(|| {
            static WORKSPACE: crate::memory_cache::TrainingWorkspace<
                { fstart_driver_intel::sandybridge::raminit::TRAINING_RECORD_SIZE },
            > = crate::memory_cache::TrainingWorkspace::new();
            WORKSPACE.take()
        });
    }

    pub struct SandybridgeChipset {
        config: &'static SandybridgeBd82x6xPlatform,
        system_agent: IntelSandybridge,
        pch: IntelBd82x6x,
    }

    impl SandybridgeChipset {
        fn bind(config: &'static SandybridgeBd82x6xPlatform) -> Result<Self, ServiceError> {
            Ok(Self {
                config,
                system_agent: IntelSandybridge::new_from_config(&config.northbridge)?,
                pch: IntelBd82x6x::new_from_config(&config.southbridge)?,
            })
        }
    }

    impl Chipset for SandybridgeChipset {
        type Config = SandybridgeBd82x6xPlatform;
        type Northbridge = IntelSandybridge;
        type Southbridge = IntelBd82x6x;
        const S3_RESUME: bool = true;

        fn chips(&self) -> (&IntelSandybridge, &IntelBd82x6x) {
            (&self.system_agent, &self.pch)
        }

        fn chips_mut(&mut self) -> (&mut IntelSandybridge, &mut IntelBd82x6x) {
            (&mut self.system_agent, &mut self.pch)
        }

        fn training_identity(&self) -> Option<TrainingIdentity> {
            self.system_agent
                .training_identity()
                .map(TrainingIdentity::new)
        }

        fn reset(&self) -> ! {
            Self::Southbridge::reset_failed_resume()
        }
    }

    impl BootblockChipset for SandybridgeChipset {
        fn open(config: &'static SandybridgeBd82x6xPlatform) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.system_agent.pre_console_init()?;
            this.pch.bootblock_pre_console_init();
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), Stop> {
            self.system_agent.early_init()?;
            self.pch.early_init()?;
            Ok(())
        }

        fn boot_path(&mut self) -> BootPath {
            boot_path(self.pch.detect_s3_resume(), || {
                self.system_agent.detect_warm_reset()
            })
        }

        /// DMI trains before DRAM, and each side of the link waits for the other
        /// (coreboot `early_init_dmi`).
        fn prepare_memory(
            &mut self,
            boot_path: BootPath,
            _windows: BootstrapWindows,
        ) -> Result<(), Stop> {
            self.pch.setup_pads();
            self.pch.prepare_dmi();
            self.system_agent.train_dmi(boot_path)?;
            self.pch.finish_dmi()?;
            Ok(self.system_agent.finish_dmi()?)
        }

        unsafe fn train_memory(
            &mut self,
            boot_path: BootPath,
            cached: Option<&[u8]>,
            capture: &mut [u8],
        ) -> Result<Option<usize>, Stop> {
            crate::train_from_spds(
                &mut self.system_agent,
                &mut self.pch,
                boot_path,
                cached,
                capture,
            )
        }

        fn post_dram(&mut self) -> Result<(), Stop> {
            self.pch.init_after_memory();
            self.system_agent.mark_memory_trained();
            Ok(())
        }

        fn ram_end(&self) -> Result<u64, ServiceError> {
            self.system_agent.total_ram_bytes()
        }

        fn publish_memory(&self, store: &mut Store) -> Result<(), ServiceError> {
            crate::memory_info::publish(store, self.system_agent.memory_info().as_ref())
        }
    }

    impl RamstageChipset for SandybridgeChipset {
        type Cpus = Cpus<Model206axCpuDriver>;

        fn open(
            config: &'static SandybridgeBd82x6xPlatform,
            resume: bool,
        ) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.pch.set_resume(resume);
            this.system_agent.pre_console_init()?;
            this.pch.pre_console_init();
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), Stop> {
            self.system_agent.ramstage_early_init();
            Ok(self.pch.early_init()?)
        }

        unsafe fn detect_memory(
            &mut self,
            e820: &mut E820State,
            _store: &mut Store,
        ) -> Result<(), Stop> {
            detect_dram(SandybridgeBd82x6x::NAME, &self.system_agent, e820)?;
            self.system_agent.bound_pci_memory(e820);
            self.pch.enable_devices();
            Ok(())
        }

        fn set_s3(&mut self, enabled: bool) {
            self.pch.set_s3_enabled(enabled);
        }

        unsafe fn start_cpus(&mut self, smm_image: Option<Vec<u8>>) -> Result<Self::Cpus, Stop> {
            let driver = Model206axCpuDriver::new(
                self.config.northbridge.cpu,
                fstart_stage::microcode_blob(),
            );
            Ok(Cpus::start::<SandybridgeBd82x6x, _>(
                driver,
                &self.pch,
                self.config.max_cpus,
                smm_image,
            )?)
        }

        fn scan_pci(&mut self) -> Result<Box<PciEcam>, Stop> {
            Ok(crate::pci::scan(&self.system_agent, &self.pch, &[])?)
        }

        fn init_devices(&mut self, _pci: &PciEcam, _store: &mut Store) -> Result<(), Stop> {
            crate::pci::set_subsystem_ids(
                self.config.pci_subsystem_ids,
                fstart_driver_intel::southbridge::set_subsystem,
            );
            self.system_agent.northbridge_init();
            self.pch.init_devices()
        }

        fn finish_cpus(&mut self, cpus: Self::Cpus) -> Result<MpHandle, ServiceError> {
            cpus.finish::<SandybridgeBd82x6x>(
                Relocation::AfterSetup,
                self.pch.is_resume(),
                &self.system_agent,
                &self.pch,
            )
        }

        fn init_graphics(
            &mut self,
            boot: Graphics<'_>,
        ) -> Result<Option<FramebufferInfo>, ServiceError> {
            match boot {
                Graphics::Cold(memory) => {
                    self.system_agent.init_graphics()?;
                    self.system_agent.init_display(memory);
                    Ok(self.system_agent.framebuffer_info())
                }
                Graphics::Resume(opregion) => {
                    self.system_agent.resume_graphics(opregion)?;
                    Ok(None)
                }
            }
        }

        fn lock_memory(&mut self) -> Result<(), ServiceError> {
            self.system_agent.lock();
            Ok(())
        }

        unsafe fn finish(&mut self, mp: MpHandle) -> Result<Parked, Stop> {
            self.pch.lock()?;
            Ok(park(self, mp))
        }
    }

    impl IntelChipsetConfig for SandybridgeBd82x6xPlatform {
        type Northbridge = IntelSandybridge;
        fn northbridge(&'static self) -> &'static IntelSandybridgeConfig {
            &self.northbridge
        }

        fn southbridge(&'static self) -> &'static IntelBd82x6xConfig {
            &self.southbridge
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_shares_pch_resources_with_the_system_agent() {
        const CONFIG: SandybridgeBd82x6xPlatform = SandybridgeBd82x6xConfig::new()
            .spd_addresses([0x50, 0, 0x51, 0])
            .gfx_uma_mib(32)
            .laptop()
            .disable([PchFunction::Hda])
            .build();
        assert_eq!(CONFIG.northbridge.ecam_base, SANDYBRIDGE_ECAM_BASE);
        assert_eq!(CONFIG.northbridge.rcba, CONFIG.southbridge.rcba);
        assert_eq!(CONFIG.northbridge.pmbase, CONFIG.southbridge.pmbase);
        assert_eq!(CONFIG.northbridge.gfx_uma_index, 0);
        const { assert!(!CONFIG.northbridge.hda_enabled) };
        const { assert!(CONFIG.southbridge.laptop) };
    }

    #[test]
    fn ehci_debug_fits_below_the_64_bus_ecam() {
        use crate::IntelPlatformConfig;
        const CONFIG: SandybridgeBd82x6xPlatform = SandybridgeBd82x6xConfig::new()
            .ehci_debug_controller(EhciController::Ehci2)
            .build();
        let debug = CONFIG.ehci_debug().unwrap();
        assert_eq!((debug.device, debug.function), (0x1a, 0));
    }

    #[test]
    fn me_policy_is_opt_in_and_reaches_the_pch() {
        const DEFAULT: SandybridgeBd82x6xPlatform = SandybridgeBd82x6xConfig::new().build();
        assert_eq!(DEFAULT.southbridge.me_state, None);
        assert!(DEFAULT.southbridge.me_state_guard.is_some());
        const CONFIG: SandybridgeBd82x6xPlatform = SandybridgeBd82x6xConfig::new()
            .me_state(Some(MeState::Disabled))
            .build();
        assert_eq!(CONFIG.southbridge.me_state, Some(MeState::Disabled));
    }

    #[test]
    #[should_panic(expected = "32 MiB steps")]
    fn uma_size_is_checked() {
        let _ = SandybridgeBd82x6xConfig::new().gfx_uma_mib(48);
    }

    #[test]
    #[should_panic(expected = "LPC generic I/O decodes overlap")]
    fn rejects_overlapping_decodes_across_calls() {
        let _ = SandybridgeBd82x6xConfig::new()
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
