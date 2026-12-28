// SPDX-License-Identifier: MIT OR Apache-2.0
//! Alder Lake-P / Raptor Lake-S / Alder Lake-N PCH initialization, permanent
//! SMI handling, and ACPI tables.
//!
//! Alder Lake moves PMC to a 0x10 BAR (`PWRMBASE`), routes ACPI PM I/O
//! through PSF3 (`Port::Psf3`), uses a dedicated [`Port`] enum (`Dmi = 0x88`)
//! whose PIDs do not collide with Sunrise Point (`0xad` is `Isclk`, not
//! `Gpio2`), and moves `GPE0_STS`/`GPE0_EN` to `PMBASE+0x60`/`0x70`.

mod acpi;
pub mod smi;

use crate::{
    IntelSouthbridgeDriver,
    southbridge::{IoBlock, lpc::LpcGenericIoDecode, smbus::I801SmBus},
    sunrise_point::{
        early, irq,
        lpc::{self, DecodeConfig},
        pcr::{self, Pcr, PortId},
        spi, tco,
    },
};
use fstart_acpi::fadt::PmProfile;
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

/// Alder Lake / Raptor Lake PCH sideband port IDs (`soc/pcr_ids.h`).
/// Kept separate from `sunrise_point::pcr::Port` because IDs such as `0xad`
/// (`Isclk` vs `Gpio2`) and `0xa1` (`Emmc` vs `CamChc`) overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Port {
    Espi = 0x72,
    Cnvi = 0x73,
    Dmi = 0x88,
    Psth = 0x89,
    Csme0 = 0x90,
    Emmc = 0xa1,
    Isclk = 0xad,
    Psf1 = 0xba,
    Psf2 = 0xbb,
    Psf3 = 0xbc,
    Psf4 = 0xbd,
    Iom = 0xc1,
    Rtc = 0xc3,
    Itss = 0xc4,
    SerialIo = 0xcb,
}

impl From<Port> for u8 {
    fn from(port: Port) -> Self {
        port as Self
    }
}

impl PortId for Port {}

/// Per-PCH SKU hardware descriptor (replaces overloading `PCR_BASE` as a SKU
/// discriminant).
pub trait PchVariant {
    const PCR_BASE: u32;
    const PCR_SIZE: usize;
    const PSF3_PMC_REG_BASE: u16;
    const PM_PROFILE: PmProfile;
}

/// Alder Lake-P / Raptor Lake-P mobile PCH (16 MiB SBREG at `0xfd00_0000`).
pub enum PchP {}
impl PchVariant for PchP {
    const PCR_BASE: u32 = pcr::DEFAULT_BASE;
    const PCR_SIZE: usize = pcr::WINDOW_SIZE;
    const PSF3_PMC_REG_BASE: u16 = 0x1100;
    const PM_PROFILE: PmProfile = PmProfile::Mobile;
}

/// Alder Lake-S / Raptor Lake-S desktop PCH (256 MiB SBREG at `0xe000_0000`).
pub enum PchS {}
impl PchVariant for PchS {
    const PCR_BASE: u32 = 0xe000_0000;
    const PCR_SIZE: usize = 0x1000_0000;
    const PSF3_PMC_REG_BASE: u16 = 0x1100;
    const PM_PROFILE: PmProfile = PmProfile::Desktop;
}

/// Alder Lake-N mobile PCH (16 MiB SBREG at `0xfd00_0000`, PSF3 PMC at `0x1080`).
pub enum PchN {}
impl PchVariant for PchN {
    const PCR_BASE: u32 = pcr::DEFAULT_BASE;
    const PCR_SIZE: usize = pcr::WINDOW_SIZE;
    const PSF3_PMC_REG_BASE: u16 = 0x1080;
    const PM_PROFILE: PmProfile = PmProfile::Mobile;
}

/// ACPI PM I/O base expected by FSP on Alder Lake-P/S/N.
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
/// PCI devfn for SMBus (00:1f.4).
const SMBUS_DEVFN: u8 = (0x1f << 3) | 4;
/// PCH I/O APIC ID matching FSP-S default (`FspsConfig.PchIoApicId`).
pub const IOAPIC_ID: u8 = 2;
/// Legacy SCI IRQ matching `ACTL.SCI_IRQ_SEL = 0`.
const SCI_IRQ: u8 = 9;
/// FSP `FSP_STATUS_RESET_REQUIRED_3`: global reset on Alder Lake / Raptor Lake.
const FSP_RESET_GLOBAL: u8 = 3;

const PCI_BAR0_OFFSET: u16 = 0x10;
const PSF3_TO_SHDW_BAR4: u16 = 0x10;
const PSF3_TO_SHDW_PCIEN: u16 = 0x1c;
const P2SB_EPMASK0_OFFSET: u16 = 0x220;
const P2SB_EPMASK5_DISABLE_PSF: u32 = 0x3c00_0000;
const P2SB_EPMASK7_DISABLE_BCAST: u32 = 0xc000_0000;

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
    /// PSF3 shadow PCIEN, Port::Psf3 + offset + 0x1c (32-bit).
    PsfPciEn [
        IOEN OFFSET(0) NUMBITS(1) [],
    ],
];
register_bitfields![u8,
    /// P2SB Endpoint Mask Lock, 00:1f.1 offset 0xe2 (8-bit).
    P2sbMaskLock [
        LOCK OFFSET(1) NUMBITS(1) [],
    ],
    /// P2SB Hide, 00:1f.1 offset 0xe1 (8-bit).
    P2sbVisibility [
        HIDE OFFSET(0) NUMBITS(1) [],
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

/// Alder Lake / Raptor Lake PCH parameterized by its [`PchVariant`] descriptor
/// so P/S/N sideband windows, PMC offsets, and ACPI profiles stay paired.
pub struct AlderLakePch<V: PchVariant> {
    config: &'static Config,
    pcr: Option<Pcr>,
    pwrm: Option<MmioWindow>,
    smbus: Option<I801SmBus>,
    smi: Option<smi::Controller>,
    _variant: core::marker::PhantomData<V>,
    #[cfg(not(target_os = "none"))]
    host_baseline: bool,
}

#[cfg(not(target_os = "none"))]
impl<V: PchVariant> AlderLakePch<V> {
    /// Describe a PCH without reading hardware, for `check-acpi`.
    pub fn set_host_acpi_baseline(&mut self) {
        self.host_baseline = true;
    }
}

impl<V: PchVariant> AlderLakePch<V> {
    fn function(func: u8) -> EcamDevice {
        EcamDevice::new(0, 0x1f, func)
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
        // SAFETY: caller owns PMC BAR0 (offset 0x10, 32-bit).
        unsafe { pmc.register::<u32, ()>(PCI_BAR0_OFFSET) }.set(PWRM_BASE as u32);
        command.modify(PCI_COMMAND_BITS::MEMORY_SPACE::SET + PCI_COMMAND_BITS::BUS_MASTER::SET);

        // SAFETY: PWRMBASE (0xfe00_0000, 64 KiB) was just programmed and enabled above.
        let pwrm = unsafe { MmioWindow::new(PWRM_BASE, PWRM_SIZE) };
        pwrm.reg(PMC_ACTL).modify(PmcActl::PWRM_EN::SET);
        self.pwrm = Some(pwrm);

        let bar4 = pcr
            .register::<()>(Port::Psf3, V::PSF3_PMC_REG_BASE + PSF3_TO_SHDW_BAR4)
            .map_err(|_| ServiceError::HardwareError)?;
        if bar4.get() == u32::MAX {
            fstart_log::error!("AlderLakePch: PSF3 PMC BAR4 unavailable");
            return Err(ServiceError::HardwareError);
        }
        let pcien = pcr
            .register::<PsfPciEn::Register>(Port::Psf3, V::PSF3_PMC_REG_BASE + PSF3_TO_SHDW_PCIEN)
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

    /// Lock down P2SB sideband endpoint access and hide P2SB (`00:1f.1`).
    fn lock_and_hide_p2sb() -> Result<(), ServiceError> {
        let p2sb = Self::function(1);
        if p2sb.vendor_id() != 0x8086 {
            return Ok(());
        }
        // SAFETY: BSP owns P2SB (00:1f.1) endpoint mask registers before handoff.
        let mask5 = unsafe { p2sb.register::<u32, ()>(P2SB_EPMASK0_OFFSET + 5 * 4) };
        let mask7 = unsafe { p2sb.register::<u32, ()>(P2SB_EPMASK0_OFFSET + 7 * 4) };
        mask5.set(mask5.get() | P2SB_EPMASK5_DISABLE_PSF);
        mask7.set(mask7.get() | P2SB_EPMASK7_DISABLE_BCAST);
        if (mask5.get() & P2SB_EPMASK5_DISABLE_PSF) != P2SB_EPMASK5_DISABLE_PSF
            || (mask7.get() & P2SB_EPMASK7_DISABLE_BCAST) != P2SB_EPMASK7_DISABLE_BCAST
        {
            fstart_log::error!("AlderLakePch: P2SB EPMASK readback mismatch");
            return Err(ServiceError::HardwareError);
        }
        let mask_lock = unsafe { p2sb.register::<u8, P2sbMaskLock::Register>(0xe2) };
        mask_lock.modify(P2sbMaskLock::LOCK::SET);
        if !mask_lock.is_set(P2sbMaskLock::LOCK) {
            fstart_log::error!("AlderLakePch: P2SB MASKLOCK did not latch");
            return Err(ServiceError::HardwareError);
        }
        unsafe { p2sb.register::<u8, P2sbVisibility::Register>(0xe1) }
            .modify(P2sbVisibility::HIDE::SET);
        if p2sb.vendor_id() != 0xffff {
            fstart_log::error!("AlderLakePch: P2SB did not hide");
            return Err(ServiceError::HardwareError);
        }
        Ok(())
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
            Reset::Platform(FSP_RESET_GLOBAL) => ("global", true, true),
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

impl<V: PchVariant> IntelSouthbridgeDriver for AlderLakePch<V> {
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
            _variant: core::marker::PhantomData,
            #[cfg(not(target_os = "none"))]
            host_baseline: false,
        })
    }

    fn config(&self) -> &'static Config {
        self.config
    }

    fn pre_console_init(&mut self) -> Result<(), ServiceError> {
        if self.pcr.is_none() {
            // SAFETY: bootblock already enabled P2SB at V::PCR_BASE before ramstage
            // entered (the window remains live even when P2SB is hidden).
            let pcr =
                unsafe { Pcr::at(V::PCR_BASE as usize) }.map_err(|_| ServiceError::InvalidParam)?;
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
        pcr::enable_p2sb(&Self::function(1), V::PCR_BASE)
            .map_err(|_| ServiceError::HardwareError)?;
        // SAFETY: P2SB BAR was just enabled at V::PCR_BASE above.
        let pcr =
            unsafe { Pcr::at(V::PCR_BASE as usize) }.map_err(|_| ServiceError::InvalidParam)?;
        lpc::configure_decodes_on(&Self::function(0), &pcr, Port::Dmi, &self.config.decodes)
            .map_err(|_| ServiceError::HardwareError)?;
        self.pcr = Some(pcr);
        Ok(())
    }

    fn early_init(&mut self) -> Result<(), ServiceError> {
        // SAFETY: BSP owns Fast SPI controller configuration space (00:1f.5).
        unsafe { spi::configure_spi_bar(&Self::function(5), early::SPI_BASE as u32) };
        self.configure_pmc()?;
        let pcr = self.pcr.as_ref().ok_or(ServiceError::NotInitialized)?;
        // SAFETY: BSP owns SMBus (00:1f.4), DMI PCR, and the TCO I/O window.
        unsafe {
            tco::adopt_locked_or_configure_on(
                &Self::function(4),
                pcr,
                Port::Dmi,
                false,
                tco::BaseLock::Lock,
            )
        }
        .map_err(|_| {
            fstart_log::error!("AlderLakePch: TCO setup failed");
            ServiceError::HardwareError
        })?;
        self.smbus = Some(I801SmBus::enable_on_i801(SMBUS_DEVFN, SMBUS_BASE));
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
        let pcr = self.pcr.as_ref().ok_or(ServiceError::NotInitialized)?;
        tco::lockdown_on(&Self::function(4), pcr, Port::Dmi).map_err(|_| {
            fstart_log::error!("AlderLakePch: TCO lockdown failed");
            ServiceError::HardwareError
        })?;
        Self::lock_and_hide_p2sb()
    }
}
