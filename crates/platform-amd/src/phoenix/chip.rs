// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Phoenix SoC: which IP versions and constants it is made of, and a
//! board's configuration of it.
use crate::soc::Soc;
pub use fstart_acpi::fadt::PmProfile;
use fstart_driver_amd::fch::{
    espi,
    gpio::{Bank, Pad},
    tacoma::{self, reset::AcpiIo, usb},
};

/// AMD Phoenix and Hawk Point (Family 19h Models 70h-7Fh, FP7/FP8, AM5
/// 8000G), one die: [`fstart_driver_amd::ccx::phx`], the DF4 layout of
/// [`fstart_driver_amd::df::v4`], [`fstart_driver_amd::smu::v13_0_4`] and
/// the Tacoma FCH [`fstart_driver_amd::fch::tacoma`]; MPIO instead of
/// DXIO.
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
/// The NBIO: the IOMMU on, the IOAPIC with ID 1 (the FCH's is 0). Its
/// IOAPIC and the other NBIO BARs
/// go to the root bridge's non-PCI MMIO ([`fstart_driver_amd::nbio::phx::Bars`]).
pub const NBIO: fstart_driver_amd::nbio::phx::Config = fstart_driver_amd::nbio::phx::Config {
    iommu: true,
    mp2: false,
    ioapic_id: 1,
};

/// The FCH UART a board's console is on: one of the four the tables can
/// describe. The FCH has a fifth, UART4, which
/// `fstart_driver_amd::fch::aml::FchAcpi` does not read back: a console
/// there would have an SPCR, and neither a device nor an IVRS entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleUart {
    Uart0,
    Uart1,
    Uart2,
    Uart3,
}

impl ConsoleUart {
    /// The UART's number in the FCH.
    pub const fn index(self) -> u8 {
        self as u8
    }

    /// Its registers, AOAC device and pads.
    pub(super) const fn uart(self) -> tacoma::Uart {
        tacoma::UARTS[self as usize]
    }
}

/// A board's Phoenix configuration.
#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub fch: FchConfig,
    /// The flash part and the free space in the donor's lower page.
    pub flash: super::Flash,
    /// Where the donor's PSP puts the reset image and the APOB.
    pub placement: super::Placement,
    /// What the machine is to the OS's power management: the FADT's
    /// preferred profile.
    pub pm_profile: PmProfile,
    pub sleep: Sleep,
    /// What the board wires to each DDI, for the video BIOS the OS's driver gets.
    pub ddis: [fstart_driver_amd::gfx::phx::Connector; fstart_driver_amd::gfx::phx::DDIS],
    pub power: fstart_driver_amd::smu::v13_0_4::power::Config,
    pub audio: Audio,
}

/// A board's audio: what it wires to the ACP's pads, and the codecs it
/// has on the HD Audio link. Neither needs the other.
#[derive(Debug, Clone, Copy)]
pub struct Audio {
    pub pads: AudioPads,
    /// The programs of the board's HD Audio codecs: each of them that
    /// answers on the die's HD Audio controller (`1022:15e3`) gets its
    /// program. Empty leaves the controller alone.
    pub codecs: &'static [fstart_driver_hda::VerbStream],
}

/// What a board wires to the ACP's audio pads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioPads {
    /// Nothing the firmware sets up: the pads stay as the PSP left them.
    Unconfigured,
    /// The HD Audio link and the digital microphones.
    HdaDmic,
}

/// How a board sleeps. Every board has S4 and S5; none has S3.
#[derive(Debug, Clone, Copy)]
pub enum Sleep {
    /// The OS suspends to idle and the SoC enters S0i3: the FADT says S0
    /// low-power idle, the tables describe the power engine plug-in
    /// (`\_SB.PEP`) and the root bus depends on it. `standby_hook` is the
    /// board's ACPI method the PEP calls with 1 when the OS enters
    /// Modern Standby and with 0 when it leaves.
    S0Idle { standby_hook: fstart_acpi::AcpiPath },
    /// Nothing below S0 but S4 and S5: no low-power idle in the FADT and
    /// no PEP. For a board whose devices can't all reach the power state
    /// S0i3 needs.
    PowerOff,
}

/// What a board has on one of the FCH's I2C controllers I2C0-3: whether
/// the controller is powered and has its pads, and whether the OS is told
/// of it, come from the one value.
#[derive(Debug, Clone, Copy)]
pub enum I2c {
    /// Nothing: the controller is powered off, as is the I3C controller
    /// on the same pads.
    Off,
    /// A bus the OS is not told of: the controller is powered and has its
    /// pads, and the tables have no device for it.
    Powered,
    /// A bus for the OS: powered, with its pads, and in the tables with
    /// the devices on it. The controller keeps the timing it has.
    Described(crate::board::i2c::SpeedBus),
}

/// The FCH setup: before and right after the console, and the board's
/// FCH devices ([`super::fch`]).
#[derive(Debug, Clone, Copy)]
pub struct FchConfig {
    /// The FCH UART of the console.
    pub console_uart: ConsoleUart,
    /// GPIO tables programmed in [`crate::soc::Init::init_fch`], in order.
    pub early_gpios: &'static [&'static [Pad]],
    /// The ACPI fixed I/O and SMI command port: what the FCH is
    /// programmed with and what the FADT states, the host baseline's too.
    pub acpi: AcpiIo,
    /// The eSPI link to the board's EC or Super I/O, after the GPIOs.
    /// `None` leaves the eSPI controller without power.
    pub espi: Option<espi::Config>,
    /// I2C0-3, each on the pad pair it shares with the I3C controller of
    /// its number. `None` leaves all eight controllers as they are:
    /// nothing powers them and the tables describe none.
    pub i2c: Option<[I2c; tacoma::I2C.len()]>,
    pub usb: usb::Policy,
    /// The PCI_INTR routes (C00h/C01h) of the board's FCH interrupts; the
    /// FCH controllers the tables describe are the routed ones
    /// (`fstart_driver_amd::fch::aml::FchAcpi`). Empty leaves the table as
    /// it is.
    pub irq_routes: &'static [fstart_driver_amd::fch::irq::Route],
}
