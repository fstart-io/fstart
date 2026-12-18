// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Phoenix SoC: which IP versions and constants it is made of, and a
//! board's configuration of it.
use crate::soc::Soc;
use fstart_driver_amd::fch::{
    espi,
    gpio::{Bank, Pad},
    tacoma::{self, reset::AcpiIo, usb},
};

/// AMD Phoenix and Hawk Point (Family 19h Models 70h-7Fh, FP7/FP8, AM5
/// 8000G), one die: [`fstart_driver_amd::ccx::phx`], the DF4 layout of
/// [`fstart_driver_amd::df::v4`], [`fstart_driver_amd::smu::v13_0_4`] and
/// the Tacoma FCH [`fstart_driver_amd::fch::tacoma`]; MPIO instead of
/// DXIO. The constants are from the public openSIL `phoenix_poc` (xUSL)
/// and the GMKtec K11 vendor image (Hawk Point, CPUID 00a70f52).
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
/// instances 0-5 of the K11 and Framework 16 images): a700, a740, a780,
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
}
pub type Die<P> = fstart_driver_amd::df::Die<Phoenix, P>;
/// MSR C001_0058 as the vendor reset image sets it: 256 buses.
pub const ECAM: u64 = 0xe000_0000;
pub const ECAM_BUSES: u16 = 256;
/// The IOHC's SMN base.
pub const IOHC: u32 = 0x13b1_0000;
/// The NBIO: the IOMMU on, the IOAPIC with ID 1 (the FCH's is 0), as
/// openSIL set them on the FW16 unit. Its IOAPIC and the other NBIO BARs
/// go to the root bridge's non-PCI MMIO ([`fstart_driver_amd::nbio::phx::Bars`]).
pub const NBIO: fstart_driver_amd::nbio::phx::Config = fstart_driver_amd::nbio::phx::Config {
    iommu: true,
    ioapic_id: 1,
};

/// A board's Phoenix configuration.
#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub fch: FchConfig,
    /// Free space in the donor's lower flash page.
    pub flash: super::Flash,
    /// What the board wires to each DDI, for the video BIOS amdgpu gets.
    pub ddis: [fstart_driver_amd::gfx::phx::Ddi; fstart_driver_amd::gfx::phx::DDIS],
    /// The version of the SMU's BIOS interface table the image's PMFW
    /// takes: 18 in the Framework 16 4.05 image, 15 in the K11's.
    pub smu_table_version: u32,
    /// The FCH I2C controllers the OS gets, with the devices on them.
    pub i2c: &'static [I2cBus],
    /// Optional ACP 6.3 audio pad mux configuration (`ACP_PIN_CONFIG`).
    pub acp_pin_config: Option<fstart_driver_amd::acp::PinConfig>,
    /// HDA codec verb tables loaded into the internal HD Audio controller (`1022:15e3`).
    pub hda_codecs: &'static [fstart_driver_hda::CodecTable],
}

/// An FCH I2C controller (0-3) and the devices on it, for ACPI.
#[derive(Debug, Clone, Copy)]
pub struct I2cBus {
    pub controller: u8,
    pub speed_hz: u32,
    pub devices: &'static [crate::board::i2c::Device],
}

/// Board outputs held low during MPIO configuration and released before
/// the FCH's PCIe reset lines. Delays are relative to the PERST callout.
#[derive(Debug, Clone, Copy)]
pub struct SlotPower {
    pub pins: &'static [u8],
    pub before_power_ms: u32,
    pub settle_ms: u32,
    pub after_reset_ms: u32,
}

/// The FCH setup: before and right after the console, and the board's
/// FCH devices ([`super::fch`]).
#[derive(Debug, Clone, Copy)]
pub struct FchConfig {
    /// The FCH UART of the console (0-4).
    pub console_uart: u8,
    /// GPIO tables programmed in [`crate::soc::Init::init_fch`], in order.
    pub early_gpios: &'static [&'static [Pad]],
    /// Optional slot power sequencing between MPIO configuration and training.
    pub slot_power: Option<SlotPower>,
    /// The ACPI fixed I/O and SMI command port.
    pub acpi: AcpiIo,
    /// The eSPI link to the board's EC or Super I/O, after the GPIOs.
    pub espi: Option<espi::Config>,
    /// The I2C/I3C controllers powered and routed, bit = AOAC device
    /// ([`tacoma::reset::I2C_I3C`]): I2C0-3 are bits 5-8; the others
    /// off. `None` leaves them as the console setup did (I2C0-3 on).
    pub i2c: Option<u32>,
    pub usb: usb::Policy,
    /// The PCI_INTR routes (C00h/C01h) of the board's FCH interrupts; the
    /// FCH controllers the tables describe are the routed ones
    /// (`fstart_driver_amd::fch::aml::FchAcpi`). Empty leaves the table as
    /// it is.
    pub irq_routes: &'static [fstart_driver_amd::fch::irq::Route],
    /// Persist APOB NV to flash (when changed) and sign off ABL memory-context
    /// restore in CMOS bank 1 `0x0D` at `boot_done` (for images that keep the
    /// vendor APCB).
    pub memory_restore_signoff: bool,
}
