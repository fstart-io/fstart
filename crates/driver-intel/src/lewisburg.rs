// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Lewisburg (C620) PCH. It is a Sunrise Point-H derivative and shares
//! that PCH's sideband, LPC, interrupt, PMC, SMI and TCO blocks; the FSP does
//! the rest of its silicon setup.
//!
//! Reference: coreboot `soc/intel/xeon_sp/lbg` and its bootblock.

mod acpi;
pub mod smm;

use crate::{
    IntelSouthbridgeDriver,
    skylake::early_sa::EcamConfig,
    southbridge::{IoBlock, lpc::LpcGenericIoDecode, smbus::I801SmBus},
    sunrise_point::{
        dmi, early,
        gpio::{Family, Gpio, PadConfig},
        irq,
        lpc::{self, DecodeConfig},
        pcr::{self, Pcr},
        pmc::{self, AfterPowerLoss, PmcRegisters},
        smi, tco,
    },
    xeon_sp::ioapic,
};
use fstart_core::services::ServiceError;
use fstart_fsp::Reset;
use fstart_pci::{
    PCI_COMMAND_BITS, PciEcam, PciFixedBar, PciFixedBarType, PciFixedBars, ecam::EcamDevice,
};
use tock_registers::{
    interfaces::{ReadWriteable, Readable, Writeable},
    register_bitfields,
};

/// Where the FSP expects the ACPI registers.
pub const ACPI_BASE: u16 = pmc::LEWISBURG_ACPI_BASE;
const PM_BLOCK: IoBlock = IoBlock {
    base: ACPI_BASE,
    size: 0x100,
};

/// The interrupts of the legacy blocks; the FSP routes the devices'.
const INTERRUPTS: irq::Policy = irq::Policy::NATIVE;

/// Offset 0xe1 (8-bit) of the sideband bridge: hides its configuration space.
const P2SB_HIDE: u16 = 0xe1;

#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub decodes: DecodeConfig,
    /// The board's pads, set before the FSP runs. Without them FSP-M
    /// initializes only the first socket (seen on a Tioga Pass).
    pub pads: &'static [PadConfig],
    pub after_power_loss: AfterPowerLoss,
    /// The PCH's Ethernet controller is wired up.
    pub lan: bool,
    /// The audio controller.
    pub hda: bool,
}

register_bitfields![u8,
    /// `FNCFG`, offset 0x530 (8-bit) of the audio function.
    AudioFunction [
        CONTROLLER_OFF OFFSET(0) NUMBITS(1) [],
        DSP_OFF OFFSET(2) NUMBITS(1) [],
        LOCK OFFSET(4) NUMBITS(1) []
    ]
];
register_bitfields![u32,
    /// `PCS`, offset 0x54 (32-bit) of the audio function.
    AudioPower [
        STATE OFFSET(0) NUMBITS(2) [
            D3Hot = 3
        ]
    ],
    /// The shadowed PCI enables of a function in a primary sideband fabric.
    Shadow [ HIDE OFFSET(8) NUMBITS(1) [] ],
    /// `DMICTL`, PCR DMI offset 0x2234 (32-bit).
    DmiControl [ SRLOCK OFFSET(31) NUMBITS(1) [] ]
];
/// Offset 0x2234 (32-bit) in PCR port DMI.
const DMI_CONTROL: u16 = 0x2234;
/// Those of the audio and Ethernet functions in PSF3 (32-bit).
const AUDIO_SHADOW: u16 = 0x181c;
const LAN_SHADOW: u16 = 0x161c;

pub struct Lewisburg {
    config: &'static Config,
    pcr: Pcr,
    /// Bound after PCI is enumerated.
    smi: Option<smi::Controller>,
    ubox: smm::Uboxes,
    interrupts: acpi::Interrupts,
    #[cfg(not(target_os = "none"))]
    host_baseline: bool,
}

/// Log which step failed and why; the flow only learns that one did.
fn step<E: core::fmt::Debug>(what: &str, result: Result<(), E>) -> Result<(), ServiceError> {
    result.map_err(|error| {
        fstart_log::error!("Lewisburg: {}: {:?}", what, fstart_log::DebugValue(&error));
        ServiceError::HardwareError
    })
}

#[cfg(not(target_os = "none"))]
impl Lewisburg {
    /// Describe a PCH without reading one, for `check-acpi`.
    pub fn set_host_acpi_baseline(&mut self) {
        self.host_baseline = true;
        self.interrupts = acpi::Interrupts::baseline();
    }
}

impl Lewisburg {
    fn function(func: u8) -> EcamDevice {
        EcamDevice::new(0, 0x1f, func)
    }

    /// Do the reset the FSP asked for. What the platform-specific requests
    /// mean on this PCH is not public, and coreboot does not handle them
    /// either, so those halt.
    pub fn fsp_reset(&self, reset: Reset) -> ! {
        if let Reset::Platform(request) = reset {
            fstart_log::error!("Lewisburg: unknown FSP reset request {}", request);
            fstart_log::flush();
            fstart_arch::x86::boot::halt()
        }
        // Left set, CF9 would also reset the management engine.
        if pmc::select_cf9_reset(&Self::function(2), false).is_err() {
            fstart_log::error!("Lewisburg: cannot select a host reset");
            fstart_log::flush();
            fstart_arch::x86::boot::halt()
        }
        fstart_log::flush();
        if reset == Reset::Warm {
            fstart_arch::x86::boot::system_reset(true)
        }
        fstart_arch::x86::boot::full_reset()
    }
}

impl Lewisburg {
    /// Set up the interrupt controllers and legacy blocks an OS expects, after
    /// `pci` got its resources. `uboxes` are the buses of the sockets' Uboxes.
    pub fn initialize(
        &mut self,
        pci: &PciEcam,
        uboxes: impl Iterator<Item = u8>,
    ) -> Result<(), ServiceError> {
        let p2sb = Self::function(1);
        // The FSP hid the bridge; its registers stay writable.
        p2sb.write8(P2SB_HIDE, 0);
        let result = self.interrupt_controllers(&p2sb, pci);
        p2sb.write8(P2SB_HIDE, 1);
        result?;
        self.interrupts = acpi::Interrupts::capture(pci);
        self.ubox = smm::uboxes(uboxes).ok_or_else(|| {
            fstart_log::error!("Lewisburg: not every socket has a Ubox");
            ServiceError::HardwareError
        })?;

        // SAFETY: the BSP owns the PMC's configuration space.
        let lost = unsafe { Self::function(2).register::<u32, pmc::GenPmconB::Register>(0xa4) }
            .is_set(pmc::GenPmconB::RTC_BATTERY_DEAD);
        fstart_driver_rtc::init_clock("Lewisburg", lost);
        // SAFETY: the BSP owns the PCH, and SMIs are not in use yet.
        let smi = unsafe {
            smi::Controller::bind(
                Family::Lewisburg,
                EcamConfig {
                    base: fstart_pci::ecam::base() as u64,
                    buses: 256,
                },
                tco::BASE,
                self.config.after_power_loss,
                0,
            )
        }?;
        self.smi = Some(smi);
        Ok(())
    }

    /// Turn off and hide the devices the board does not use and the FSP has
    /// no option for: after the FSP initialized the silicon, before PCI is
    /// enumerated.
    pub fn hide_unused(&self) -> Result<(), ServiceError> {
        if !self.config.lan {
            step("Ethernet controller", self.disable_lan())?;
        }
        Ok(())
    }

    fn disable_lan(&self) -> Result<(), pcr::Error> {
        let device = Self::function(6);
        if !device.is_present() {
            return Ok(());
        }
        self.pcr
            .register::<Shadow::Register>(pcr::Port::Psf3, LAN_SHADOW)?
            .modify(Shadow::HIDE::SET);
        if device.is_present() {
            return Err(pcr::Error::Readback);
        }
        Ok(())
    }

    /// Turn the audio controller off and hide it, before PCI is enumerated.
    fn disable_audio(&self) -> Result<(), pcr::Error> {
        let device = Self::function(3);
        if !device.is_present() {
            return Ok(());
        }
        // SAFETY: the BSP owns the function and the PMC.
        let (command, power, function, pmc) = unsafe {
            (
                device.register::<u16, PCI_COMMAND_BITS::Register>(4),
                device.register::<u32, AudioPower::Register>(0x54),
                device.register::<u8, AudioFunction::Register>(0x530),
                PmcRegisters::at(pmc::PWRM_BASE),
            )
        };
        command.modify(
            PCI_COMMAND_BITS::IO_SPACE::CLEAR
                + PCI_COMMAND_BITS::MEMORY_SPACE::CLEAR
                + PCI_COMMAND_BITS::BUS_MASTER::CLEAR,
        );
        power.modify(AudioPower::STATE::D3Hot);
        function.write(
            AudioFunction::CONTROLLER_OFF::SET
                + AudioFunction::DSP_OFF::SET
                + AudioFunction::LOCK::SET,
        );
        pmc.non_static_disable
            .modify(pmc::NonStaticDisable::ADSP::SET);
        self.pcr
            .register::<Shadow::Register>(pcr::Port::Psf3, AUDIO_SHADOW)?
            .modify(Shadow::HIDE::SET);
        if device.is_present() {
            return Err(pcr::Error::Readback);
        }
        Ok(())
    }

    fn interrupt_controllers(&self, p2sb: &EcamDevice, pci: &PciEcam) -> Result<(), ServiceError> {
        step("requester IDs", pcr::configure_vtd_originators(p2sb))?;
        // SAFETY: the BSP owns the interrupt controllers, with interrupts off
        // and the other processors not started.
        step("I/O APIC", unsafe {
            irq::initialize_ioapic(&self.pcr, p2sb, ioapic::PCH_ID, ioapic::PCH_PINS.into())
        })?;
        step(
            "PIC routing",
            irq::assign_pic_lines(&self.pcr, pci, INTERRUPTS),
        )?;
        // SAFETY: as above, after the I/O APIC.
        step("PIC", unsafe { lpc::initialize_pic() })?;
        self.pcr
            .register::<DmiControl::Register>(pcr::Port::Dmi, DMI_CONTROL)
            .map_err(|_| ServiceError::HardwareError)?
            .modify(DmiControl::SRLOCK::SET);
        Ok(())
    }

    fn smi_controller(&self) -> &smi::Controller {
        self.smi
            .as_ref()
            .expect("SMM is installed after the PCH is initialized")
    }
}

impl IntelSouthbridgeDriver for Lewisburg {
    type Config = Config;
    type Options = ();
    const ACPI_LPC_NAME: &'static str = "LPCB";
    const KNOBS: &'static [fstart_options::Knob<()>] = &[];

    fn board_options(_config: &Config) {}
    fn options(&self) {}
    fn set_options(&mut self, _options: ()) {}

    fn new_from_config(config: &'static Config) -> Result<Self, ServiceError> {
        // SAFETY: the BSP owns the sideband window, which `pre_console_init`
        // opens before anything uses it.
        let pcr = unsafe { Pcr::at(pcr::DEFAULT_BASE as usize) }
            .map_err(|_| ServiceError::InvalidParam)?;
        Ok(Self {
            config,
            pcr,
            smi: None,
            ubox: smm::Uboxes::default(),
            interrupts: acpi::Interrupts::new(),
            #[cfg(not(target_os = "none"))]
            host_baseline: false,
        })
    }

    fn config(&self) -> &'static Config {
        self.config
    }

    /// The decodes and pads last from the bootblock, and the FSP may have
    /// hidden or locked what sets them.
    fn pre_console_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    fn bootblock_pre_console_init(&mut self) -> Result<(), ServiceError> {
        pcr::enable_p2sb(&Self::function(1), pcr::DEFAULT_BASE)
            .map_err(|_| ServiceError::HardwareError)?;
        let gpio = Gpio {
            pcr: &self.pcr,
            family: Family::Lewisburg,
            program_itss_polarity: false,
        };
        gpio.configure_pads(self.config.pads)
            .map_err(|_| ServiceError::HardwareError)?;
        lpc::configure_decodes(&Self::function(0), &self.pcr, &self.config.decodes)
            .map_err(|_| ServiceError::HardwareError)
    }

    fn early_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    /// The register windows the FSP uses, and the watchdog stopped before
    /// memory training outlasts it.
    fn pre_raminit_init(&mut self) -> Result<(), ServiceError> {
        let spi = Self::function(5);
        // SAFETY: the BSP owns the SPI controller's configuration space.
        let command = unsafe { spi.register::<u16, PCI_COMMAND_BITS::Register>(4) };
        command.modify(PCI_COMMAND_BITS::MEMORY_SPACE::CLEAR + PCI_COMMAND_BITS::BUS_MASTER::CLEAR);
        spi.write32(0x10, early::SPI_BASE as u32);
        command.modify(PCI_COMMAND_BITS::MEMORY_SPACE::SET + PCI_COMMAND_BITS::BUS_MASTER::SET);
        step(
            "PMC decode",
            pmc::enable_decodes_at(&Self::function(2), &self.pcr, dmi::Kind::H, ACPI_BASE),
        )?;
        // SAFETY: the BSP owns the SMBus function and the TCO ports.
        step("TCO timer", unsafe {
            tco::configure(&Self::function(4), &self.pcr, false)
        })
    }

    fn chip_init(&mut self) -> Result<(), ServiceError> {
        if self.config.hda {
            return Ok(());
        }
        step("audio controller", self.disable_audio())
    }

    fn io_blocks(&self) -> [IoBlock; 2] {
        [
            PM_BLOCK,
            IoBlock {
                base: tco::BASE,
                size: 0x20,
            },
        ]
    }

    fn lpc_windows(&self) -> &'static [LpcGenericIoDecode] {
        self.config.decodes.generic_io
    }

    fn fixed_pci_bars(&self) -> PciFixedBars {
        [
            (
                1,
                PciFixedBarType::Memory64,
                u64::from(pcr::DEFAULT_BASE),
                pcr::WINDOW_SIZE as u64,
            ),
            (5, PciFixedBarType::Memory32, early::SPI_BASE as u64, 0x1000),
        ]
        .into_iter()
        .map(|(function, kind, base, size)| (Self::function(function), kind, base, size))
        // The FSP hides the sideband bridge.
        .filter(|(device, ..)| device.is_present())
        .map(|(device, kind, base, size)| PciFixedBar {
            address: device.address(),
            register: 0x10,
            kind,
            base,
            size,
            prefetchable: false,
        })
        .collect()
    }

    /// The FSP reads the SPDs itself.
    fn smbus_mut(&mut self) -> Option<&mut I801SmBus> {
        None
    }

    fn post_dram_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    fn finalize_init(&mut self) -> Result<(), ServiceError> {
        step("TCO lock", tco::lockdown(&Self::function(4), &self.pcr))
    }
}
