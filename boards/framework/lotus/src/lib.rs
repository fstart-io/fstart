// SPDX-License-Identifier: MIT OR Apache-2.0
//! Framework Laptop 16 with an AMD Ryzen 7040 (Phoenix, FP7r2): the
//! "lotus" mainboard. The EC (Framework's Zephyr EC) sits on eSPI and owns
//! the USB-C PD controllers; the console is FCH UART0 (GPIO143/141).
//!
//! The flow is the board's: `src/bin/stage.rs`, from the PSP's reset vector
//! through link training ([`pcie`]) to the payload.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
pub mod acpi;
#[cfg(test)]
mod acpi_tests;
pub mod audio;
pub mod bay;
pub mod ec;
mod fch;
pub mod gpio;
pub mod pcie;
/// The SMM handler, built into the separate SMM image.
#[cfg(feature = "smm")]
pub mod smm;
mod stt;
use acpi::{I2C, SCI_PADS};
use fstart_acpi::AcpiPath;
use fstart_driver_amd::fch::irq::{self, Route};
use fstart_driver_amd::gfx::phx::Connector;
use fstart_driver_amd::smu::v13_0_4::power;
use fstart_driver_uart::ns16550::Ns16550Config;
use fstart_platform_amd::layout::Region;
use fstart_platform_amd::phoenix::{self, Audio, Config, FchConfig, PmProfile, Sleep};

const fn route(source: u8, line: u8) -> Route {
    Route {
        source,
        pic: irq::NC,
        apic: line,
    }
}

/// How the lotus wires the Phoenix blocks.
pub static CONFIG: Config = Config {
    // A 32 MiB part; free lower-page space in the donor: 64 KiB FFS,
    // 192 KiB variables.
    flash: phoenix::Flash::new(0x200_0000, 0xa4_4000, 0x1_0000, 0x3_0000),
    // Where the PSP is known to start a stage with the donor's firmware:
    // the reset image (BIOS directory entry 62h) is 0x580020 bytes ending
    // at 160 MiB, the APOB (entry 61h) is at 162 MiB.
    placement: phoenix::Placement::new(Region::new(0x09a7_ffe0, 0x58_0020), 0x0a20_0000),
    pm_profile: PmProfile::Mobile,
    // Modern Standby: the EC is told through `\_SB.MS0X` ([`acpi::EC`]).
    sleep: Sleep::S0Idle {
        standby_hook: AcpiPath::SB.child("MS0X"),
    },
    fch: FchConfig {
        console_uart: phoenix::ConsoleUart::Uart0,
        early_gpios: &[&gpio::GPIOS, &SCI_PADS],
        acpi: fch::ACPI,
        espi: Some(fch::ESPI),
        i2c: Some(I2C),
        usb: fch::USB,
        // The PIC inputs are disconnected. The APIC
        // routes match the DSDT's I2CA..D, GPIO and FUR0 resources.
        irq_routes: &[
            route(irq::I2C0, 10),
            route(irq::I2C1, 11),
            route(irq::I2C2, 4),
            route(irq::I2C3, 6),
            route(irq::GPIO, 7),
            route(irq::UART0, 3),
        ],
    },
    // The display outputs as the vendor firmware has them: the panel (via
    // the eDP mux), the expansion bay's DP and the three USB-C DP ports.
    ddis: [
        Connector::Edp,
        Connector::Dp,
        Connector::DpTypeC,
        Connector::DpTypeC,
        Connector::DpTypeC,
    ],
    // The vendor firmware's: PMFW interface 18, the GPIO words and the STT
    // calibration.
    power: power::Config {
        fallback_version: 18,
        gpio: power::Gpios::new(&[
            (7, 0x0004_0301),
            (0x16, 0x0004_0301),
            (0x1f, 0x0004_0301),
            (0x26, 0x0004_0301),
            (0x27, 0x0004_0301),
            (0, 0x0000_0700),
            (0x4e, 0x0002_0200),
            (0x4f, 0x0002_0200),
            (0x12, 0x0006_0500),
            (0x8a, 0x0002_0200),
        ]),
        limits: Some(power::Limits {
            sustained_mw: 40_000,
            fast_mw: 60_000,
            slow_mw: 50_000,
        }),
        slow_time_constant_s: None,
        thermal_limit_c: None,
        vrm: None,
        telemetry: None,
        aa_mode: true,
        sci_gpe: 0x14,
        tracking: Some(power::Tracking {
            pcb_sensors: 3,
            min_power_mw: 40_000,
            m1: 0x00ce,
            m2: 0x01f6,
            m3: 0,
            m4: 0,
            m5: 0,
            m6: 0,
            c_apu: 0x0acb,
            c_hs2: 0,
            alpha_apu: 0x199a,
            alpha_hs2: 0,
            skin_limit_apu: 0x2f00,
            skin_limit_hs2: 0,
            error_coeff: 0x0021,
            error_rate_coeff: 0x2666,
        }),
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
    fstart_platform_amd::acpi::SmbiosIdentity::new(
        "Framework",
        "Laptop 16 (AMD Ryzen 7040 Series)",
    );

pub struct Board;
impl fstart_platform_amd::board::Board for Board {
    const NAME: &'static str = "Framework Laptop 16 (AMD Ryzen 7040)";
    const SOCS: &'static [fstart_platform_amd::board::SocId] =
        &[fstart_platform_amd::board::SocId::Phoenix];
    /// One complex of eight cores, two threads each.
    const MAX_CPUS: u16 = 16;
    const PHOENIX: Option<&'static Config> = Some(&CONFIG);
    /// `amd_pstate` as with the vendor's firmware.
    const NATIVE_CPPC: bool = true;

    fn acpi_board() -> fstart_platform_amd::acpi::Board {
        // Host baseline. The stage supplies the powered bay at table time.
        board_acpi(
            bay::Prepared::Empty,
            &baseline_bridges(),
            Some(acpi::SSD_BASELINE),
        )
    }

    fn acpi_bridges(
        _soc: fstart_platform_amd::board::SocId,
    ) -> Option<alloc::vec::Vec<fstart_platform_amd::acpi::prt::Bridge>> {
        Some(baseline_bridges())
    }

    /// The SoC's devices as the unit has them ([`acpi::fch_baseline`]).
    fn acpi_soc_sb_aml(
        _soc: fstart_platform_amd::board::SocId,
    ) -> Result<alloc::vec::Vec<u8>, alloc::string::String> {
        phoenix::acpi::baseline_aml(
            &acpi::fch_baseline(),
            &CONFIG,
            &baseline_bridges(),
            &pcie::BAY_X8,
        )
        .map_err(|e| alloc::format!("lotus SoC AML: {e:?}"))
    }
}

/// The root bus's bridges on the unit the host baseline describes: an
/// empty bay and an empty 2230 slot.
fn baseline_bridges() -> alloc::vec::Vec<fstart_platform_amd::acpi::prt::Bridge> {
    phoenix::acpi::baseline_bridges(&CONFIG, &pcie::BAY_X8, &[pcie::WLAN, pcie::SSD_2280])
}

/// The UCSI mailbox: a page of the firmware's own DRAM, which the memory
/// map keeps from the OS's allocator.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn ucsi_mailbox() -> u32 {
    #[repr(C, align(4096))]
    struct Page([u8; 4096]);
    static mut MAILBOX: Page = Page([0; 4096]);
    core::ptr::addr_of!(MAILBOX) as u32
}

/// Host builds (the ACPI baseline) describe a mailbox at a fixed page.
#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
fn ucsi_mailbox() -> u32 {
    0x0981_f000
}

pub fn board_acpi(
    bay: bay::Prepared,
    bridges: &[fstart_platform_amd::acpi::prt::Bridge],
    ssd: Option<phoenix::acpi::storage::PhysicalPort>,
) -> fstart_platform_amd::acpi::Board {
    acpi::acpi(ucsi_mailbox(), bay, bridges, ssd).unwrap_or_else(|_| {
        fstart_log::error!("lotus: board ACPI");
        Default::default()
    })
}
