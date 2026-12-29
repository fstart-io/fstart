// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::soc::Soc;
pub use fstart_acpi::fadt::PmProfile;
use fstart_driver_amd::fch::{
    espi,
    gpio::{Bank, Pad},
    tacoma::{self, reset::AcpiIo, usb},
};

pub enum Phoenix {}
impl Soc for Phoenix {
    const MAX_DIES: usize = 1;
    const SMU: fstart_driver_amd::smu::Mailbox = fstart_driver_amd::smu::v13_0_4::MAILBOX;
    const GPIO_BANK: &'static Bank = tacoma::GPIO_BANK;
    const I2C: &'static [usize] = tacoma::I2C;
    /// IOMS0.
    fn ioms_fabric_id(_: u8) -> u8 {
        0x13
    }
}
/// The equivalence IDs of the vendor patches (BIOS directory type 0x66,
/// instances 0-5 of a vendor image): a700, a740, a780,
/// a741, a752 and a7c0. The directory wraps each (a 256-byte header and
/// signature around the patch); the FFS carries the patch
/// ([`fstart_amdfw_format::microcode::unwrap_signed`]).
impl fstart_driver_amd::ccx::microcode::Family for Phoenix {
    const SIGNATURES: &'static [u32] = &[
        0x00a7_0f00,
        0x00a7_0f40,
        0x00a7_0f50,
        0x00a7_0f80,
        0x00a7_0fc0,
    ];
    const MAX_PATCHES: usize = 6;
    /// Every CPU leaves the patch's address in `PATCH_ADDR_S3`, as the SP3
    /// SoCs' vendor sequence does, for a reload after a sleep state.
    fn load() -> fstart_driver_amd::ccx::microcode::Load {
        fstart_driver_amd::ccx::microcode::Load {
            record_for_s3: true,
            ..Default::default()
        }
    }
}
/// MSR C001_0058 as the vendor reset image sets it: 256 buses.
pub const ECAM: u64 = 0xe000_0000;
pub const ECAM_BUSES: u16 = 256;
pub const NBIO: fstart_driver_amd::nbio::phx::Config = fstart_driver_amd::nbio::phx::Config {
    iommu: true,
    mp2: false,
    ioapic_id: 1,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleUart {
    Uart0,
    Uart1,
    Uart2,
    Uart3,
}

impl ConsoleUart {
    pub const fn index(self) -> u8 {
        self as u8
    }

    pub(super) const fn uart(self) -> tacoma::Uart {
        tacoma::UARTS[self as usize]
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub fch: FchConfig,
    pub flash: super::Flash,
    pub placement: super::Placement,
    pub pm_profile: PmProfile,
    pub sleep: Sleep,
    pub ddis: [fstart_driver_amd::gfx::phx::Connector; fstart_driver_amd::gfx::phx::DDIS],
    pub power: fstart_driver_amd::smu::v13_0_4::power::Config,
    pub audio: Audio,
}

#[derive(Debug, Clone, Copy)]
pub struct Audio {
    pub pads: AudioPads,
    pub codecs: &'static [fstart_driver_hda::VerbStream],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioPads {
    Unconfigured,
    HdaDmic,
}

#[derive(Debug, Clone, Copy)]
pub enum Sleep {
    S0Idle { standby_hook: fstart_acpi::AcpiPath },
    PowerOff,
}

#[derive(Debug, Clone, Copy)]
pub enum I2c {
    Off,
    Powered,
    Described(crate::board::i2c::SpeedBus),
}

#[derive(Debug, Clone, Copy)]
pub struct FchConfig {
    pub console_uart: ConsoleUart,
    pub early_gpios: &'static [&'static [Pad]],
    pub acpi: AcpiIo,
    pub espi: Option<espi::Config>,
    pub i2c: Option<[I2c; tacoma::I2C.len()]>,
    pub usb: usb::Policy,
    /// PCI_INTR routes (`C00h`/`C01h`).
    pub irq_routes: &'static [fstart_driver_amd::fch::irq::Route],
}
