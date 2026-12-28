// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the platforms on an Intel FSP do alike: find its components and act on
//! what its calls come to. The drivers configure and call it.

use fstart_core::services::ServiceError;
use fstart_fsp::{Component, Kind, Reset, api::Failure};

/// The FSP-M at `base`, up to the end of the flash.
///
/// It runs from there before anything could check it against the manifest: it is
/// part of the boot root, like the bootblock.
///
/// # Safety
/// `base` must be in flash that is mapped up to the end of 4 GiB, and stays so.
pub(crate) unsafe fn memory_component(base: u32) -> Result<Component<'static>, ServiceError> {
    // SAFETY: the caller's flash.
    let flash = unsafe {
        core::slice::from_raw_parts(
            core::ptr::with_exposed_provenance::<u8>(base as usize),
            base.wrapping_neg() as usize,
        )
    };
    Component::parse(flash).map_err(|error| {
        fstart_log::error!(
            "no FSP-M at {:#x}: {:?}",
            base,
            fstart_log::DebugValue(&error)
        );
        ServiceError::NotSupported
    })
}

/// The image's FSP-S, in place, once it matches the manifest.
pub(crate) fn silicon_component() -> Result<Component<'static>, ServiceError> {
    fstart_stage::ffs_asset_in_place(Kind::Silicon.file_name())
        .and_then(|bytes| Component::parse(bytes).ok())
        .ok_or_else(|| {
            fstart_log::error!("no FSP-S that matches the manifest");
            ServiceError::NotSupported
        })
}

/// Go on after the FSP call `what`, or do the `reset` it asks for, which any
/// call may.
pub(crate) fn finish<E: Failure>(
    what: &str,
    result: Result<(), E>,
    reset: impl FnOnce(Reset) -> !,
) -> Result<(), ServiceError> {
    let Err(error) = result else {
        return Ok(());
    };
    if let Some(kind) = error.reset() {
        fstart_log::info!("{} asks for a reset", what);
        reset(kind)
    }
    fstart_log::error!("{}: {:?}", what, fstart_log::DebugValue(&error));
    Err(ServiceError::HardwareError)
}
