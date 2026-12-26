// SPDX-License-Identifier: MIT OR Apache-2.0
//! The board's SMM handler in TSEG, for every SoC: every CPU's SMBASE in
//! it and SMM locked, then the SoC's SMI sources enabled
//! ([`fstart_arch::x86::cpu::amd::smm::SmiControl`]).
use fstart_arch::x86::{
    cpu::amd::msr::{HWCR, Hwcr, SMM_ADDR},
    cpu::amd::smm::{AmdSmm, InstalledTseg},
    cpu::msr::{MsrAccess, NativeMsr},
    mp::MpHandle,
};
use tock_registers::interfaces::{ReadWriteable, Readable};

/// Whether the handler of the last boot is still in the TSEG at `base` and
/// locked: a CPU-only reset keeps it, and [`install`] cannot replace it. An
/// error if it is elsewhere.
pub fn kept(name: &str, base: u64) -> Result<bool, &'static str> {
    // SAFETY: ring 0; HWCR and SMM_ADDR exist on every AMD64 CPU.
    let cpu = unsafe { NativeMsr::new() };
    if !cpu.reg(HWCR).is_set(Hwcr::SMM_LOCK) {
        return Ok(false);
    }
    let locked = cpu.reg(SMM_ADDR).get();
    if locked != base {
        fstart_log::error!(
            "{}: SMM already locked at {:#x}, expected {:#x}",
            name,
            locked,
            base
        );
        return Err("SMM base mismatch");
    }
    fstart_log::info!(
        "{}: SMM already locked at {:#x} across CPU-only reset; keeping retained handler",
        name,
        locked
    );
    Ok(true)
}

/// Install the board's SMM handler in the TSEG at `base`, with `smi` as
/// the owner of the SMI sources; `name` is the log prefix.
pub fn install(
    name: &'static str,
    mp: &MpHandle,
    smi: &impl fstart_arch::x86::cpu::amd::smm::SmiControl,
    base: u64,
    size: u32,
) -> Result<InstalledTseg, &'static str> {
    fstart_core::services::ffs_context::read_verified_asset(fstart_core::ffs::SMM_IMAGE_ASSET)
        .ok_or("no SMM image")
        .and_then(|image| {
            crate::tpm::measure_smm(image);
            AmdSmm::new(name, smi)
                .install(mp, image, base, size)
                .map_err(|error| error.name())
        })
        .map_err(|error| {
            fstart_log::error!("{}: SMM: {}", name, error);
            "SMM installation"
        })
}

/// Lock every CPU's SMM_BASE where [`install`] put it. For the SoCs whose
/// cores have HWCR.SmmBaseLock: Matisse, Vermeer and Phoenix.
pub fn lock_bases(mp: &MpHandle) {
    mp.scope(|scope| {
        scope.scatter(&|_| {
            // SAFETY: ring 0; HWCR is one of every AMD64 CPU's MSRs.
            let cpu = unsafe { NativeMsr::new() };
            cpu.reg(HWCR).modify(Hwcr::SMM_BASE_LOCK::SET);
        })
    });
}
