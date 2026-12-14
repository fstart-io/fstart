// SPDX-License-Identifier: MIT OR Apache-2.0
//! MSI S4056 (MS-S378): one SP5 socket, Genoa or Turin, from one 32 MiB
//! flash with a half per SoC ([`HALVES`]). Each half's stage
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
    layout::{Layout, Region},
    sp5::Half,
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
    const SP5_HALVES: Option<[Half; 2]> = Some(HALVES);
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

/// The vendor's halves (ES378AMS V241): Genoa's in the lower 16 MiB,
/// Turin's in the upper, each with its APOB and reset image where its
/// PSP directories (BIOS entries 61h and 62h) put them.
pub const HALVES: [Half; 2] = [
    half(SocId::Genoa, 0x75ba_0000, 0x75ca_0000),
    half(SocId::Turin, 0x75bc_0000, 0x75cc_0000),
];

/// Each half's settings store: CrabEFI's variables and the board's options,
/// between the FFS and the lower half's reset image. A CPU sees only its
/// half, so each SoC keeps its own.
const NVRAM: Region = Region::new(0xffc6_0000, 0x4_0000);
/// CrabEFI's deferred variable writes, between the stack and the APOBs.
const DEFERRED_BUFFER: Region = Region::new(0x75b0_0000, 0x2_0000);

const fn half(soc: SocId, apob: u64, reset: u64) -> Half {
    // The APOB reader is bounded by the space before the reset copy; its
    // advertised length is checked.
    const EARLY: u64 = 0x7500_0000;
    const END: u64 = 0x7600_0000;
    let layout = Layout {
        early: Region::new(EARLY, END - EARLY),
        page_tables: EARLY,
        // 128 PDPTs reach Turin's ECAM at 0x3ffb_0000_0000; Genoa's below
        // 4 GiB needs the first.
        pdpts: if matches!(soc, SocId::Turin) { 128 } else { 8 },
        data: Region::new(0x7510_0000, 0x30_0000),
        heap: Region::new(0x7540_0000, 0x60_0000),
        stack: Region::new(0x75a0_0000, 0x10_0000),
        store: None,
        image: Region::new(reset, END - reset),
        flash: Region::new(0xff00_0000, 0x100_0000),
        // The same in both halves; the settings store bounds it.
        ffs: Some(Region::new(0xff80_0000, NVRAM.base - 0xff80_0000)),
    }
    .check();
    assert!(layout.stack.end() <= apob && apob < reset);
    // The store ends where the reset image starts in the flash (the lower
    // half's), below the upper half's.
    assert!(NVRAM.end() == layout.flash.end() - (END - 0x75ca_0000));
    assert!(NVRAM.end() <= layout.flash.end() - (END - reset));
    assert!(layout.stack.end() <= DEFERRED_BUFFER.base && DEFERRED_BUFFER.end() <= apob);
    Half {
        soc,
        layout,
        apob: Region::new(apob, reset - apob),
        nvram: Some(NVRAM),
        deferred_buffer: Some(DEFERRED_BUFFER),
    }
}
