// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tyan S8047GM4NRE-2V: one SP6 socket, Siena (EPYC 8004), eight DDR5 slots
//! on six channels, an AST2600 BMC on eSPI.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod bmc;
pub mod gpio;
pub mod mpio;
pub mod options;
#[cfg(feature = "smm")]
mod smm;
pub mod usb;

use fstart_driver_amd::ccx::{pm::Wdt, rs as ccx};
use fstart_driver_amd::dxio::mpio::{Port, mailbox::Encoding, session};
use fstart_driver_amd::fch::gpio::{Perst, Pin};
use fstart_driver_amd::nbio::rs as nbio;
use fstart_platform_amd::board::SocId;
use fstart_platform_amd::rs::{Config, Mpio};

pub struct Board;

impl fstart_platform_amd::board::Board for Board {
    const NAME: &'static str = "Tyan S8047GM4NRE-2V";
    const SOCS: &'static [SocId] = &[SocId::Siena];
    /// 64 cores, SMT.
    const MAX_CPUS: u16 = 128;
    const DISCRETE_TPM: bool = true;
    const OPTION_SETS: &'static [&'static dyn fstart_options::Describe] =
        &[&options::PCIE, &options::POWER];
    /// Corrected errors counted in SMM and reported to the BMC's SEL
    /// ([`bmc::sel`]), ten per thresholding SMI.
    const RAS: fstart_platform_amd::smm::ras::Policy =
        fstart_platform_amd::smm::ras::Policy::THRESHOLDS;
    const BMC_EVENT: Option<fstart_platform_amd::board::BmcEvent> = Some(bmc::sel);

    fn acpi_board() -> fstart_platform_amd::acpi::Board {
        bmc::acpi_board()
    }

    fn apcb_tokens(_soc: SocId) -> &'static [fstart_platform_amd::board::ApcbTokenOverride] {
        const TOKENS: &[fstart_platform_amd::board::ApcbTokenOverride] =
            &[fstart_platform_amd::board::ApcbTokenOverride::disable_psb_auto_fuse()];
        TOKENS
    }
}

/// The PCIe slot resets: FCH pad 26 and pad 10 of the remote bank, both
/// driven high at drive strength 2 on the running board.
const PERST: [Perst; 2] = [
    Perst {
        pin: Pin(26),
        drive_strength: 2,
    },
    Perst {
        pin: Pin(266),
        drive_strength: 2,
    },
];

/// The board's configuration of Siena, as the vendor firmware has it.
pub fn config() -> Config {
    Config {
        gpio: &gpio::GPIO,
        // All NBIO clock gating and TPH completion on.
        nbio: nbio::Policy {
            clock_gating: true,
            syshub_clock_gating: true,
            tph_completer: true,
        },
        // The CPU watchdog on (CpuWdtCfg time base 0, count 1) and
        // write-combining speculation on every thread.
        ccx: ccx::Policy {
            wdt: Some(Wdt {
                count_sel: 1,
                time_base: 0,
            }),
            wc_spec: Some(true),
            ..ccx::Policy::default()
        },
        mpio: Mpio {
            // The vendor firmware skips it.
            psp_vetting: false,
            encoding: Encoding::Retained,
            // A dead onboard device is no reason not to boot.
            required: heapless::Vec::new(),
            // Every port is MPIO's, the BMC's display link too.
            psp_trained: &[],
            perst: &PERST,
        },
        usb: fstart_platform_amd::rs::Usb::Program(usb::POLICY),
        reset_on_sync_flood: true,
        sync_flood_to_apml: false,
        // "Clock Spread Spectrum" is off in the board's Setup too.
        spread_spectrum: false,
        // The AST2600's display, behind its AST1150 bridge on the BMC's
        // MPIO port.
        display: Some(mpio::BMC_VGA),
        legacy_devices: true,
        // UMC 1, 3, 4, 7, 9 and 10, Siena's six.
        memory_channels: 1 << 1 | 1 << 3 | 1 << 4 | 1 << 7 | 1 << 9 | 1 << 10,
        // The vendor's type 16: 6 TB over twelve devices.
        max_dimm_mib: 512 * 1024,
        einj: false,
    }
}

/// No display without its link, which [`mpio_ports`] leaves out then.
pub fn configure_pcie(config: &mut Config, options: &mpio::Options) {
    config.display = options.vga.then_some(mpio::BMC_VGA);
}

/// The MPIO requests of the selected connector choices.
pub fn mpio_ports(
    options: &mpio::Options,
) -> heapless::Vec<session::Config<'static>, { mpio::MAX_PORTS }> {
    let config = |port: Port| session::Config {
        port,
        phy: &[],
        speed: &[],
    };
    mpio::ports(options).into_iter().map(config).collect()
}

/// Check the generated requests before accepting a settings override.
pub fn check_options(options: &mpio::Options) -> Result<(), &'static str> {
    // A supported Siena can have IOS1 fused off. MPIO also checks against
    // the actual detected roots immediately before sending the requests.
    session::Prepared::new(0, &[0, 2, 3], &mpio_ports(options))
        .map(|_| ())
        .map_err(|_| "invalid S8047 MPIO ports")
}

/// The static board SMBIOS identity. Type 38 is the KCS3 of
/// [`bmc::acpi_board`]; the BMC's FRU names the board `S8047GM4NRE-2V` too.
pub const BASE_SMBIOS: fstart_acpi::smbios::SmbiosIdentity<'static> =
    fstart_acpi::smbios::SmbiosIdentity::new("TYAN", "S8047GM4NRE-2V");

/// The table identity, enriched with BMC FRU serials and system UUID when
/// available.
pub fn smbios_identity<'a>(
    fru: Option<&'a fstart_driver_ipmi::fru::FruIdentity>,
) -> fstart_acpi::smbios::SmbiosIdentity<'a> {
    match fru {
        Some(fru) => fru.apply_to(BASE_SMBIOS),
        None => BASE_SMBIOS,
    }
}
