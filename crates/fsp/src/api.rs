// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FSP calls after FSP-T. Every one may ask for a reset ([`Error`]).

use crate::{Component, Error, ImageError, Kind, hob::HobList};
use core::marker::PhantomData;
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

/// `FSP_INIT_PHASE` values.
#[derive(Clone, Copy)]
#[repr(u32)]
enum Phase {
    AfterPciEnumeration = 0x20,
    ReadyToBoot = 0x40,
    EndOfFirmware = 0xf0,
}

/// FSP-S has initialized the silicon; PCI is not enumerated yet.
pub struct Initialized;
/// PCI is enumerated and the FSP has been told.
pub struct PciEnumerated;
/// The FSP did its last work before the payload.
pub struct ReadyToBoot;

/// FSP-S after `FspSiliconInit`, in phase `S`.
#[must_use = "the FSP must be told about every later boot phase"]
pub struct Silicon<S = Initialized> {
    notify: u32,
    _state: PhantomData<S>,
}

impl Silicon {
    /// `FspSiliconInit` with the configuration `upd`.
    ///
    /// # Safety
    /// As [`memory_init`], for FSP-S, on a DRAM stack. The component must
    /// stay in place and unchanged for as long as the result is used.
    pub unsafe fn init(fsp_s: &Component<'_>, upd: &mut [u8]) -> Result<Self, CallError> {
        // Only FSP-S has a notify entry.
        let (notify, entry) = (fsp_s.notify_phase()?, fsp_s.entry_point()?);
        in_place(fsp_s)?;
        let upd = address(upd.as_mut_ptr())?;
        // SAFETY: a 32-bit entry of a component at its base; the rest is the
        // caller's contract.
        Error::check(unsafe { call_32bit(entry, upd, 0) })?;
        Ok(Self {
            notify,
            _state: PhantomData,
        })
    }

    /// Tell the FSP that PCI is enumerated, before any option ROM runs.
    pub fn pci_enumerated(self) -> Result<Silicon<PciEnumerated>, CallError> {
        self.notify(Phase::AfterPciEnumeration)
    }
}

impl Silicon<PciEnumerated> {
    /// The devices are set up and the payload is next.
    pub fn ready_to_boot(self) -> Result<Silicon<ReadyToBoot>, CallError> {
        self.notify(Phase::ReadyToBoot)
    }
}

impl Silicon<ReadyToBoot> {
    /// The firmware is done with the hardware: the FSP locks what is left.
    pub fn end_of_firmware(self) -> Result<(), CallError> {
        self.notify::<()>(Phase::EndOfFirmware).map(|_| ())
    }
}

/// Dynamic lifecycle holder for [`Silicon`] inside a stateful driver.
#[derive(Default)]
pub enum SiliconState {
    #[default]
    Off,
    Initialized(Silicon),
    PciEnumerated(Silicon<PciEnumerated>),
}

impl SiliconState {
    pub fn set_initialized(&mut self, silicon: Silicon) {
        *self = Self::Initialized(silicon);
    }

    pub fn take_initialized(&mut self) -> Option<Silicon> {
        match core::mem::replace(self, Self::Off) {
            Self::Initialized(silicon) => Some(silicon),
            other => {
                *self = other;
                None
            }
        }
    }

    pub fn set_pci_enumerated(&mut self, silicon: Silicon<PciEnumerated>) {
        *self = Self::PciEnumerated(silicon);
    }

    pub fn take_pci_enumerated(&mut self) -> Option<Silicon<PciEnumerated>> {
        match core::mem::replace(self, Self::Off) {
            Self::PciEnumerated(silicon) => Some(silicon),
            other => {
                *self = other;
                None
            }
        }
    }
}

impl<S> Silicon<S> {
    fn notify<T>(self, phase: Phase) -> Result<Silicon<T>, CallError> {
        let parameters = phase as u32;
        let parameters = address(&raw const parameters)?;
        // SAFETY: `init` established the component and its entry, and its
        // caller keeps it in place.
        Error::check(unsafe { call_32bit(self.notify, parameters, 0) })?;
        Ok(Silicon {
            notify: self.notify,
            _state: PhantomData,
        })
    }
}
