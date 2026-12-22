// SPDX-License-Identifier: MIT OR Apache-2.0
//! Vilboz, Vilboz14 and Vilboz360 share Dalboz wiring and a single native flow.
//! SKU differences come from EC CBI FW_CONFIG, not independent Rust board copies.
//!
//! The flow is the board's: `src/bin/stage.rs`, from the PSP's reset vector to
//! the payload. This library holds the board's facts and the mainboard work
//! that `main` calls.
#![no_std]
extern crate alloc;
#[cfg(test)]
mod acpi_tests;
pub mod dalboz;
pub mod ec;
pub mod policy;
/// The SMM handler, built into the separate SMM image.
#[cfg(feature = "smm")]
pub mod smm;
pub mod vilboz;
use fstart_driver_amd::fch::gpio::Trigger;
use fstart_driver_uart::ns16550::Ns16550Config;
use fstart_platform_amd::board::i2c::{Bus, Device, GpioInterrupt};
use fstart_platform_amd::picasso::{self, Config, FchConfig};

/// How Vilboz wires the Picasso blocks.
pub static CONFIG: Config = Config {
    fch: FchConfig {
        console_uart: 0,
        spi: policy::SPI,
        espi: Some((policy::ESPI, dalboz::ESPI_GPIO_TABLE)),
    },
    pcie: policy::PCIE,
    usb: policy::USB,
    // Fitted or not per CBI.
    emmc: Some(policy::EMMC),
    // I2C2 and I2C3.
    i2c: [
        None,
        None,
        Some(Bus {
            // 150-MHz controller, 400-kHz bus; 18/57-ns board rise/fall.
            timing: fstart_driver_amd::fch::i2c::Timing {
                speed: fstart_driver_amd::fch::i2c::Speed::Fast,
                scl_high: 117,
                scl_low: 245,
                spike_length: Some(2),
                sda_hold: Some(45),
            },
            // Vilboz is fitted with one of the two touchpads.
            devices: &[
                Device {
                    hid: "ELAN0000",
                    cids: &[],
                    address: 0x15,
                    interrupt: Some(GpioInterrupt {
                        pin: 9,
                        trigger: Trigger::LevelLow,
                    }),
                    hid_descriptor_register: None,
                    acpi_id: None,
                },
                Device {
                    hid: "SYNA0000",
                    cids: &["PNP0C50"],
                    address: 0x2c,
                    interrupt: Some(GpioInterrupt {
                        pin: 9,
                        trigger: Trigger::LevelLow,
                    }),
                    hid_descriptor_register: Some(0x20),
                    acpi_id: None,
                },
            ],
        }),
        Some(Bus {
            // 150-MHz controller, 400-kHz bus; 110/5-ns board rise/fall.
            timing: fstart_driver_amd::fch::i2c::Timing {
                speed: fstart_driver_amd::fch::i2c::Speed::Fast,
                scl_high: 125,
                scl_low: 223,
                spike_length: Some(2),
                sda_hold: Some(45),
            },
            // The Cr50 TPM, its ready interrupt latched on GPIO 3.
            devices: &[Device {
                hid: "GOOG0005",
                cids: &[],
                address: 0x50,
                interrupt: Some(GpioInterrupt {
                    pin: 3,
                    trigger: Trigger::EdgeLow,
                }),
                hid_descriptor_register: None,
                acpi_id: None,
            }],
        }),
        None,
    ],
    graphics: fstart_driver_amd::nbio::rv::gfx::Config {
        displays: policy::DISPLAYS,
        hdmi2_disable: 2,
    },
};
pub struct Board;
impl fstart_platform_amd::board::Board for Board {
    const NAME: &'static str = "Google Vilboz";
    const SOCS: &'static [fstart_platform_amd::board::SocId] =
        &[fstart_platform_amd::board::SocId::Picasso];
    /// The topology decoder's envelope: 2 CCXs, 4 cores, 2 threads.
    const MAX_CPUS: u16 = 16;

    fn acpi_board() -> fstart_platform_amd::acpi::Board {
        crate::acpi()
    }

    fn acpi_soc_sb_aml(
        soc: fstart_platform_amd::board::SocId,
    ) -> Result<alloc::vec::Vec<u8>, alloc::string::String> {
        let routes = CONFIG
            .routes()
            .map_err(|e| alloc::format!("vilboz ({}) FCH routes: {e:?}", soc.name()))?;
        picasso::acpi::devices(CONFIG.fch.console_uart, &CONFIG.i2c, &routes, false)
            .map_err(|e| alloc::format!("vilboz ({}) FCH AML: {e:?}", soc.name()))
    }

    fn apcb_v2_gpio(_soc: fstart_platform_amd::board::SocId) -> Option<[[u8; 3]; 4]> {
        Some(APCB_RAM_ID)
    }
}

/// The console on FCH UART 0. A constant: a UART the FCH doesn't have
/// fails the build.
pub const CONSOLE: Ns16550Config = picasso::console(CONFIG.fch.console_uart);

/// The board's pads once the FCH is up. Without a PSP verstage the early
/// and TPM tables are programmed first, then the PCIe and memory init ones.
pub fn early_gpios(
    gpio: &fstart_driver_amd::fch::gpio::Gpio<impl fstart_driver_amd::window::Window>,
) -> Result<(), fstart_driver_amd::fch::gpio::Error> {
    for table in [
        dalboz::EARLY_GPIO_TABLE,
        dalboz::TPM_GPIO_TABLE,
        dalboz::PCIE_GPIO_TABLE,
        dalboz::ROMSTAGE_GPIO_TABLE,
    ] {
        gpio.configure(table, &[])?;
    }
    Ok(())
}

/// Once the early pads are set and ROM sharing is off: read the board
/// facts from the EC's CBI, power and release WLAN before DXIO probes it,
/// and program the remaining GPIOs. The CBI decides the SMU power policy
/// and whether eMMC is fitted.
pub fn after_fch(
    gpio: &fstart_driver_amd::fch::gpio::Gpio<impl fstart_driver_amd::window::Window>,
    timer: &impl fstart_core::services::Timer,
) -> policy::Cbi {
    mainboard::init(gpio, timer)
}

/// The board's SMBIOS identity.
pub const SMBIOS: fstart_platform_amd::acpi::SmbiosIdentity<'static> =
    fstart_platform_amd::acpi::SmbiosIdentity::new("Google", "Vilboz");

/// The EC as coreboot's Zork describes it: its SCI on GEVENT 3 (GPIO 22),
/// waking on GEVENT 15 (GPIO 24), with a USB-PD controller, tablet mode on
/// the convertibles and a keyboard backlight where fitted.
pub const EC: fstart_driver_chromeec::acpi::Ec = fstart_driver_chromeec::acpi::Ec {
    sci_gpe: 3,
    wake_gpe: Some(15),
    mkbp: true,
    pd: true,
    tablet_mode: true,
    keyboard_backlight: true,
};

/// The EC: an 8042 keyboard to the OS, an ACPI EC with the lid, AC and
/// battery, and ChromeEC's command device. It owns the I/O the FCH
/// forwards to it over eSPI.
pub fn acpi() -> fstart_platform_amd::acpi::Board {
    let mut lpc_aml = fstart_driver_chromeec::acpi::keyboard_aml();
    match EC.lpc_aml() {
        Ok(ec) => lpc_aml.extend(ec),
        Err(_) => fstart_log::error!("vilboz: EC ACPI"),
    }
    fstart_platform_amd::acpi::Board {
        i8042: true,
        lpc_aml,
        peripheral_io: policy::ESPI
            .io
            .iter()
            .map(|range| (range.base, range.size))
            .collect(),
        ..Default::default()
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod mainboard {
    use super::{ec, vilboz};
    use crate::policy::Cbi;
    use fstart_core::services::{Timer, TimerDelay};
    use fstart_driver_amd::fch::gpio;
    use fstart_driver_chromeec::{Ec, NativeIo};
    use fstart_log::Hex;

    pub(super) fn init(
        gpio: &gpio::Gpio<impl fstart_driver_amd::window::Window>,
        timer: &impl Timer,
    ) -> Cbi {
        // SAFETY: the eSPI windows for the EC ports are up; the BSP owns them.
        let cbi = match Ec::discover(unsafe { NativeIo::new() }) {
            Ok(mut ec) => {
                let cbi = ec::read_cbi(&mut ec, timer, &mut |tag, error| {
                    if matches!(
                        (tag, error),
                        (
                            fstart_driver_chromeec::CbiTag::Ssfc,
                            fstart_driver_chromeec::Error::Rejected(3)
                        )
                    ) {
                        fstart_log::debug!("vilboz: optional SSFC absent");
                    } else {
                        fstart_log::warn!("vilboz: CBI read failed");
                    }
                });
                // The events the EC's ACPI code handles raise its SCI; none
                // wakes the system before the OS asks.
                if ec.set_sci_mask(super::EC.sci_events(), timer).is_err()
                    || ec.set_wake_mask(0, timer).is_err()
                {
                    fstart_log::warn!("vilboz: EC event masks failed");
                }
                cbi
            }
            Err(_) => {
                fstart_log::error!("vilboz: EC not found");
                Cbi::new(None, None)
            }
        };
        fstart_log::info!(
            "vilboz: board version {}, FW_CONFIG {}",
            cbi.board_version.unwrap_or(u32::MAX),
            Hex(cbi.firmware_config.unwrap_or(u64::MAX))
        );
        // Power and release WLAN before DXIO probes the endpoint. The PCIe
        // GPIO table deliberately leaves GPIO29/42 to this revision-dependent
        // sequence; merely configuring the table leaves WLAN held in reset.
        let wifi = gpio.configure(vilboz::WLAN_PADS, &[]).and_then(|()| {
            let mut reset = gpio.output(vilboz::WLAN_RESET_GPIO)?;
            let mut power = gpio.output(vilboz::WLAN_POWER_GPIO)?;
            vilboz::wifi_power_reset(&mut reset, &mut power, &mut TimerDelay(timer), cbi)
        });
        if wifi.is_err() {
            fstart_log::error!("vilboz: WiFi power/reset failed");
        }
        // Not ChromeOS: GPIO40 stays a plain input on newer boards.
        if vilboz::configure_ram(gpio, cbi, false).is_err() {
            fstart_log::error!("vilboz: RAM-stage GPIOs failed");
        }
        cbi
    }
}
#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
mod mainboard {
    use fstart_core::services::Timer;
    use fstart_driver_amd::fch::gpio;
    pub(super) fn init(
        _: &gpio::Gpio<impl fstart_driver_amd::window::Window>,
        _: &impl Timer,
    ) -> crate::policy::Cbi {
        crate::policy::Cbi::new(None, None)
    }
}

pub const FLASH_SIZE: u32 = 0x1000000;
pub const EFS_OFFSET: u32 = 0xe20000;
/// RAM-ID GPIOs must be sampled before GPIO86 is driven high.
pub const RAM_ID_PINS: [u8; 4] = [132, 90, 86, 69];
/// APCB triples are NOT the same encoding as the x86 IOMUX pad selectors.
/// Dalboz only populates channel 0 DIMM 0.
pub const APCB_RAM_ID: [[u8; 3]; 4] = [[132, 1, 0], [90, 1, 0], [86, 3, 0], [69, 1, 0]];
/// Set-0 DDR4 SPD index selected by the *four-bit* RAM strap. IDs 0/1 are empty.
pub const SPD_SET0_INDEX: [Option<u8>; 16] = [
    None,
    None,
    Some(1),
    Some(1),
    Some(1),
    Some(7),
    Some(7),
    Some(2),
    Some(9),
    Some(9),
    Some(1),
    Some(1),
    Some(9),
    None,
    None,
    None,
];
