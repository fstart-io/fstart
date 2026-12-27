// SPDX-License-Identifier: MIT OR Apache-2.0
//! Alder Lake-P / Raptor Lake-S PCH initialization, permanent SMI handling,
//! and ACPI tables.
//!
//! Alder Lake moves PMC to a 0x10 BAR (`PWRMBASE`), routes ACPI PM I/O
//! through PSF3 (`Port::Psf3`), uses `Port::DmiAdl` (`0x88`) for DMI/GPMR
//! mirrors, and moves `GPE0_STS`/`GPE0_EN` to `PMBASE+0x60`/`0x70`. PCR, LPC
//! and TCO helpers are reused from [`sunrise_point`].

mod acpi;
pub mod smi;

use crate::{
    IntelSouthbridgeDriver,
    southbridge::{IoBlock, lpc::LpcGenericIoDecode, smbus::I801SmBus},
    sunrise_point::{
        early, irq,
        lpc::{self, DecodeConfig},
        pcr::{self, Pcr, Port},
        tco,
    },
};
use fstart_arch::x86::ioapic::IoApic;
use fstart_core::{
    mmio::{BarReg, MmioWindow},
    services::ServiceError,
};
use fstart_fsp::Reset;
use fstart_pci::{PCI_COMMAND_BITS, PciEcam, ecam::EcamDevice};
use tock_registers::{
    interfaces::{ReadWriteable, Readable, Writeable},
    register_bitfields,
};

/// ACPI PM I/O base expected by FSP on Alder Lake-P/S.
pub const ACPI_BASE: u16 = 0x1800;
const PM_BLOCK: IoBlock = IoBlock {
    base: ACPI_BASE,
    size: 0x100,
};
const TCO_BLOCK: IoBlock = IoBlock {
    base: tco::BASE,
    size: 0x20,
};
/// PMC MMIO base (`PWRMBASE`, D31:F2 offset 0x10) and window size (64 KiB).
pub const PWRM_BASE: usize = 0xfe00_0000;
const PWRM_SIZE: u32 = 0x1_0000;
/// SMBus I/O base on Alder Lake / Raptor Lake PCH (00:1f.4).
pub const SMBUS_BASE: u16 = 0xefa0;
/// P2SB/SBREG base on Alder Lake-P (16 MiB hardware window).
pub const PCR_BASE_P: u32 = pcr::DEFAULT_BASE;
/// P2SB/SBREG base on Alder Lake-S / Raptor Lake-S (256 MiB hardware window;
/// all port IDs 0x00..=0xff sit within the first 16 MiB mapped by [`Pcr`]).
pub const PCR_BASE_S: u32 = 0xe000_0000;
/// PCH I/O APIC ID matching FSP-S default (`FspsConfig.PchIoApicId`).
pub const IOAPIC_ID: u8 = 2;
/// Legacy SCI IRQ matching `ACTL.SCI_IRQ_SEL = 0`.
const SCI_IRQ: u8 = 9;

const PSF3_PMC_REG_BASE: u16 = 0x1100;
const PSF3_TO_SHDW_BAR4: u16 = 0x10;
const PSF3_TO_SHDW_PCIEN: u16 = 0x1c;

register_bitfields![u32,
    /// PMC `GEN_PMCON_B`, PWRMBASE + 0x1024 (32-bit).
    pub(crate) GenPmconB [
        RTC_BATTERY_DEAD OFFSET(2) NUMBITS(1) [],
        SMI_LOCK OFFSET(4) NUMBITS(1) [],
    ],
    /// PMC ETR, PWRMBASE + 0x1048 (32-bit).
    PmcEtr [
        CF9_GLB_RST OFFSET(20) NUMBITS(1) [],
    ],
    /// PMC ACTL, PWRMBASE + 0x1bd8 (32-bit).
    PmcActl [
        PWRM_EN OFFSET(8) NUMBITS(1) [],
    ],
    /// PSF3 shadow PCIEN, Port::Psf3 + 0x111c (32-bit).
    PsfPciEn [
        IOEN OFFSET(0) NUMBITS(1) [],
    ],
];

pub(crate) const PMC_GEN_PMCON_B_OFFSET: usize = 0x1024;
pub(crate) const PMC_GEN_PMCON_B: BarReg<u32, GenPmconB::Register> =
    BarReg::new(PMC_GEN_PMCON_B_OFFSET as u32);
const PMC_ETR: BarReg<u32, PmcEtr::Register> = BarReg::new(0x1048);
const PMC_ACTL: BarReg<u32, PmcActl::Register> = BarReg::new(0x1bd8);

#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub decodes: DecodeConfig,
}

/// Alder Lake / Raptor Lake PCH parameterized by its P2SB/SBREG window base
/// ([`PCR_BASE_P`] or [`PCR_BASE_S`]) so mismatched pairings cannot compile.
pub struct AlderLakePch<const PCR_BASE: u32> {
    config: &'static Config,
    pcr: Option<Pcr>,
    pwrm: Option<MmioWindow>,
    smbus: Option<I801SmBus>,
    smi: Option<smi::Controller>,
    #[cfg(not(target_os = "none"))]
    host_baseline: bool,
}

#[cfg(not(target_os = "none"))]
impl<const PCR_BASE: u32> AlderLakePch<PCR_BASE> {
    /// Describe a PCH without reading hardware, for `check-acpi`.
    pub fn set_host_acpi_baseline(&mut self) {
        self.host_baseline = true;
    }
}

impl<const PCR_BASE: u32> AlderLakePch<PCR_BASE> {
    fn function(func: u8) -> EcamDevice {
        EcamDevice::new(0, 0x1f, func)
    }

    fn configure_spi() {
        let spi = Self::function(5);
        // SAFETY: BSP owns Fast SPI controller configuration space (00:1f.5).
        let command = unsafe { spi.register::<u16, PCI_COMMAND_BITS::Register>(4) };
        command.modify(PCI_COMMAND_BITS::MEMORY_SPACE::CLEAR + PCI_COMMAND_BITS::BUS_MASTER::CLEAR);
        spi.write32(0x10, early::SPI_BASE as u32);
        command.modify(PCI_COMMAND_BITS::MEMORY_SPACE::SET + PCI_COMMAND_BITS::BUS_MASTER::SET);
    }

    fn configure_pmc(&mut self) -> Result<(), ServiceError> {
        let pcr = self.pcr.as_ref().ok_or(ServiceError::NotInitialized)?;
        let pmc = Self::function(2);
        let vid = pmc.vendor_id();
        if vid != 0x8086 {
            fstart_log::error!("AlderLakePch: PMC 00:1f.2 VID={:#x}", vid);
            return Err(ServiceError::HardwareError);
        }
        // SAFETY: BSP owns PMC (00:1f.2) PCI command and PWRMBASE (0x10).
        let command = unsafe { pmc.register::<u16, PCI_COMMAND_BITS::Register>(4) };
        command.modify(PCI_COMMAND_BITS::MEMORY_SPACE::CLEAR + PCI_COMMAND_BITS::BUS_MASTER::CLEAR);
        pmc.write32(0x10, PWRM_BASE as u32);
        command.modify(PCI_COMMAND_BITS::MEMORY_SPACE::SET + PCI_COMMAND_BITS::BUS_MASTER::SET);

        // SAFETY: PWRMBASE (0xfe00_0000, 64 KiB) was just programmed and enabled above.
        let pwrm = unsafe { MmioWindow::new(PWRM_BASE, PWRM_SIZE) };
        pwrm.reg(PMC_ACTL).modify(PmcActl::PWRM_EN::SET);
        self.pwrm = Some(pwrm);

        let bar4 = pcr
            .register::<()>(Port::Psf3, PSF3_PMC_REG_BASE + PSF3_TO_SHDW_BAR4)
            .map_err(|_| ServiceError::HardwareError)?;
        if bar4.get() == u32::MAX {
            fstart_log::error!("AlderLakePch: PSF3 PMC BAR4 unavailable");
            return Err(ServiceError::HardwareError);
        }
        let pcien = pcr
            .register::<PsfPciEn::Register>(Port::Psf3, PSF3_PMC_REG_BASE + PSF3_TO_SHDW_PCIEN)
            .map_err(|_| ServiceError::HardwareError)?;
        pcien.modify(PsfPciEn::IOEN::CLEAR);
        bar4.set(u32::from(ACPI_BASE));
        pcien.modify(PsfPciEn::IOEN::SET);
        Ok(())
    }

    /// Initialize I/O APIC, legacy PIC, RTC, and verify SMI control after
    /// FSP-S and PCI enumeration.
    pub fn initialize(&mut self, _pci: &PciEcam) -> Result<(), ServiceError> {
        // SAFETY: FSP-S left the PCH I/O APIC decoded at 0xfec0_0000; BSP runs
        // alone with interrupts disabled.
        let ioapic = unsafe { IoApic::new(irq::IOAPIC_BASE) };
        ioapic.set_id(IOAPIC_ID);
        if ioapic.id() != IOAPIC_ID {
            fstart_log::error!("AlderLakePch: I/O APIC ID readback mismatch");
            return Err(ServiceError::HardwareError);
        }
        ioapic.mask_all();
        // SAFETY: BSP owns legacy 8259 PICs before OS handoff.
        unsafe { lpc::initialize_pic() }.map_err(|_| ServiceError::HardwareError)?;

        let pwrm = self.pwrm.ok_or(ServiceError::NotInitialized)?;
        let lost = pwrm
            .reg(PMC_GEN_PMCON_B)
            .is_set(GenPmconB::RTC_BATTERY_DEAD);
        fstart_driver_rtc::init_clock("AlderLakePch", lost);

        if self.smi.is_none() {
            return Err(ServiceError::NotInitialized);
        }
        Ok(())
    }

    fn smi_controller(&self) -> &smi::Controller {
        self.smi
            .as_ref()
            .expect("SMM is installed after the PCH is initialized")
    }

    /// Perform the reset requested by an FSP call using the already-enabled
    /// `PWRMBASE` window.
    ///
    /// Uses PMC `ETR.CF9_GLB_RST`; CSE-coordinated global reset is deferred
    /// until HECI support lands.
    pub fn reset_for_fsp(reset: Reset) -> ! {
        let (label, global, full) = match reset {
            Reset::Warm => ("warm", false, false),
            Reset::Cold => ("cold", false, true),
            // FSP_STATUS_RESET_REQUIRED_3 is global reset on Alder Lake / Raptor Lake.
            Reset::Platform(3) => ("global", true, true),
            Reset::Platform(request) => {
                fstart_log::error!("AlderLakePch: unknown FSP reset request {}", request);
                fstart_log::flush();
                fstart_arch::x86::boot::halt()
            }
        };
        // SAFETY: bootblock `configure_pmc()` already mapped and enabled PWRMBASE.
        let pwrm = unsafe { MmioWindow::new(PWRM_BASE, PWRM_SIZE) };
        let etr = pwrm.reg(PMC_ETR);
        etr.modify(if global {
            PmcEtr::CF9_GLB_RST::SET
        } else {
            PmcEtr::CF9_GLB_RST::CLEAR
        });
        let readback = etr.get();
        if readback == u32::MAX || PmcEtr::CF9_GLB_RST.is_set(readback) != global {
            fstart_log::error!(
                "AlderLakePch: ETR CF9_GLB_RST mismatch (wanted {}, got {:#x})",
                global,
                readback
            );
            fstart_log::flush();
            fstart_arch::x86::boot::halt()
        }
        fstart_log::info!("FSP requests {} reset", label);
        fstart_log::flush();
        if full {
            fstart_arch::x86::boot::full_reset()
        } else {
            fstart_arch::x86::boot::system_reset(true)
        }
    }

    /// Perform the reset requested by an FSP call.
    pub fn fsp_reset(&self, reset: Reset) -> ! {
        if self.pwrm.is_none() {
            fstart_log::error!("AlderLakePch: fsp_reset called before PWRM init");
            fstart_log::flush();
            fstart_arch::x86::boot::halt()
        }
        Self::reset_for_fsp(reset)
    }
}

impl<const PCR_BASE: u32> IntelSouthbridgeDriver for AlderLakePch<PCR_BASE> {
    type Config = Config;
    type Options = ();
    const ACPI_LPC_NAME: &'static str = "LPCB";
    const KNOBS: &'static [fstart_options::Knob<()>] = &[];

    fn board_options(_config: &Config) {}
    fn options(&self) {}
    fn set_options(&mut self, _options: ()) {}

    fn new_from_config(config: &'static Config) -> Result<Self, ServiceError> {
        Ok(Self {
            config,
            pcr: None,
            pwrm: None,
            smbus: None,
            smi: None,
            #[cfg(not(target_os = "none"))]
            host_baseline: false,
        })
    }

    fn config(&self) -> &'static Config {
        self.config
    }

    fn pre_console_init(&mut self) -> Result<(), ServiceError> {
        if self.pcr.is_none() {
            // SAFETY: bootblock already enabled P2SB at PCR_BASE before ramstage
            // entered (the window remains live even when P2SB is hidden).
            let pcr =
                unsafe { Pcr::at(PCR_BASE as usize) }.map_err(|_| ServiceError::InvalidParam)?;
            self.pcr = Some(pcr);
        }
        if self.smi.is_none() {
            // SAFETY: bootblock `early_init` already decoded ACPI_BASE, tco::BASE,
            // and PWRMBASE; SMIs are not enabled until SMM activation.
            self.smi = Some(unsafe { smi::Controller::bind() }?);
        }
        Ok(())
    }

    fn bootblock_pre_console_init(&mut self) -> Result<(), ServiceError> {
        pcr::enable_p2sb(&Self::function(1), PCR_BASE).map_err(|_| ServiceError::HardwareError)?;
        // SAFETY: P2SB BAR was just enabled at PCR_BASE above.
        let pcr = unsafe { Pcr::at(PCR_BASE as usize) }.map_err(|_| ServiceError::InvalidParam)?;
        lpc::configure_decodes_on(&Self::function(0), &pcr, Port::DmiAdl, &self.config.decodes)
            .map_err(|_| ServiceError::HardwareError)?;
        self.pcr = Some(pcr);
        Ok(())
    }

    fn early_init(&mut self) -> Result<(), ServiceError> {
        Self::configure_spi();
        self.configure_pmc()?;
        let pcr = self.pcr.as_ref().ok_or(ServiceError::NotInitialized)?;
        // SAFETY: BSP owns SMBus (00:1f.4), DMI PCR, and the TCO I/O window.
        unsafe {
            tco::adopt_locked_or_configure_on(
                &Self::function(4),
                pcr,
                Port::DmiAdl,
                false,
                tco::BaseLock::LeaveOpen,
            )
        }
        .map_err(|_| {
            fstart_log::error!("AlderLakePch: TCO setup failed");
            ServiceError::HardwareError
        })?;
        self.smbus = Some(I801SmBus::enable_on_i801(0xfc, SMBUS_BASE));
        Ok(())
    }

    fn io_blocks(&self) -> [IoBlock; 2] {
        [PM_BLOCK, TCO_BLOCK]
    }

    fn lpc_windows(&self) -> &'static [LpcGenericIoDecode] {
        self.config.decodes.generic_io
    }

    fn smbus_mut(&mut self) -> Option<&mut I801SmBus> {
        self.smbus.as_mut()
    }

    fn post_dram_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    fn finalize_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }
}
