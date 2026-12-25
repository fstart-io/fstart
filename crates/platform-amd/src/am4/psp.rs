// SPDX-License-Identifier: MIT OR Apache-2.0
//! The boot's session with the PSP. The boot needs the handler's
//! registration, the DF lock and BootDone; the commands here only tell or
//! ask the PSP something, so a refusal is logged.
use super::init::Context;
use crate::silicon::hw::Tsc;
use fstart_driver_amd::psp::{MmioTransport, PspError, Storage, client};

pub(super) type Psp = client::Psp<MmioTransport>;

/// The session, its command buffer in firmware data. Once per boot.
pub(super) fn open(ctx: &Context) -> Result<Psp, &'static str> {
    static mut STORAGE: Storage = Storage::new();
    // SAFETY: the BAR the NBIO decodes; the flow owns the mailbox.
    let transport = unsafe { MmioTransport::new(ctx.psp_bar) };
    // SAFETY: firmware BSS, identity mapped and reserved until reset; the
    // one session borrows it.
    let storage = unsafe { &mut *core::ptr::addr_of_mut!(STORAGE) };
    Psp::new(transport, storage).map_err(|error| failed(("mailbox", error)))
}

/// Log what failed and why.
pub(super) fn failed((what, error): (&'static str, PspError)) -> &'static str {
    let (why, value) = error.parts();
    fstart_log::error!("PSP: {}: {} {:#x}", what, why, value);
    what
}

/// What the PSP can do; the capabilities of its firmware TPM.
pub(super) fn query(psp: &mut Psp, timer: &Tsc) -> Option<u32> {
    match psp.query(timer) {
        Ok(caps) => {
            fstart_log::info!("PSP: capabilities {:#x}, fTPM {:#x}", caps.psp, caps.ftpm);
            Some(caps.ftpm)
        }
        Err(error) => {
            failed(error);
            None
        }
    }
}

/// Measured boot on the firmware TPM with the capabilities `caps`.
#[cfg(all(feature = "bundle", target_os = "none"))]
pub(super) fn start_ftpm(ctx: &Context, caps: u32) -> Result<(), &'static str> {
    // SAFETY: the BAR the NBIO decodes; nothing else uses the fTPM's block.
    unsafe {
        crate::tpm::init_amd_ftpm(
            ctx.psp_bar,
            caps,
            ctx.timer,
            super::flash::reset_image(),
            false,
        )
    }
}

/// The host has no PSP.
#[cfg(not(all(feature = "bundle", target_os = "none")))]
pub(super) fn start_ftpm(_: &Context, _: u32) -> Result<(), &'static str> {
    Ok(())
}

/// The vendor's configuration command at the end of PEI.
pub(super) fn end_of_early_init(psp: &mut Psp, timer: &Tsc) {
    if let Err(error) = psp.end_of_pei(timer) {
        failed(error);
    }
}

/// The IVRS among the tables at `rsdp`, if the IOMMU is on.
pub(super) fn send_ivrs(psp: &mut Psp, timer: &Tsc, rsdp: u64) {
    let read = |address: u64, bytes: &mut [u8]| {
        for (offset, byte) in bytes.iter_mut().enumerate() {
            // SAFETY: the tables fstart just wrote, in identity-mapped DRAM.
            *byte = unsafe { fstart_core::mmio::read8((address as *const u8).add(offset)) };
        }
        true
    };
    let Some((address, length)) = fstart_acpi::wake::find_table_with(&read, rsdp, *b"IVRS") else {
        fstart_log::warn!("PSP: no IVRS to send");
        return;
    };
    // SAFETY: the table is in reserved memory until the OS takes over.
    let ivrs = unsafe { client::Ivrs::new(address, length) };
    if let Err(error) = psp.send_ivrs(timer, ivrs) {
        failed(error);
    }
}
