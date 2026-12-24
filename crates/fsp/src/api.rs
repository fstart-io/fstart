// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FSP calls after FSP-T. Every one may ask for a reset ([`Error`]).

use crate::{Component, Error, ImageError, Kind, hob::HobList};
use fstart_arch::x86::boot::call_32bit;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallError {
    Image(ImageError),
    Fsp(Error),
    /// An argument lies above 4 GiB, out of a 32-bit FSP's reach.
    Unreachable,
}

impl From<ImageError> for CallError {
    fn from(error: ImageError) -> Self {
        Self::Image(error)
    }
}
impl From<Error> for CallError {
    fn from(error: Error) -> Self {
        Self::Fsp(error)
    }
}

fn address<T: ?Sized>(value: *const T) -> Result<u32, CallError> {
    u32::try_from(value.expose_provenance()).map_err(|_| CallError::Unreachable)
}

/// The component runs in place: its bytes must be at the base it was linked
/// or relocated to.
fn in_place(component: &Component<'_>) -> Result<(), CallError> {
    let expected = component.base();
    if component.bytes().as_ptr().addr() != expected as usize {
        return Err(ImageError::WrongAddress { expected }.into());
    }
    Ok(())
}

/// `FspMemoryInit`: train memory with the configuration `upd` and return the
/// hand-off blocks, which the FSP left in the memory it reserved.
///
/// # Safety
/// `fsp_m` must be the platform's FSP-M and `upd` its complete configuration
/// for this board, with every address in it valid. The BSP must run on
/// cache-as-RAM that satisfies the FSP's stack and heap requirements, with
/// no other processor running firmware code.
pub unsafe fn memory_init(
    fsp_m: &Component<'_>,
    upd: &mut [u8],
) -> Result<HobList<'static>, CallError> {
    if fsp_m.kind() != Kind::Memory {
        return Err(ImageError::NoEntry.into());
    }
    let entry = fsp_m.entry_point()?;
    in_place(fsp_m)?;
    let mut hobs = 0u32;
    let (upd, list) = (address(upd.as_mut_ptr())?, address(&raw mut hobs)?);
    // SAFETY: a 32-bit entry of a component at its base; the rest is the
    // caller's contract.
    Error::check(unsafe { call_32bit(entry, upd, list) })?;
    // SAFETY: the FSP wrote the list's address and keeps the list in memory
    // it reserved for good.
    unsafe { HobList::at(hobs as usize) }.map_err(|_| Error::MissingHobs.into())
}
