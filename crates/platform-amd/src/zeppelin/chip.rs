// SPDX-License-Identifier: MIT OR Apache-2.0
pub use super::init::{FchUp, Up};

use crate::soc::Soc;
use fstart_driver_amd::{
    dxio::Descriptor,
    fch::{early::PowerFailure, gpio::Bank, irq::Route, taishan::Devices},
};
use fstart_driver_i2c::designware::{Speed, Timing};

pub enum Zeppelin {}
impl Soc for Zeppelin {
    const MAX_DIES: usize = 2;
    const SMU: fstart_driver_amd::smu::Mailbox = fstart_driver_amd::smu::v9::MAILBOX;
    /// GPIO bank 0: 145 pins, but the vendor board tables also use 149-152. The
    /// Zeppelin IOMUX assignments aren't known, so pads name their functions
    /// by number.
    const GPIO_BANK: &'static Bank = fstart_driver_amd::fch::taishan::GPIO_BANK;
    const I2C: &'static [usize] = fstart_driver_amd::fch::taishan::I2C;
    fn ioms_fabric_id(die: u8) -> u8 {
        (die << 5) | 4
    }
}
impl fstart_driver_amd::dxio::DxioSoc for Zeppelin {
    const DXIO_SERVICE: u32 = fstart_driver_amd::smu::v9::msg::DXIO;
}
impl fstart_driver_amd::ccx::microcode::Family for Zeppelin {
    /// ZP-A0 is model 0, ZP-B0/B1/B2 are model 1. The vendor ROM's BIOS
    /// directory has a type 0x66 patch per equivalence ID 8000/8010/8011/8012.
    const SIGNATURES: &'static [u32] = &[0x0080_0f00, 0x0080_0f10];
    const MAX_PATCHES: usize = 4;
}
pub const MAX_DIES: usize = Zeppelin::MAX_DIES;
pub type Die<P> = fstart_driver_amd::df::Die<Zeppelin, P>;

#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub subsystem_id: u32,
    pub ccx: CcxConfig,
    pub fch: FchConfig,
    pub dxio: DxioConfig,
}

#[derive(Debug, Clone, Copy)]
pub struct CcxConfig {
    /// SYSCFG.SMEE on every thread, as the vendor firmware sets it: the OS
    /// may use SME (`mem_encrypt=on`) and SEV. Off by default: the PSP's SEV
    /// firmware keeps its state in flash through the SMM handler's P2C SPI
    /// services (PSP_ZP §3.5), which fstart doesn't implement, so Linux's
    /// SEV setup times out (5 s) and disables the PSP driver.
    pub memory_encryption: bool,
}
impl CcxConfig {
    pub const DEFAULT: Self = Self {
        memory_encryption: false,
    };
}
impl Default for CcxConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FchConfig {
    pub power_failure: PowerFailure,
    pub devices: [Devices; MAX_DIES],
    /// PCI interrupt router (`0xc00`/`0xc01`) table.
    pub irq_routes: &'static [Route],
    pub smi_gevents: u32,
    pub spread_spectrum: bool,
}
impl FchConfig {
    pub const DEFAULT: Self = Self {
        power_failure: PowerFailure::Previous,
        devices: [Devices {
            xhci: true,
            sata: true,
        }; MAX_DIES],
        irq_routes: &[],
        smi_gevents: 0,
        spread_spectrum: true,
    };
}
impl Default for FchConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DxioConfig {
    pub descriptors: [&'static [Descriptor]; MAX_DIES],
}

/// Non-PCI MMIO pool of a die, the top 8 MiB of its below-4G DF window: the
/// PSP BAR at +0, the FCH ACPI MMIO of dies >= 1 at +1 MiB, the IOMMU (512
/// KiB) at +2 MiB, the NBIO IOAPIC at +7 MiB.
pub const NONPCI_MMIO_SIZE: u32 = fstart_driver_amd::df::zp::NONPCI_MMIO_SIZE;
pub const NONPCI_PSP: u32 = 0;
pub const NONPCI_IOMMU: u32 = 2 << 20;
pub const NONPCI_IOAPIC: u32 = 7 << 20;

pub const ECAM: u64 = 0xf000_0000;
pub const ECAM_BUSES: u16 = 128;
/// APOB destination (BIOS directory entry `0x61`).
pub const APOB_BASE: u64 = 0x3000_0000;
pub const APOB_SIZE: usize = 0x2_0000;

/// The vendor code doesn't power the I2C controllers up through AOAC or
/// touch the pads. It programs standard speed, these SCL counts (0x285 +
/// 0x357 cycles per bit at 100 kHz: a 150 MHz controller clock) and
/// IC_FS_SPKLEN 7.
pub const I2C_TIMING: Timing = Timing {
    speed: Speed::Standard,
    scl_high: 0x285,
    scl_low: 0x357,
    spike_length: Some(7),
    sda_hold: None,
};

pub use fstart_driver_amd::fch::taishan::acpi_io;
