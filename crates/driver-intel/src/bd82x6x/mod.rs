//! Intel 6-series (Cougar Point) and 7-series (Panther Point) PCH
//! (coreboot `southbridge/intel/bd82x6x`).
//!
//! - [`early`]: bootblock decode, GPIO and SPI setup, the CPU flex-ratio/SMT
//!   soft reset, pre-DRAM USB, IOBP, DMI and thermal programming.
//! - [`devices`]: function enable/hide and PCIe root-port coalescing before
//!   enumeration; PCIe, SATA, USB and HD Audio init after it.
//! - [`lpc`]: the LPC bridge's ramstage power-management init.
//! - [`acpi`]: FADT/MADT facts and the PCH namespace.
//!
//! The finalize locks run from the ramstage like the other fstart ICH
//! drivers do, rather than from an SMI.

mod acpi;
mod devices;
mod early;
mod lpc;
pub mod me;
pub mod regs;

use crate::southbridge::gpio_ich::IchGpio;
use crate::southbridge::pmio_ich::{self as pmio, PmIo};
use crate::southbridge::smbus::I801SmBus;
use crate::southbridge::spibar::{SpiRegs, SwseqConfig};
use fstart_core::ConstVec;
use fstart_core::services::ServiceError;
use fstart_pci::ecam::EcamDevice;
use fstart_pci::{PciAddress, PciFixedBar, PciFixedBarType, PciFixedBars};
use me::{Me, MeBiosPath};
use regs::{FD2, GCS, GEN_PMCON_1, GEN_PMCON_LOCK, LpcConfig, Rcba, dev};
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

pub use crate::southbridge::ehci_debug::EhciController;
pub use crate::southbridge::gpio_ich::{GpiRoute, GpioConfig, GpioPin};
pub use crate::southbridge::hda::{HdaConfig, HdaVerbTable};
pub use crate::southbridge::lpc::LpcGenericIoDecode;
pub use crate::southbridge::options::MeState;
pub use me::MeStateGuard;

/// Fixed southbridge resources (coreboot `pch.h` and Kconfig defaults).
pub const DEFAULT_PMBASE: u16 = 0x0500;
/// Behind the 128 bytes at [`DEFAULT_PMBASE`]. The 128 bytes at ICH7's 0x480
/// would cover the ELCR at 0x4d0, which the GPIO block then hides.
pub const DEFAULT_GPIOBASE: u16 = 0x0580;
pub const DEFAULT_SMBUS_BASE: u16 = 0x0400;
pub const DEFAULT_RCBA: u64 = 0xfed1_c000;
pub const HPET_BASE: u64 = 0xfed0_0000;
pub const IOAPIC_BASE: u64 = 0xfec0_0000;
/// The I/O APIC's ID: programmed by `lpc_init`, described by MADT and DMAR.
pub const IOAPIC_ID: u8 = 2;
/// coreboot `PCH_IOAPIC_PCI_BUS/SLOT` and `PCH_HPET_PCI_BUS/SLOT`: the
/// requester IDs the DMAR scopes name.
pub const IOAPIC_BUS: u8 = 250;
pub const IOAPIC_DEV: u8 = 31;
pub const HPET_BUS: u8 = 250;
pub const HPET_DEV: u8 = 15;
/// PCH silicon family (Cougar Point 6-series vs Panther Point 7-series).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PchType {
    CougarPoint,
    PantherPoint,
}

const PCH_STEP_B0: u8 = 2;
const PCH_STEP_B1: u8 = 3;
/// UM77 has four root ports.
const PCI_DID_UM77: u16 = 0x1e58;
/// The mobile LPC device IDs (coreboot `pch_is_mobile`, from `pci_ids.h`).
const MOBILE_LPC_IDS: [u16; 17] = [
    0x1c41, 0x1c43, 0x1c47, 0x1c49, 0x1c4b, 0x1c4d,
    0x1c4f, // 6-series SFF/mobile/UM67/HM65/HM67/QS67/QM67
    0x1e42, 0x1e43, 0x1e55, 0x1e56, 0x1e57, 0x1e58, 0x1e59, 0x1e5d, 0x1e5e,
    0x1e5f, // 7-series
];
/// SATA IOBP Gen3 transmitter registers.
const SATA_IOBP_SP0G3IR: u32 = 0xea00_0151;
const SATA_IOBP_SP1G3IR: u32 = 0xea00_0051;

/// Physical PCH PCIe root port (00:1c.0..7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RootPort {
    Rp0 = 0,
    Rp1 = 1,
    Rp2 = 2,
    Rp3 = 3,
    Rp4 = 4,
    Rp5 = 5,
    Rp6 = 6,
    Rp7 = 7,
}

impl RootPort {
    pub const ALL: [Self; 8] = [
        Self::Rp0,
        Self::Rp1,
        Self::Rp2,
        Self::Rp3,
        Self::Rp4,
        Self::Rp5,
        Self::Rp6,
        Self::Rp7,
    ];

    #[must_use]
    pub const fn number(self) -> u8 {
        self as u8
    }

    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    #[must_use]
    pub const fn from_index(index: u8) -> Option<Self> {
        match index {
            0 => Some(Self::Rp0),
            1 => Some(Self::Rp1),
            2 => Some(Self::Rp2),
            3 => Some(Self::Rp3),
            4 => Some(Self::Rp4),
            5 => Some(Self::Rp5),
            6 => Some(Self::Rp6),
            7 => Some(Self::Rp7),
            _ => None,
        }
    }
}

/// Power state after AC power loss (G3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PowerAfterG3 {
    Off = 0,
    On = 1,
    Keep = 2,
}

impl PowerAfterG3 {
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// SATA interface speed cap (`CAP.ISS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SataSpeed {
    Gen1 = 1,
    Gen2 = 2,
    Gen3 = 3,
}

/// Per-port PCIe ASPM override.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PcieAspm {
    L0s = 1,
    L1 = 2,
    L0sL1 = 3,
}

/// Board policy for one physical PCIe root port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PciePortPolicy {
    /// Per-port ASPM override (`None` keeps the port's own).
    pub aspm: Option<PcieAspm>,
    /// Root port has a hot-plug slot.
    pub hotplug: bool,
    /// Soldered-down device: no slot number or power limit.
    pub onboard: bool,
}

impl PciePortPolicy {
    pub const DEFAULT: Self = Self {
        aspm: None,
        hotplug: false,
        onboard: false,
    };
}

/// SATA 1 policy (coreboot `sata_*` chip registers).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SataConfig {
    /// Implemented ports, bits 0..5.
    pub ports: u8,
    /// Hot-plug capable ports, a subset of `ports`.
    pub hotplug_ports: u8,
    /// Gen3 transmitter settings of ports 0 and 1; `None` keeps the default.
    pub port0_gen3_tx: Option<u32>,
    pub port1_gen3_tx: Option<u32>,
    /// Maximum interface speed (`None` keeps the chip default).
    pub interface_speed: Option<SataSpeed>,
}

impl SataConfig {
    /// AHCI on `ports` with the chip's default speed and transmitters.
    #[must_use]
    pub const fn ahci(ports: u8) -> Self {
        Self {
            ports,
            hotplug_ports: 0,
            port0_gen3_tx: None,
            port1_gen3_tx: None,
            interface_speed: None,
        }
    }
}

/// One USB 2.0 port (coreboot `struct southbridge_usb_port`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsbPort {
    pub enabled: bool,
    /// Index into the transmitter gain table, or a raw `USBIRx[11:0]` value
    /// when beyond it.
    pub current: u16,
    /// Over-current pin; ports 0..7 report on OC0..3, ports 8..13 on OC4..7.
    pub oc_pin: Option<u8>,
}

impl UsbPort {
    pub const DISABLED: Self = Self {
        enabled: false,
        current: 0,
        oc_pin: None,
    };

    #[must_use]
    pub const fn new(current: u16, oc_pin: Option<u8>) -> Self {
        Self {
            enabled: true,
            current,
            oc_pin,
        }
    }
}

/// PCH PCI functions a board can disable (coreboot devicetree `off`),
/// hidden through the function-disable registers (`pch_hide_devfn()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PchFunction {
    /// Panther Point only.
    Xhci,
    Mei1,
    Mei2,
    Ider,
    Kt,
    Gbe,
    Ehci1,
    Ehci2,
    Hda,
    /// PCIe root port 1..8 as its physical port.
    PcieRootPort(RootPort),
    PciBridge,
    Sata1,
    Smbus,
    Sata2,
    Thermal,
}

impl PchFunction {
    /// Bus-0 device and function.
    #[must_use]
    pub const fn devfn(self) -> u8 {
        match self {
            Self::Xhci => dev::XHCI,
            Self::Mei1 => dev::MEI1,
            Self::Mei2 => dev::MEI2,
            Self::Ider => dev::IDER,
            Self::Kt => dev::KT,
            Self::Gbe => dev::GBE,
            Self::Ehci1 => dev::EHCI1,
            Self::Ehci2 => dev::EHCI2,
            Self::Hda => dev::HDA,
            Self::PcieRootPort(port) => fstart_pci::devfn(dev::PCIE, port.number()),
            Self::PciBridge => dev::PCI_BRIDGE,
            Self::Sata1 => dev::SATA1,
            Self::Smbus => dev::SMBUS,
            Self::Sata2 => dev::SATA2,
            Self::Thermal => dev::THERMAL,
        }
    }
}

impl From<EhciController> for PchFunction {
    fn from(controller: EhciController) -> Self {
        match controller {
            EhciController::Ehci1 => Self::Ehci1,
            EhciController::Ehci2 => Self::Ehci2,
        }
    }
}

/// 6/7-series PCH policy (coreboot `southbridge_intel_bd82x6x_config`
/// plus the board's CMOS defaults): chipset defaults plus the board's
/// wiring.
#[derive(Debug, Clone, Copy)]
pub struct IntelBd82x6xConfig {
    pub rcba: u64,
    pub pmbase: u16,
    pub gpiobase: u16,
    pub smbus_base: u16,
    /// GPIO pad configuration (coreboot `mainboard_gpio_map`).
    pub gpio: GpioConfig,
    pub gpi_routing: [GpiRoute; 16],
    /// GPE0_EN (PMBASE+0x28).
    pub gpe0_en: u32,
    pub alt_gp_smi_en: u16,
    /// LPC generic I/O decodes (GEN1..4_DEC).
    pub lpc_generic_io: ConstVec<LpcGenericIoDecode, 4>,
    pub sata: Option<SataConfig>,
    /// Renumber enabled root ports linearly from function 0.
    pub pcie_port_coalesce: bool,
    /// Per-port policy indexed by physical [`RootPort`].
    pub pcie_ports: [PciePortPolicy; 8],
    /// Docking station support (FADT `DCK_CAP`).
    pub docking_supported: bool,
    pub xhci_switchable_ports: u32,
    pub superspeed_capable_ports: u32,
    pub usb_ports: [UsbPort; 14],
    pub spi_uvscc: u32,
    pub spi_lvscc: u32,
    pub spi_ops: SwseqConfig,
    /// Devicetree-disabled functions.
    pub disabled: ConstVec<PchFunction, 24>,
    /// The board's ME state (coreboot `me_state`), which the user option
    /// overrides; `None` leaves the ME as it is. Hiding MEI is `disabled`.
    pub me_state: Option<MeState>,
    /// Where an ME state change records its attempt; without it the
    /// firmware never changes the ME's state.
    pub me_state_guard: Option<MeStateGuard>,
    /// Power state after AC power loss (G3).
    pub power_on_after_fail: PowerAfterG3,
    /// Unmask NMI sources.
    pub nmi: bool,
    /// Mobile ACPI PM profile.
    pub laptop: bool,
    pub hda: Option<HdaConfig>,
    /// The EHCI controller wired to the board's debug connector, if not the
    /// default ([`EhciController::select`]).
    pub ehci_debug_controller: Option<EhciController>,
    /// Serial IRQ stays in continuous mode (coreboot
    /// `SERIRQ_CONTINUOUS_MODE`).
    pub serirq_continuous: bool,
    /// Hyper-threading enabled (CMOS `hyper_threading`).
    pub hyper_threading: bool,
    /// GPIO that gates the DIMM reset across S3 (coreboot
    /// `DRAM_RESET_GATE_GPIO`), driven low by SMM on S3 entry.
    pub dram_reset_gate_gpio: Option<u8>,
}

impl IntelBd82x6xConfig {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            rcba: DEFAULT_RCBA,
            pmbase: DEFAULT_PMBASE,
            gpiobase: DEFAULT_GPIOBASE,
            smbus_base: DEFAULT_SMBUS_BASE,
            gpio: GpioConfig::new(),
            gpi_routing: [GpiRoute::Disabled; 16],
            gpe0_en: 0,
            alt_gp_smi_en: 0,
            lpc_generic_io: ConstVec::new(LpcGenericIoDecode { base: 0, size: 0 }),
            sata: None,
            pcie_port_coalesce: false,
            pcie_ports: [PciePortPolicy::DEFAULT; 8],
            docking_supported: false,
            xhci_switchable_ports: 0,
            superspeed_capable_ports: 0,
            usb_ports: [UsbPort::DISABLED; 14],
            spi_uvscc: 0,
            spi_lvscc: 0,
            spi_ops: SwseqConfig::DEFAULT,
            disabled: ConstVec::new(PchFunction::Xhci),
            me_state: None,
            me_state_guard: None,
            power_on_after_fail: PowerAfterG3::On,
            nmi: false,
            laptop: false,
            hda: None,
            ehci_debug_controller: None,
            serirq_continuous: false,
            hyper_threading: true,
            dram_reset_gate_gpio: None,
        }
    }

    /// Whether the board left `function` enabled.
    #[must_use]
    pub const fn enabled(&self, function: PchFunction) -> bool {
        let mut index = 0;
        while index < self.disabled.len() {
            if self.disabled.get(index).devfn() == function.devfn() {
                return false;
            }
            index += 1;
        }
        true
    }

    /// The EHCI debug console if the platform selects USB debug, with
    /// the northbridge's ECAM window.
    pub fn ehci_debug(
        &self,
        ecam_base: usize,
        ecam_buses: u16,
    ) -> Option<fstart_driver_usbdebug::Config> {
        let function = EhciController::select(self.ehci_debug_controller, |controller| {
            self.enabled(controller.into())
        })?;
        crate::southbridge::ehci_debug::config_with_ecam_size(
            PchFunction::from(function).devfn(),
            ecam_base,
            u64::from(ecam_buses) << 20,
            &[(self.rcba, 0x4000)],
        )
    }

    /// The board's values of the user options.
    pub const fn options(&self) -> crate::southbridge::options::Options {
        let mut options = crate::southbridge::options::Options::from_config(
            self.power_on_after_fail.as_u8(),
            None,
        );
        options.nmi = self.nmi;
        options.me_state = self.me_state;
        options
    }
}

impl Default for IntelBd82x6xConfig {
    fn default() -> Self {
        Self::new()
    }
}

/// Physical root port to enumerated PCI function mapping after presence
/// detection and coalescing (RPFN).
struct PortMapping {
    /// Enumerated function number for each enabled physical root port.
    functions: [Option<u8>; 8],
    /// Hot-plug policy indexed by enumerated function number.
    hotplug_by_function: [bool; 8],
}

impl PortMapping {
    fn identity(config: &IntelBd82x6xConfig) -> Self {
        Self {
            functions: core::array::from_fn(|port| {
                let rp = RootPort::ALL[port];
                config
                    .enabled(PchFunction::PcieRootPort(rp))
                    .then_some(rp.number())
            }),
            hotplug_by_function: core::array::from_fn(|port| config.pcie_ports[port].hotplug),
        }
    }

    fn function(&self, port: RootPort) -> Option<u8> {
        self.functions[port.index()]
    }

    fn is_hotplug_function(&self, func: u8) -> bool {
        self.hotplug_by_function
            .get(usize::from(func))
            .copied()
            .unwrap_or(false)
    }

    fn hotplug_by_function(&self) -> &[bool; 8] {
        &self.hotplug_by_function
    }
}

/// The 6/7-series PCH.
pub struct IntelBd82x6x {
    config: &'static IntelBd82x6xConfig,
    /// The user options over the board config.
    options: crate::southbridge::options::Options,
    smbus: Option<I801SmBus>,
    /// Advertise `_S3_`; set once training and stage caches persisted.
    s3_enabled: bool,
    /// This boot resumes from S3.
    resume: bool,
    /// Root port enable and RPFN function mapping.
    pcie_ports: PortMapping,
}

// SAFETY: firmware initializes the PCH on the BSP before concurrency exists.
unsafe impl Send for IntelBd82x6x {}
// SAFETY: only configuration, fixed I/O bases and boot-time state.
unsafe impl Sync for IntelBd82x6x {}

impl IntelBd82x6x {
    /// The GPIO controller, for board code to take the pins it wires.
    #[must_use]
    pub const fn gpio(&self) -> IchGpio {
        IchGpio::pch(self.config.gpiobase)
    }

    fn lpc() -> EcamDevice {
        EcamDevice::from_devfn(0, dev::LPC)
    }

    fn lpc_regs(&self) -> &'static LpcConfig {
        // SAFETY: the LPC bridge is the fixed 00:1f.0 and ECAM is enabled.
        unsafe { Self::lpc().regs::<LpcConfig>() }
    }

    fn rcba(&self) -> &'static Rcba {
        // SAFETY: RCBA is enabled at the validated base in pre_console_init.
        unsafe { &*(self.config.rcba as usize as *const Rcba) }
    }

    fn spi(&self) -> &'static SpiRegs {
        &self.rcba().spi
    }

    fn pm(&self) -> PmIo {
        PmIo::new(self.config.pmbase)
    }

    /// SMI routing view of this PCH for SMM installation; SMM gates the DRAM
    /// reset before S3 like coreboot's bd82x6x handler.
    #[must_use]
    pub const fn smi(&self) -> crate::southbridge::smi::IchSmi {
        let smi = crate::southbridge::smi::IchSmi::new(
            self.config.pmbase,
            crate::southbridge::smi::ICH8_GPE0,
        )
        .with_sleep_smi(self.config.gpiobase)
        .with_power_on_after_fail(self.options.power_on_after_fail == 1);
        match self.config.dram_reset_gate_gpio {
            Some(gpio) => smi.with_dram_reset_gate(gpio),
            None => smi,
        }
    }

    #[must_use]
    pub const fn config_ref(&self) -> &'static IntelBd82x6xConfig {
        self.config
    }

    fn device_id(&self) -> u16 {
        self.lpc_regs().device_id.get()
    }

    /// coreboot `pch_silicon_type`.
    fn pch_type(&self) -> Option<PchType> {
        match (self.device_id() >> 8) as u8 {
            0x1c => Some(PchType::CougarPoint),
            0x1e => Some(PchType::PantherPoint),
            _ => None,
        }
    }

    /// coreboot `pch_silicon_revision`.
    fn pch_revision(&self) -> u8 {
        self.lpc_regs().revision_id.get()
    }

    /// coreboot `pch_silicon_supported`.
    fn silicon_supported(&self, kind: PchType, revision: u8) -> bool {
        match (kind, self.pch_type()) {
            (PchType::CougarPoint, Some(PchType::CougarPoint)) => self.pch_revision() >= revision,
            (PchType::CougarPoint, Some(PchType::PantherPoint)) => true,
            (PchType::PantherPoint, Some(PchType::PantherPoint)) => self.pch_revision() >= revision,
            _ => false,
        }
    }

    fn is_mobile(&self) -> bool {
        MOBILE_LPC_IDS.contains(&self.device_id())
    }

    fn root_ports(&self) -> u8 {
        if self.device_id() == PCI_DID_UM77 {
            4
        } else {
            8
        }
    }

    /// The CPU's platform type (coreboot `get_platform_type`: CAPID0 bits
    /// of the host bridge device ID), which the CLKRUN policy follows.
    fn mobile_platform(&self) -> bool {
        EcamDevice::new(0, 0, 0).read16(fstart_pci::PCI_DEVICE_ID) & 0xc == 0x4
    }

    fn wait_iobp(&self) -> bool {
        let done =
            fstart_arch::x86::wait_us(10_000, || !self.rcba().iobps.is_set(regs::IOBPS::BUSY));
        if !done {
            fstart_log::error!("bd82x6x: IOBP timeout");
        }
        done
    }

    /// coreboot `pch_iobp_update` (`common.c`).
    fn iobp_update(&self, address: u32, and: u32, or: u32) {
        let r = self.rcba();
        // CPT B0+ and PPT use one read/write opcode; CPT A-steps read with
        // bit 8 also set.
        let read_op = if self.silicon_supported(PchType::CougarPoint, PCH_STEP_B0) {
            regs::IOBPS::OPCODE::ReadWrite
        } else {
            regs::IOBPS::OPCODE::ReadA0
        };
        r.iobpiri.set(address);
        r.iobps.modify(read_op);
        if !self.wait_iobp() {
            return;
        }
        let data = r.iobpd.get();
        if !self.wait_iobp() {
            return;
        }
        if r.iobps.read(regs::IOBPS::STATUS) != 0 {
            fstart_log::error!("bd82x6x: IOBP read {:#x} failed", address);
            return;
        }
        r.iobps.modify(regs::IOBPS::OPCODE::ReadWrite);
        if !self.wait_iobp() {
            return;
        }
        r.iobpd.set((data & and) | or);
        if !self.wait_iobp() {
            return;
        }
        // Repeat write opcode and check status.
        r.iobps.modify(regs::IOBPS::OPCODE::ReadWrite);
        if !self.wait_iobp() {
            return;
        }
        if r.iobps.read(regs::IOBPS::STATUS) != 0 {
            fstart_log::error!("bd82x6x: IOBP write {:#x} failed", address);
        }
    }

    fn me(&self) -> Me {
        Me::new()
    }

    /// The user's ME policy, when the platform can guard its transition.
    fn me_control(&self) -> Option<me::MeControl> {
        let state = self.options.me_state?;
        match self.config.me_state_guard {
            Some(guard) => Some(me::MeControl { state, guard }),
            None => {
                fstart_log::error!("bd82x6x: no ME state guard storage; ME left as it is");
                None
            }
        }
    }

    /// coreboot `intel_me_init`: report the ME, apply the optional state
    /// policy before lockdown, and hide it on S3 without sending MKHI
    /// messages.
    fn me_init(&self) -> Result<(), ServiceError> {
        let me = self.me();
        let control = self.me_control();
        let path = me.bios_path(self.resume);
        fstart_log::info!("bd82x6x: ME BIOS path {}", path as u8);
        match path {
            MeBiosPath::S3Wake => {
                me.hide(|| self.rcba().fd2.modify(FD2::MEI1::SET));
            }
            MeBiosPath::Normal => {
                // Do not send a state-changing request on an invalid extend
                // register or an incomplete ME 8 MBP stream.
                let initialized = (|| {
                    if !me.extend_valid() {
                        return Err(ServiceError::HardwareError);
                    }
                    let mei = me.mei().ok_or(ServiceError::NotInitialized)?;
                    if me.device_id() == Some(me::DEVID_ME_8) {
                        mei.read_mbp()?;
                    } else {
                        mei.log_firmware_version()?;
                    }
                    Ok(mei)
                })();
                match initialized {
                    Ok(mei) => {
                        if let Some(control) = control {
                            me.apply_control(control, path, Some(&mei))?.perform();
                        }
                    }
                    Err(err) => {
                        fstart_log::error!("bd82x6x: ME initialization failed");
                        if control.is_some() {
                            return Err(err);
                        }
                    }
                }
            }
            MeBiosPath::Disable => {
                if let Some(control) = control {
                    me.apply_control(control, path, None)?.perform();
                }
                me.hide(|| self.rcba().fd2.modify(FD2::MEI1::SET));
            }
            _ => {
                // Error/recovery is not a usable normal or soft-disable state.
                if control.is_some() {
                    return Err(ServiceError::NotInitialized);
                }
            }
        }
        Ok(())
    }

    /// coreboot `intel_pch_finalize_smm` + `intel_me_finalize_smm`.
    fn lockdown(&self) {
        let r = self.rcba();
        let me = self.me();
        me.finalize();
        if me.device_id().is_some() {
            r.fd2.modify(FD2::MEI1::SET);
        }
        self.spi().lock();
        r.cir0.modify(regs::CIR0::TC_LOCKDOWN::SET);
        r.gcs.modify(GCS::BILD::SET);
        r.fdsw.modify(regs::FDSW::LOCK::SET);
        let lpc = self.lpc_regs();
        lpc.gen_pmcon_1.modify(GEN_PMCON_1::SMI_LOCK::SET);
        lpc.gen_pmcon_lock
            .modify(GEN_PMCON_LOCK::ACPI_BASE_LOCK::SET + GEN_PMCON_LOCK::SLP_STR_POL_LOCK::SET);
        lpc.etr3
            .modify(regs::ETR3::CF9GR::CLEAR + regs::ETR3::CF9LOCK::SET);
        // R/WO registers.
        r.lcap.set(r.lcap.get());
        let hda = EcamDevice::from_devfn(0, dev::HDA);
        if hda.is_present() {
            hda.write32(0x74, hda.read32(0x74));
        }
        self.pm().tco().lock();
        fstart_log::info!("bd82x6x: chipset locked down");
    }
}

impl crate::southbridge::smi::SmiControl for IntelBd82x6x {
    type EnableState = crate::southbridge::smi::SmiEnableState;
    type HandlerConfig = crate::southbridge::smi::IchSmmConfig;

    fn smm_handler_config(&self) -> Self::HandlerConfig {
        self.smi().smm_handler_config()
    }
    fn set_acpi_mode(&self, enabled: bool) {
        self.smi().set_acpi_mode(enabled);
    }
    fn quiesce_for_relocation(&self, clear_wake_status: bool) -> Self::EnableState {
        self.smi().quiesce_for_relocation(clear_wake_status)
    }
    fn enable_permanent_smi(&self, previous: Self::EnableState, clear_wake_status: bool) {
        self.smi().enable_permanent_smi(previous, clear_wake_status);
    }
    fn lock_permanent_smi(&self) -> bool {
        self.smi().lock_permanent_smi()
    }
}

/// Reject board policy the PCH cannot express before touching hardware.
fn validate(config: &IntelBd82x6xConfig) -> Result<(), ServiceError> {
    let aligned = |base: u64, size: u64| {
        base != 0 && base <= u64::from(u32::MAX) && base.is_multiple_of(size)
    };
    if !aligned(config.rcba, 0x4000)
        || config.pmbase == 0
        || config.pmbase & 0x7f != 0
        || config.gpiobase == 0
        || config.gpiobase & 0x7f != 0
        || config.smbus_base == 0
        || config.smbus_base & 0x1f != 0
        || config
            .sata
            .is_some_and(|sata| sata.ports & !0x3f != 0 || sata.hotplug_ports & !sata.ports != 0)
        || (config.sata.is_some() && !config.enabled(PchFunction::Sata1))
        || config
            .usb_ports
            .iter()
            .any(|port| port.oc_pin.is_some_and(|pin| pin > 7))
        || config.dram_reset_gate_gpio.is_some_and(|gpio| gpio > 75)
        || (config.me_state.is_some() && !config.enabled(PchFunction::Mei1))
        || config
            .ehci_debug_controller
            .is_some_and(|controller| !config.enabled(controller.into()))
        || RootPort::ALL.iter().any(|&port| {
            config.pcie_ports[port.index()].hotplug
                && !config.enabled(PchFunction::PcieRootPort(port))
        })
    {
        return Err(ServiceError::InvalidParam);
    }
    let decodes = config.lpc_generic_io.as_slice();
    if decodes.iter().any(|window| window.encode().is_none())
        || decodes
            .iter()
            .enumerate()
            .any(|(i, a)| decodes[i + 1..].iter().any(|b| a.overlaps(*b)))
    {
        return Err(ServiceError::InvalidParam);
    }
    Ok(())
}

impl crate::IntelSouthbridgeDriver for IntelBd82x6x {
    fn io_blocks(&self) -> [crate::southbridge::IoBlock; 2] {
        [
            crate::southbridge::IoBlock::pm(self.config.pmbase),
            self.gpio().io(),
        ]
    }

    fn lpc_windows(&self) -> &'static [crate::southbridge::lpc::LpcGenericIoDecode] {
        self.config.lpc_generic_io.as_slice()
    }

    const ACPI_LPC_NAME: &'static str = "LPCB";
    type Config = IntelBd82x6xConfig;
    type Options = crate::southbridge::options::Options;
    const KNOBS: &'static [fstart_options::Knob<Self::Options>] = &[
        crate::southbridge::options::POWER_ON_AFTER_FAIL_KEEP,
        crate::southbridge::options::NMI,
        crate::southbridge::options::ME_STATE,
    ];

    fn board_options(config: &Self::Config) -> Self::Options {
        config.options()
    }

    fn options(&self) -> Self::Options {
        self.options
    }

    fn set_options(&mut self, options: Self::Options) {
        self.options = options;
    }

    fn new_from_config(config: &'static Self::Config) -> Result<Self, ServiceError> {
        validate(config)?;
        Ok(Self {
            config,
            options: Self::board_options(config),
            smbus: None,
            s3_enabled: false,
            resume: false,
            pcie_ports: PortMapping::identity(config),
        })
    }

    fn config(&self) -> &'static Self::Config {
        self.config
    }

    fn root_port_function(&self, port: u8) -> Option<u8> {
        self.pcie_ports.function(RootPort::from_index(port)?)
    }

    fn smbus_mut(&mut self) -> Option<&mut I801SmBus> {
        self.smbus.as_mut()
    }

    fn fixed_pci_bars(&self) -> PciFixedBars {
        let mut bars = PciFixedBars::new();
        bars.push(PciFixedBar {
            address: {
                let (dev, func) = fstart_pci::devfn_parts(dev::SMBUS);
                PciAddress::new(0, 0, dev, func)
            },
            register: 0x20,
            kind: PciFixedBarType::Io,
            base: u64::from(self.config.smbus_base),
            size: 0x20,
            prefetchable: false,
        })
        .expect("PCH fixed PCI resource list capacity");
        bars
    }
}

impl IntelBd82x6x {
    /// coreboot `early_pch_init_native` and the PCH half of
    /// `early_init_dmi` before the system agent trains the link.
    pub fn prepare_dram_link_init(&mut self) -> Result<(), ServiceError> {
        self.early_pch_init_native();
        self.dmi_pre();
        Ok(())
    }

    /// The PCH virtual channels after the system agent's, then
    /// `early_thermal_init`.
    pub fn finish_dram_link_init(&mut self) -> Result<(), ServiceError> {
        self.dmi_post()?;
        self.early_thermal_init();
        Ok(())
    }
}

impl crate::steps::SouthbridgeSteps for IntelBd82x6x {
    /// coreboot bootblock and `early_pch_init()` up to the GPIOs: SPI
    /// caching, LPC decode, BARs, port 80, SPI speed, upper CMOS and early
    /// USB/RMH routing (which puts EHCI at .0 before the debug console probes
    /// it). Every write is idempotent: the DRAM mainstage repeats this phase.
    fn pre_console_init(&mut self) -> Result<(), ServiceError> {
        // SAFETY: the bootblock maps ECAM before southbridge init.
        let flash = unsafe { crate::southbridge::lpc::flash_config() };
        flash.enable_prefetching_and_caching();
        // Cache commits precede device finalization. Establish the same write
        // policy coreboot's spi_init() does before the first flash operation.
        flash.prepare_firmware_writes();
        self.early_pch_init();
        self.rcba().gcs.modify(GCS::PCI_POST::CLEAR);
        self.set_spi_speed();
        self.rcba().rc.write(regs::RC::UPPER_RAM_ENABLE::SET);
        self.early_usb_init();
        Ok(())
    }

    fn bootblock_pre_console_init(&mut self) -> Result<(), ServiceError> {
        self.pre_console_init()?;
        self.cpu_soft_reset();
        Ok(())
    }

    /// coreboot romstage before raminit: GbE strap and SMBus.
    fn early_init(&mut self) -> Result<(), ServiceError> {
        self.enable_gbe();
        self.smbus = Some(I801SmBus::enable_on_i801(
            dev::SMBUS,
            self.config.smbus_base,
        ));
        Ok(())
    }

    /// coreboot `early_pch_init()`'s `setup_pch_gpios()`: bootblock only,
    /// before DRAM training; the mainstage must not drive the pads again.
    fn pre_raminit_init(&mut self) -> Result<(), ServiceError> {
        self.gpio().setup(&self.config.gpio);
        Ok(())
    }

    fn detect_s3_resume(&self) -> bool {
        IntelBd82x6x::detect_s3_resume(self)
    }

    fn set_s3_enabled(&mut self, enabled: bool) {
        self.s3_enabled = enabled;
    }

    fn set_resume(&mut self, resume: bool) {
        self.resume = resume;
    }

    fn training_identity(&self) -> Option<[u8; 5]> {
        // SAFETY: the LPC bridge is the fixed 00:1f.0.
        let header = unsafe { Self::lpc().regs::<fstart_pci::PciType0Config>() };
        Some(crate::southbridge::lpc::training_identity(header))
    }

    /// coreboot romstage after raminit: `early_pch_reset_pmcon`, the default
    /// interrupt map and `southbridge_rcba_config`.
    fn prepare_early_post_dram_init(&mut self) -> Result<(), ServiceError> {
        let pmcon3 = &self.lpc_regs().gen_pmcon_3;
        pmcon3.modify(regs::GEN_PMCON_3::RTC_BATTERY_DEAD::CLEAR);
        self.configure_default_intmap();
        self.rcba()
            .fd
            .modify(regs::FD::ALWAYS0::SET + regs::FD::ALWAYS26::SET);
        Ok(())
    }

    /// coreboot `pch_enable()` for every function: device enables, root
    /// port coalescing and the SATA map before resource allocation.
    fn chip_init(&mut self) -> Result<(), ServiceError> {
        self.enable_devices();
        Ok(())
    }

    fn post_dram_init(&mut self) -> Result<(), ServiceError> {
        self.lpc_init();
        self.pcie_init();
        self.usb_init();
        if self.config.enabled(PchFunction::Smbus)
            && let Some(bus) = self.smbus.as_ref()
        {
            bus.pch_ramstage(EcamDevice::from_devfn(0, dev::SMBUS));
        }
        if let Some(sata) = self.config.sata {
            self.sata_init(&sata);
        }
        if self.config.enabled(PchFunction::Hda) {
            self.hda_init();
        }
        if self.config.enabled(PchFunction::Mei1) {
            self.me_init()?;
        }
        self.write_interrupt_lines();
        fstart_log::info!("bd82x6x: ramstage init complete");
        Ok(())
    }

    /// coreboot `lpc_final` and the `APM_CNT_FINALIZE` handlers, run from
    /// the ramstage before the payload. Like the Ibex Peak binding, this
    /// development configuration keeps firmware SPI writes open for the
    /// training cache, the flash log and payload writes.
    fn finalize_init(&mut self) -> Result<(), ServiceError> {
        self.spi().finalize_ops(&self.config.spi_ops);
        // SAFETY: fixed LPC function; ECAM is up.
        unsafe { crate::southbridge::lpc::flash_config() }.prepare_firmware_writes();
        self.lockdown();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IntelSouthbridgeDriver;

    #[test]
    fn rejects_policy_the_pch_cannot_express() {
        static GOOD: IntelBd82x6xConfig = IntelBd82x6xConfig::new();
        assert!(IntelBd82x6x::new_from_config(&GOOD).is_ok());
        static BAD_OC: IntelBd82x6xConfig = IntelBd82x6xConfig {
            usb_ports: [UsbPort::new(0, Some(8)); 14],
            ..IntelBd82x6xConfig::new()
        };
        assert!(IntelBd82x6x::new_from_config(&BAD_OC).is_err());
        static HOTPLUG_ON_DISABLED: IntelBd82x6xConfig = IntelBd82x6xConfig {
            pcie_ports: [
                PciePortPolicy::DEFAULT,
                PciePortPolicy::DEFAULT,
                PciePortPolicy {
                    hotplug: true,
                    ..PciePortPolicy::DEFAULT
                },
                PciePortPolicy::DEFAULT,
                PciePortPolicy::DEFAULT,
                PciePortPolicy::DEFAULT,
                PciePortPolicy::DEFAULT,
                PciePortPolicy::DEFAULT,
            ],
            disabled: ConstVec::new(PchFunction::Xhci)
                .push(PchFunction::PcieRootPort(RootPort::Rp2)),
            ..IntelBd82x6xConfig::new()
        };
        assert!(IntelBd82x6x::new_from_config(&HOTPLUG_ON_DISABLED).is_err());
        static SATA_DISABLED: IntelBd82x6xConfig = IntelBd82x6xConfig {
            sata: Some(SataConfig::ahci(1)),
            disabled: ConstVec::new(PchFunction::Xhci).push(PchFunction::Sata1),
            ..IntelBd82x6xConfig::new()
        };
        assert!(IntelBd82x6x::new_from_config(&SATA_DISABLED).is_err());
    }

    #[test]
    fn ehci_debug_maps_the_selected_controller() {
        let mut config = IntelBd82x6xConfig::new();
        let debug =
            |config: &IntelBd82x6xConfig| config.ehci_debug(0xf000_0000, 64).map(|d| d.address());
        assert_eq!(debug(&config), Some(PciAddress::new(0, 0, 0x1a, 0)));
        config.ehci_debug_controller = Some(EhciController::Ehci1);
        assert_eq!(debug(&config), Some(PciAddress::new(0, 0, 0x1d, 0)));
        config.disabled = config.disabled.push(PchFunction::Ehci1);
        assert_eq!(debug(&config), None);
    }

    #[test]
    fn explicit_me_policy_requires_mei1_to_be_enumerated() {
        static CONFIG: IntelBd82x6xConfig = IntelBd82x6xConfig {
            me_state: Some(MeState::Disabled),
            disabled: ConstVec::new(PchFunction::Xhci).push(PchFunction::Mei1),
            ..IntelBd82x6xConfig::new()
        };
        assert!(matches!(
            IntelBd82x6x::new_from_config(&CONFIG),
            Err(ServiceError::InvalidParam)
        ));
    }

    #[test]
    fn smm_receives_the_users_power_on_after_failure_policy() {
        use crate::southbridge::smi::SmiControl;
        static CONFIG: IntelBd82x6xConfig = IntelBd82x6xConfig {
            power_on_after_fail: PowerAfterG3::Off,
            dram_reset_gate_gpio: Some(10),
            ..IntelBd82x6xConfig::new()
        };
        let mut pch = IntelBd82x6x::new_from_config(&CONFIG).unwrap();
        let board = pch.smm_handler_config();
        let mut options = pch.options();
        options.power_on_after_fail = 1;
        pch.set_options(options);
        assert_ne!(pch.smm_handler_config(), board);
    }
}
