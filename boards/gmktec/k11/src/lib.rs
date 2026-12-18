// SPDX-License-Identifier: MIT OR Apache-2.0
//! GMKtec K11: a Ryzen 9 8945HS (Hawk Point, FP7) mini PC with an IT8613E
//! Super I/O on eSPI. The board's facts and their evidence are in
//! `docs/amd-phoenix.md`.
//!
//! The flow is the board's: `src/bin/stage.rs`, from the PSP's reset vector
//! through link training ([`pcie`]) to the payload.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
pub mod pcie;
/// The SMM handler, built into the separate SMM image.
#[cfg(feature = "smm")]
pub mod smm;
use fstart_driver_amd::fch::{
    acpimmio::AcpiPorts,
    gpio::{Pad, Pull},
    irq::{self, Route},
    tacoma::{reset::AcpiIo, usb},
};
use fstart_driver_amd::gfx::phx::{Connector, Ddi};
use fstart_driver_uart::ns16550::Ns16550Config;
use fstart_platform_amd::phoenix::{self, Config, FchConfig, mpio::SlotPower};

/// $A10 holds the two slot power outputs low until MPIO's PERST phase.
const SLOT_PADS: [Pad; 2] = [
    Pad::output(78, false).pull(Pull::Down),
    Pad::output(79, false).pull(Pull::Down),
];

/// MPIO-timed slot power release for the K11.
pub const SLOT_POWER: SlotPower = SlotPower {
    pins: &[78, 79],
    before_power_ms: 10,
    // Allow the $A80 power-to-reset interval even without an EC.
    settle_ms: 10,
    after_reset_ms: 100,
};

/// How the K11 wires the Phoenix blocks.
pub static CONFIG: Config = Config {
    // Free lower-page space in the 260514 donor.
    flash: phoenix::Flash::new(0xa4_4000, 0x1_0000, 0x3_0000),
    standby_hook: None,
    fch: FchConfig {
        // FCH UART0 (TX GPIO143, RX GPIO141). The vendor firmware leaves
        // these pads GPIOs; whether they reach test points is unknown.
        console_uart: 0,
        early_gpios: &[&SLOT_PADS],
        // The vendor's PM blocks at 800h (`silicon-pei/opus` §4.1); its
        // SMI command port is a provider token, fstart's is B2h.
        acpi: AcpiIo {
            ports: AcpiPorts {
                event: 0x800,
                control: 0x804,
                timer: 0x808,
                gpe: 0x820,
            },
            cpu_control: 0x810,
            smi_command: fstart_driver_amd::fch::smi::APM_CNT,
        },
        // The IT8613E's windows and link settings aren't recovered yet.
        espi: None,
        // The vendor's I2C mask isn't recovered either.
        i2c: None,
        // The K11's PD controllers interrupt for the USB4 PHYs only
        // (`typec-display/opus` §4); its PHY tuning isn't recovered.
        usb: usb::Policy {
            pd_interrupt: 0x0c,
            ..usb::Policy::DEFAULT
        },
        // UART0 on IRQ 3, as the vendor routes it: its DSDT gives FUR0 and
        // COM1 the PCI_INTR route IUA0, and Linux on the vendor firmware
        // has `ttyS0 I/O:0x3f8 (irq = 3)`.
        irq_routes: &[Route {
            source: irq::UART0,
            pic: 3,
            apic: 3,
        }],
        memory_restore_signoff: true,
    },
    // The vendor's DDI list for model row 0 (AmdCpmDisplayFeaturePeim):
    // DP, HDMI, two USB-C DP ports, DDI4 unused.
    ddis: [
        Ddi::indexed(Connector::Dp, 0),
        Ddi::indexed(Connector::Hdmi, 1),
        Ddi::indexed(Connector::DpTypeC, 2),
        Ddi::indexed(Connector::DpTypeC, 3),
        Ddi::indexed(Connector::Unused, 4),
    ],
    // The image's PMFW (silicon-pei: the vendor template is version 15).
    power: fstart_driver_amd::smu::v13_0_4::power::Config::new(15),
    i2c: &[],
    acp_pin_config: None,
    hda_codecs: &[],
};

/// The console on FCH UART 0. A constant: a UART the FCH doesn't have
/// fails the build.
pub const CONSOLE: Ns16550Config = phoenix::console(CONFIG.fch.console_uart);

/// The board's SMBIOS identity.
pub const SMBIOS: fstart_platform_amd::acpi::SmbiosIdentity<'static> =
    fstart_platform_amd::acpi::SmbiosIdentity::new("GMKtec", "NucBox K11");

pub struct Board;
impl fstart_platform_amd::board::Board for Board {
    const NAME: &'static str = "GMKtec K11";
    const SOCS: &'static [fstart_platform_amd::board::SocId] =
        &[fstart_platform_amd::board::SocId::Phoenix];
    /// Eight cores of two threads (Hawk Point's one CCX).
    const MAX_CPUS: u16 = 16;
    const PHOENIX: Option<&'static Config> = Some(&CONFIG);

    /// The host baseline needs the same PEP that PCI0._DEP references on hardware.
    fn acpi_soc_sb_aml(
        _soc: fstart_platform_amd::board::SocId,
    ) -> Result<alloc::vec::Vec<u8>, alloc::string::String> {
        use fstart_driver_amd::fch::aml::{FchAcpi, Uart};
        let fch = FchAcpi {
            uarts: [Uart {
                index: CONFIG.fch.console_uart,
                irq: 3,
            }]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        phoenix::acpi::baseline_aml(&fch, &CONFIG, phoenix::acpi::ACPI.bridges, &pcie::PORTS)
            .map_err(|e| alloc::format!("K11 SoC AML: {e:?}"))
    }

    /// No board devices in the tables yet: the SoC's.
    fn acpi_board() -> fstart_platform_amd::acpi::Board {
        fstart_platform_amd::acpi::Board::default()
    }
}
