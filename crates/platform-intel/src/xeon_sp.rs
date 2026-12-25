// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the Xeon Scalable platforms do alike.

use fstart_core::services::ServiceError;
use fstart_driver_intel::xeon_sp::{Access, Error, Generation, XeonSp};
use fstart_fsp::{Component, Error as FspError, Kind, Reset, api::CallError};

/// Train memory with the FSP-M at `base`, or return the reset it asks for.
///
/// FSP-M runs from flash before anything could check it against the manifest:
/// it is part of the boot root, like the bootblock.
pub(crate) fn init_memory<G: Generation>(
    northbridge: &mut XeonSp<G>,
    base: u32,
) -> Result<Option<Reset>, ServiceError> {
    // SAFETY: flash that is always mapped, up to the end of 4 GiB.
    let flash = unsafe {
        core::slice::from_raw_parts(
            core::ptr::with_exposed_provenance::<u8>(base as usize),
            base.wrapping_neg() as usize,
        )
    };
    let fsp_m = Component::parse(flash).map_err(|_| {
        fstart_log::error!("no FSP-M at {:#x}", base);
        ServiceError::NotSupported
    })?;
    // SAFETY: the bootblock's one memory init, on the BSP. The platform links
    // the bootblock's data and stack above FSP-M's part of cache-as-RAM and
    // sizes the stack for the generation.
    outcome("FSP-M", unsafe { northbridge.init_memory(fsp_m) })
}

/// Initialize the silicon with the image's FSP-S, or return the reset it asks
/// for. It runs in place, once it matches the manifest.
pub(crate) fn init_silicon<G: Generation>(
    northbridge: &mut XeonSp<G>,
) -> Result<Option<Reset>, ServiceError> {
    let fsp_s = fstart_stage::ffs_asset_in_place(Kind::Silicon.file_name())
        .and_then(|bytes| Component::parse(bytes).ok())
        .ok_or_else(|| {
            fstart_log::error!("no FSP-S that matches the manifest");
            ServiceError::NotSupported
        })?;
    // SAFETY: the ramstage's one silicon init, on the BSP, before the PCI
    // scan. The flash stays mapped.
    outcome("FSP-S", unsafe { northbridge.init_silicon(fsp_s) })
}

/// Tell FSP-S that PCI is enumerated.
pub(crate) fn pci_enumerated<G: Generation>(
    northbridge: &mut XeonSp<G>,
) -> Result<(), ServiceError> {
    late("FSP-S after PCI enumeration", northbridge.pci_enumerated())
}

/// Let FSP-S finish before the payload.
pub(crate) fn leave_firmware<G: Generation>(
    northbridge: &mut XeonSp<G>,
) -> Result<(), ServiceError> {
    // The tables there need no more writes, but a PC BIOS and its option ROMs
    // go there: crabios, or SeaBIOS from the coreboot payload.
    let access = if cfg!(any(
        feature = "payload-coreboot",
        feature = "payload-crabios"
    )) {
        Access::ReadWrite
    } else {
        Access::ReadOnly
    };
    late(
        "FSP-S before the payload",
        northbridge.leave_firmware(access),
    )
}

/// Nothing resets this late on the platforms so far.
fn late(what: &str, result: Result<(), Error>) -> Result<(), ServiceError> {
    match outcome(what, result)? {
        None => Ok(()),
        Some(_) => Err(ServiceError::NotSupported),
    }
}

/// Log what the FSP call `what` came to, and turn a request for a reset into
/// a value.
fn outcome(what: &str, result: Result<(), Error>) -> Result<Option<Reset>, ServiceError> {
    match result {
        Ok(()) => Ok(None),
        Err(Error::Call(CallError::Fsp(FspError::ResetRequired(reset)))) => {
            fstart_log::info!("{} asks for a reset", what);
            Ok(Some(reset))
        }
        Err(Error::Call(CallError::Fsp(FspError::Status(status)))) => {
            fstart_log::error!("{} failed: {:#x}", what, status);
            Err(ServiceError::HardwareError)
        }
        Err(Error::WrongFsp) => {
            fstart_log::error!("{} is not of the build this firmware was made for", what);
            Err(ServiceError::NotSupported)
        }
        Err(_) => {
            fstart_log::error!("{}: no usable result", what);
            Err(ServiceError::HardwareError)
        }
    }
}
