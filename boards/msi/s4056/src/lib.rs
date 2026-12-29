// SPDX-License-Identifier: MIT OR Apache-2.0
//! MSI S4056 (MS-S378): one SP5 socket, Genoa or Turin, from one 32 MiB
//! flash with a half per SoC. Each half's stage
//! (`src/bin/genoa.rs`, `src/bin/turin.rs`) runs its SoC's flow with the
//! board's wiring ([`wiring`]) and BMC policy ([`management`]).
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod management;
#[cfg(feature = "smm")]
mod smm;
pub mod wiring;

use fstart_driver_superio::{ComPortConfig, SuperIoConfig, superio_dsdt_aml};
use fstart_platform_amd::{
    acpi,
    board::{self, SocId},
    sp5::Placement,
};

/// The AST2600's KCS3 (`0xCA2`, spacing 1), which the vendor firmware, SMM
/// and the OS share (the vendor SPMI).
pub const KCS_PORT: u16 = 0xca2;
pub const KCS_SPACING: u16 = 1;

/// COM1, the BMC's SOL, and its interrupt over SERIRQ.
pub const COM1_PORT: u16 = 0x3f8;
pub const COM1_IRQ: u8 = 4;

/// The firmware console: COM1 at 115200 8N1.
pub const CONSOLE: fstart_driver_uart::ns16550::Ns16550Config =
    fstart_driver_uart::ns16550::Ns16550Config {
        regs: fstart_driver_uart::ns16550::AccessMode::Pio {
            base: COM1_PORT as u64,
        },
        clock_freq: 1_843_200,
        baud_rate: 115_200,
    };

pub struct Board;

impl board::Board for Board {
    const NAME: &'static str = "MSI S4056";
    const SOCS: &'static [SocId] = &[SocId::Genoa, SocId::Turin];
    /// The vendor's (ES378AMS V241): BIOS directory entries 61h and 62h.
    const PLACEMENTS: &'static [Placement] = &[
        Placement {
            soc: SocId::Genoa,
            apob: 0x75ba_0000,
            reset: 0x75ca_0000,
        },
        Placement {
            soc: SocId::Turin,
            apob: 0x75bc_0000,
            reset: 0x75cc_0000,
        },
    ];
    /// Turin's: 12 CCDs of 16 cores with SMT.
    const MAX_CPUS: u16 = fstart_platform_amd::turin::MAX_THREADS as u16;
    const NATIVE_CPPC: bool = true;
    const DISCRETE_TPM: bool = true;
    const BMC_SX_NOTIFY: Option<fstart_platform_amd::smm::SleepNotify> =
        Some(fstart_platform_amd::smm::SleepNotify {
            kcs_port: KCS_PORT,
            kcs_spacing: KCS_SPACING as u8,
            sw_smi_base: 0xc0,
        });
    /// Corrected errors counted in SMM and reported to the BMC's SEL
    /// ([`sel`]), ten per thresholding SMI, on the shared KCS3 channel.
    const RAS: fstart_platform_amd::smm::ras::Policy = fstart_platform_amd::smm::ras::Policy {
        shared_bmc: true,
        ..fstart_platform_amd::smm::ras::Policy::THRESHOLDS
    };
    const BMC_EVENT: Option<fstart_platform_amd::board::BmcEvent> = Some(sel);

    fn acpi_board() -> acpi::Board {
        acpi_board()
    }

    fn apcb_tokens(_soc: SocId) -> &'static [fstart_platform_amd::board::ApcbTokenOverride] {
        const TOKENS: &[fstart_platform_amd::board::ApcbTokenOverride] =
            &[fstart_platform_amd::board::ApcbTokenOverride::disable_psb_auto_fuse()];
        TOKENS
    }
}

/// Report a machine check to the AST2600 BMC's SEL over the shared KCS3
/// channel: Add SEL Entry, whose record OpenBMC keeps (its Platform Event
/// Message drops the sensor and event types).
pub fn sel(
    event: &fstart_platform_amd::smm::ras::Event<'_>,
    timer: fstart_driver_amd::ccx::tsc::Tsc,
) -> fstart_platform_amd::smm::ras::Delivery {
    use fstart_platform_amd::smm::ras::{self, Delivery};
    // SAFETY: the BMC's KCS3 ports; in SMM the OS cannot run, and the
    // transaction starts only when idle.
    let mut kcs = unsafe { fstart_driver_ipmi::kcs::Kcs::new(KCS_PORT, KCS_SPACING, timer) }
        .with_poll_budget(ras::SEL_POLL_BUDGET);
    if !kcs.idle() {
        return Delivery::Busy;
    }
    match kcs.log_event(&ras::sel(event)) {
        Ok(()) => Delivery::Sent,
        Err(_) => Delivery::Failed,
    }
}

/// The board part of the ACPI tables: COM1 behind the LPC bridge, the
/// SPCR for it and the OS's KCS channel.
pub fn acpi_board() -> acpi::Board {
    use fstart_acpi::Aml;
    let mut spcr = alloc::vec::Vec::new();
    fstart_acpi::spcr::build_spcr_16550_io(COM1_PORT, COM1_IRQ).to_aml_bytes(&mut spcr);
    acpi::Board {
        lpc_aml: superio_dsdt_aml(&SuperIoConfig {
            com1: Some(ComPortConfig {
                io_base: COM1_PORT,
                irq: COM1_IRQ,
                baud_rate: CONSOLE.baud_rate,
            }),
            ..Default::default()
        }),
        ipmi: Some(fstart_driver_ipmi::kcs::DEFAULT_ACPI),
        tables: alloc::vec![spcr],
        ..Default::default()
    }
}
