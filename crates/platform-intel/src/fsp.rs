// SPDX-License-Identifier: MIT OR Apache-2.0
//! Helpers shared by Intel platforms driven by FSP-M and FSP-S.

use fstart_core::services::ServiceError;
use fstart_fsp::{Component, Kind};

/// Parse the XIP FSP-M component mapped at `base` up to the end of 4 GiB.
///
/// # Safety
/// The flash range `[base, 4 GiB)` must stay mapped and readable in place.
pub(crate) unsafe fn fsp_m_component(base: u32) -> Result<Component<'static>, ServiceError> {
    // SAFETY: caller guarantees `[base, 4 GiB)` is mapped flash.
    let flash = unsafe {
        core::slice::from_raw_parts(
            core::ptr::with_exposed_provenance::<u8>(base as usize),
            base.wrapping_neg() as usize,
        )
    };
    Component::parse(flash).map_err(|_| {
        fstart_log::error!("no FSP-M at {:#x}", base);
        ServiceError::NotSupported
    })
}

/// Locate and parse the manifest-verified FSP-S component in place.
pub(crate) fn fsp_s_component() -> Result<Component<'static>, ServiceError> {
    fstart_stage::ffs_asset_in_place(Kind::Silicon.file_name())
        .and_then(|bytes| Component::parse(bytes).ok())
        .ok_or_else(|| {
            fstart_log::error!("no FSP-S that matches the manifest");
            ServiceError::NotSupported
        })
}
