//! The single-FCH Huashan client version. The driver owns the phase order;
//! the caller supplies board policy and the discovered revision.

mod env;
mod late;
mod reset;
pub mod sata;
mod tables;
pub mod usb;

pub use env::{AcpiPolicy as EnvAcpiPolicy, ClockPolicy, HpetPolicy, ShadowSram};
pub use late::AcpiPolicy as LateAcpiPolicy;
pub use reset::{AcpiPolicy as ResetAcpiPolicy, Clock, EspiPower, LpcPolicy, LpcPorts, SpiPolicy};

use crate::cpu::Revision;
use crate::fch::{FchHw, acpimmio, alink};
use crate::smu::{Error as SmuError, SmuMessages};

/// Die-selected behavior of this FCH. Only supported client revisions can
/// construct it; the board does not select a clock program or erratum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Die {
    has_aoac_shadow: bool,
    xhci_a0_workaround: bool,
    report_sata_shutdown: bool,
}

impl TryFrom<Revision> for Die {
    type Error = Revision;

    fn try_from(revision: Revision) -> Result<Self, Self::Error> {
        match revision {
            Revision::MtsA0 | Revision::MtsB0 => Ok(Self {
                has_aoac_shadow: false,
                xhci_a0_workaround: revision == Revision::MtsA0,
                report_sata_shutdown: false,
            }),
            Revision::VmrA0 | Revision::VmrB0 | Revision::VmrB2 => Ok(Self {
                has_aoac_shadow: true,
                xhci_a0_workaround: false,
                report_sata_shutdown: true,
            }),
            other => Err(other),
        }
    }
}

/// Board configuration for the four client FCH phases.
#[derive(Debug, Clone, Copy)]
pub struct Policy<'a> {
    /// `Some` writes this eMMC drive byte and selects non-eMMC pad muxes;
    /// `None` leaves those settings in place for eMMC.
    pub emmc_off_drive: Option<u8>,
    pub spi: SpiPolicy,
    pub reset_acpi: ResetAcpiPolicy,
    pub lpc: LpcPolicy,
    pub espi: EspiPower,
    pub sata: sata::Policy,
    /// Route SATA activity to the activity LED via the V11 SMU.
    pub sata_activity_led: bool,
    /// `None` hides the xHCI function.
    pub usb: Option<usb::Policy>,
    pub clocks: ClockPolicy,
    pub env_acpi: EnvAcpiPolicy<'a>,
    /// Packed `device:vendor` SMBus subsystem ID; zero retains its hardware setting.
    pub smbus_subsystem_id: u32,
    /// Packed `device:vendor` subsystem ID shared by LPC and xHCI; zero retains
    /// their hardware settings. SATA has its own subsystem ID in `sata`.
    pub lpc_xhci_subsystem_id: u32,
    pub alink: alink::AbPolicy,
    pub late_acpi: LateAcpiPolicy<'a>,
}

/// How the vendor enters the USB resume status check. Normal boot uses the
/// live ACPI sleep type; a capsule update also samples xHCI resume status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    Normal,
    CapsuleUpdate,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ResetError {
    Smu(SmuError),
    Espi(acpimmio::Error),
}

/// The reset tasks before the SMU is available (af4f, af41, af43, af40).
pub fn before_console(hw: &impl FchHw, policy: &Policy<'_>) {
    reset::prelim(hw, policy.emmc_off_drive);
    crate::fch::tasks::reset::ab_bar(hw);
    reset::spi(hw, &policy.spi);
    reset::hw_acpi(hw, &policy.reset_acpi);
}

impl Die {
    /// SATA, LPC, eSPI and USB reset tasks, in vendor order (af47–af48).
    pub fn reset(
        self,
        hw: &impl FchHw,
        smu: &(impl SmuMessages + ?Sized),
        policy: &Policy<'_>,
        wake: Wake,
    ) -> Result<(), ResetError> {
        sata::reset(hw, smu, &policy.sata, policy.sata_activity_led).map_err(ResetError::Smu)?;
        reset::lpc(hw, policy.lpc);
        reset::espi(hw, policy.espi).map_err(ResetError::Espi)?;
        usb::reset(hw, smu, self, policy.usb.as_ref(), wake).map_err(ResetError::Smu)
    }

    /// DXE environment tasks. Returns the SATA controllers for late init.
    pub fn environment(
        self,
        hw: &impl FchHw,
        smu: &(impl SmuMessages + ?Sized),
        policy: &Policy<'_>,
    ) -> Result<sata::Active, sata::Error> {
        env::hw_acpi_pre(hw, self, policy.clocks);
        env::hw_acpi(hw, &policy.env_acpi, policy.smbus_subsystem_id);
        env::lpc_sd(hw, policy.lpc_xhci_subsystem_id);
        let active = sata::environment(hw, smu, self, &policy.sata)?;
        alink::Program::HUASHAN.primary(hw, &policy.alink);
        Ok(active)
    }
}

/// ReadyToBoot SATA and ACPI tasks. Returns false if a SATA port did not
/// quiesce in time; that port stays powered.
pub fn late(hw: &impl FchHw, active: &sata::Active, policy: &Policy<'_>) -> bool {
    let ok = sata::late(hw, active);
    late::hw_acpi(hw, &policy.late_acpi);
    ok
}

#[cfg(test)]
mod cold_boot_tests;
