// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the Xeon Scalable platforms do alike.

use fstart_core::services::ServiceError;
use fstart_driver_intel::xeon_sp::{Error, Generation, XeonSp};
use fstart_fsp::{Component, Error as FspError, Reset, api::CallError};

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
    match unsafe { northbridge.init_memory(fsp_m) } {
        Ok(()) => Ok(None),
        Err(Error::Call(CallError::Fsp(FspError::ResetRequired(reset)))) => {
            fstart_log::info!("FSP-M asks for a reset");
            Ok(Some(reset))
        }
        Err(Error::Call(CallError::Fsp(FspError::Status(status)))) => {
            fstart_log::error!("FSP-M failed: {:#x}", status);
            Err(ServiceError::HardwareError)
        }
        Err(Error::WrongFsp) => {
            fstart_log::error!("FSP-M is not the build this firmware was made for");
            Err(ServiceError::NotSupported)
        }
        Err(_) => {
            fstart_log::error!("FSP-M: no usable result");
            Err(ServiceError::HardwareError)
        }
    }
}
