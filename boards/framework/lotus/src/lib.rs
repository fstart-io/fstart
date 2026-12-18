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
pub mod ec;
mod fch;
mod gpio;
pub mod pcie;
/// The SMM handler, built into the separate SMM image.
#[cfg(feature = "smm")]
pub mod smm;
use acpi::{I2C, SCI_PADS};
use fstart_driver_amd::fch::irq::{self, Route};
use fstart_driver_amd::gfx::phx::{Connector, Ddi};
use fstart_driver_uart::ns16550::Ns16550Config;
use fstart_platform_amd::phoenix::{self, Config, FchConfig};

const fn route(source: u8, line: u8) -> Route {
    Route {
        source,
        pic: irq::NC,
        apic: line,
    }
}

/// How the lotus wires the Phoenix blocks.
pub static CONFIG: Config = Config {
    // Free lower-page space in the 4.05 donor: 64 KiB FFS, 192 KiB variables.
    flash: phoenix::Flash::new(0xa4_4000, 0x1_0000, 0x3_0000),
    fch: FchConfig {
        console_uart: 0,
        early_gpios: &[&gpio::GPIOS, &SCI_PADS],
        slot_power: None,
        acpi: fch::ACPI,
        espi: Some(fch::ESPI),
        i2c: Some(fch::I2C),
        usb: fch::USB,
        // Lotus unit 516: the PIC inputs are disconnected. The APIC
        // routes match the DSDT's I2CA..D, GPIO and FUR0 resources.
        irq_routes: &[
            route(irq::I2C0, 10),
            route(irq::I2C1, 11),
            route(irq::I2C2, 4),
            route(irq::I2C3, 6),
            route(irq::GPIO, 7),
            route(irq::UART0, 3),
        ],
        memory_restore_signoff: true,
    },
    // The vendor's DDI list ($A26+0x2194, platform ID 0/1): the panel (via
    // the eDP mux), the expansion bay's DP and the three USB-C DP ports.
    ddis: [
        ddi(Connector::Edp, 0),
        ddi(Connector::Dp, 1),
        ddi(Connector::DpTypeC, 2),
        ddi(Connector::DpTypeC, 3),
        ddi(Connector::DpTypeC, 4),
    ],
    // The 4.05 image's PMFW (its template, and openSIL's, are version 18).
    smu_table_version: 18,
    i2c: &I2C,
    acp_pin_config: Some(fstart_driver_amd::acp::PinConfig::HdaDmic),
    hda_codecs: &audio::CODECS,
};

/// DDI `index` with the AUX and HPD of the same index.
const fn ddi(connector: Connector, index: u8) -> Ddi {
    Ddi {
        connector,
        aux: index,
        hpd: index,
    }
}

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
        acpi::acpi(ucsi_mailbox()).unwrap_or_else(|_| {
            fstart_log::error!("lotus: board ACPI");
            Default::default()
        })
    }

    /// The SoC's devices as the unit has them ([`acpi::fch_baseline`]).
    fn acpi_soc_sb_aml(
        _soc: fstart_platform_amd::board::SocId,
    ) -> Result<alloc::vec::Vec<u8>, alloc::string::String> {
        phoenix::acpi::sb_aml(&acpi::fch_baseline(), CONFIG.i2c)
            .map_err(|e| alloc::format!("lotus SoC AML: {e:?}"))
    }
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
