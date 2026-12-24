// SPDX-License-Identifier: MIT OR Apache-2.0
//! GMKtec K11: a Ryzen 9 8945HS (Hawk Point, FP7) mini PC with an IT8613E
//! Super I/O on eSPI. See `docs/amd-phoenix.md`.
//!
//! The flow is the board's: `src/bin/stage.rs`, from the PSP's reset vector
//! through link training ([`pcie`]) to the payload.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
mod audio;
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
use fstart_driver_amd::gfx::phx::Connector;
use fstart_driver_amd::smu::v13_0_4::power;
use fstart_driver_uart::ns16550::Ns16550Config;
use fstart_platform_amd::layout::Region;
use fstart_platform_amd::phoenix::{self, Audio, Config, FchConfig, PmProfile, Sleep};

/// The two slot power outputs, held low until MPIO's PERST phase.
const SLOT_PADS: [Pad; 2] = [
    Pad::output(78, false).pull(Pull::Down),
    Pad::output(79, false).pull(Pull::Down),
];

/// How the K11 wires the Phoenix blocks.
pub static CONFIG: Config = Config {
    // A 32 MiB part; free lower-page space in the donor.
    flash: phoenix::Flash::new(0x200_0000, 0xa4_4000, 0x1_0000, 0x3_0000),
    // The donor's BIOS directory: the reset image (entry 62h) is 0x580020
    // bytes ending at 160 MiB, the APOB (entry 61h) is at 162 MiB.
    placement: phoenix::Placement::new(Region::new(0x09a7_ffe0, 0x58_0020), 0x0a20_0000),
    // A mini PC on mains power, without a battery or a lid.
    pm_profile: PmProfile::Desktop,
    // S0i3 needs every link in L1.2 or off with its reference clock
    // stopped. The slots' clock request lines aren't known ([`pcie`]), so
    // no link has L1 substates and no clock is ever gated: the board
    // doesn't offer a state it can't enter.
    sleep: Sleep::PowerOff,
    fch: FchConfig {
        // FCH UART0 (TX GPIO143, RX GPIO141). The vendor firmware leaves
        // these pads GPIOs; whether they reach test points is unknown.
        console_uart: phoenix::ConsoleUart::Uart0,
        early_gpios: &[&SLOT_PADS],
        // The vendor's PM blocks at 800h; its SMI command port is a
        // provider token, fstart's is B2h.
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
        // The K11's PD controllers interrupt for the USB4 ports only; its
        // PHY tuning isn't recovered.
        usb: usb::Policy {
            usb4: [Some(usb::Usb4 {
                pd_interrupt: true,
                ..usb::Usb4::DEFAULT
            }); 2],
            ..usb::Policy::DEFAULT
        },
        // UART0 on IRQ 3, as the vendor firmware routes it: an OS on it
        // finds the port at I/O 3F8h on IRQ 3.
        irq_routes: &[Route {
            source: irq::UART0,
            pic: 3,
            apic: 3,
        }],
    },
    // The display outputs as the vendor firmware has them: DP, HDMI, two
    // USB-C DP ports, DDI4 unused.
    ddis: [
        Connector::Dp,
        Connector::Hdmi,
        Connector::DpTypeC,
        Connector::DpTypeC,
        Connector::Unused,
    ],
    // The image's PMFW takes version 15 of the table, as the vendor's
    // template has it.
    power: power::Config {
        fallback_version: 15,
        limits: None,
        slow_time_constant_s: None,
        thermal_limit_c: None,
        vrm: None,
        telemetry: None,
        tracking: None,
        aa_mode: false,
        sci_gpe: 0x1b,
        gpio: power::Gpios::new(&[]),
    },
    audio: Audio {
        pads: phoenix::AudioPads::HdaDmic,
        codecs: &audio::CODECS,
    },
};

/// The console on FCH UART 0.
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
    /// `amd_pstate` as with the vendor's firmware.
    const NATIVE_CPPC: bool = true;

    /// The SoC's devices as the stage describes them, with the console
    /// UART running.
    fn acpi_soc_sb_aml(
        _soc: fstart_platform_amd::board::SocId,
    ) -> Result<alloc::vec::Vec<u8>, alloc::string::String> {
        use fstart_driver_amd::fch::aml::{FchAcpi, Uart};
        let fch = FchAcpi {
            uarts: [Uart {
                index: CONFIG.fch.console_uart.index(),
                irq: 3,
            }]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let bridges = phoenix::acpi::baseline_bridges(&CONFIG, &pcie::PORTS, &pcie::FITTED);
        phoenix::acpi::baseline_aml(&fch, &CONFIG, &bridges, &pcie::PORTS)
            .map_err(|e| alloc::format!("K11 SoC AML: {e:?}"))
    }

    fn acpi_bridges(
        _soc: fstart_platform_amd::board::SocId,
    ) -> Option<alloc::vec::Vec<fstart_platform_amd::acpi::prt::Bridge>> {
        Some(phoenix::acpi::baseline_bridges(
            &CONFIG,
            &pcie::PORTS,
            &pcie::FITTED,
        ))
    }

    /// No board devices in the tables yet: the SoC's.
    fn acpi_board() -> fstart_platform_amd::acpi::Board {
        fstart_platform_amd::acpi::Board::default()
    }
}
