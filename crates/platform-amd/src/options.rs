// SPDX-License-Identifier: MIT OR Apache-2.0
//! The options the user may override (`fstart_options`), for every SoC:
//! the overrides in the SoC's settings store, applied over the board's
//! values ([`resolve`]). The store is CrabEFI's EFI variable store, which
//! its menu writes. Every payload's boot reads it; only the UEFI payload
//! can change it. A SoC without a store gets the board's values.

use fstart_options::varstore::VarstoreOptions;
use fstart_options::{Knob, Report, Source};

/// The overrides stored in `nvram`, the ROM view of the settings store.
pub fn source(nvram: Option<&'static [u8]>) -> impl Source {
    nvram.map(VarstoreOptions::new)
}

/// [`fstart_options::resolve_checked`] from the settings store, logged.
pub fn resolve<C: Clone>(
    nvram: Option<&'static [u8]>,
    knobs: &'static [Knob<C>],
    config: &mut C,
    report: &mut Report,
    check: impl FnOnce(&C) -> Result<(), &'static str>,
) {
    fstart_log::option::resolve_into(knobs, &source(nvram), config, report, check);
}

#[cfg(all(feature = "bundle", target_os = "none", feature = "payload-uefi"))]
pub(crate) type Storage = &'static mut dyn fstart_payload::crabefi::StorageBackend;

/// Bind a reserved flash extent to CrabEFI. The SPI command engine must
/// read the same FFS bytes as the stage's ROM window before allowing writes.
/// `request` is the page of the requests to the SMM handler, on a boot that
/// locks the flash: the handler writes the extent from then on.
///
/// # Safety
/// SPI100 must be decoded at its fixed base. The payload owns it exclusively
/// and the caller runs from RAM. The extent is reserved for EFI variables.
/// `request` is a page of identity-mapped RAM outside SMRAM, reserved for good
/// and for nothing else, and the installed SMM handler was given it.
#[cfg(all(feature = "bundle", target_os = "none", feature = "payload-uefi"))]
pub(crate) unsafe fn storage(
    clock: fstart_driver_amd::ccx::tsc::Tsc,
    sharing: fstart_driver_amd::fch::spi::Sharing,
    extent: fstart_driver_amd::fch::spi::flash::Extent,
    probe_offset: u32,
    probe: &[u8],
    request: Option<u64>,
) -> Option<Storage> {
    use crate::smm::store;
    use alloc::boxed::Box;
    use fstart_driver_amd::fch::spi::flash::{ERASE_SIZE, Flash};
    use fstart_payload::crabefi::settings::FlashStorage;

    // SAFETY: the caller owns the controller and its extent.
    let Ok(flash) = (unsafe { Flash::new(clock, sharing, extent, probe_offset, probe) }) else {
        fstart_log::error!("options: SPI100 command engine unusable, settings are volatile");
        return None;
    };
    let writable = flash.writable();
    // Leaked: the payload keeps the store for as long as it runs.
    Some(match request {
        None => Box::leak(Box::new(FlashStorage::new(
            flash,
            extent.size,
            ERASE_SIZE,
            writable,
        ))),
        Some(request) => {
            let store = store::Store {
                flash,
                // SAFETY: the caller's contract.
                request: unsafe { store::request(request) },
                timer: clock,
            };
            Box::leak(Box::new(FlashStorage::new(
                store,
                extent.size,
                ERASE_SIZE,
                writable,
            )))
        }
    })
}

/// The options' CFR form for the payload's menu.
#[cfg(all(feature = "bundle", target_os = "none", feature = "payload-uefi"))]
pub(crate) fn settings(options: &Report) -> fstart_payload::crabefi::settings::FirmwareSettings {
    fstart_payload::crabefi::settings::FirmwareSettings {
        cfr: fstart_options::cfr::encode(options),
        cmos: None,
    }
}

/// Bind `storage` (and the deferred variable buffer) to the payload's
/// CrabEFI variable storage and attach the options' form. Without storage
/// the variables stay volatile.
#[cfg(all(feature = "bundle", target_os = "none", feature = "payload-uefi"))]
pub(crate) fn hand_off(
    handoff: &mut fstart_payload::Handoff<'_>,
    storage: Option<Storage>,
    deferred: Option<crate::layout::Region>,
    options: &Report,
) {
    handoff.uefi.settings = Some(settings(options));
    handoff.uefi.variable_storage = storage.map(|storage| storage as _);
    if handoff.uefi.variable_storage.is_some()
        && let Some(deferred) = deferred
    {
        handoff.uefi.deferred_buffer =
            Some(fstart_payload::Range::new(deferred.base, deferred.size));
    }
}

/// The settings store of `nvram` in the flash window at `flash_base`, if
/// SPI100 is decoded at its fixed base and reads the FFS window `ffs` as
/// the ROM window shows it.
///
/// # Safety
/// - BSP only, running from DRAM, handing exclusive ownership of the SPI100
///   command engine to the payload.
/// - `nvram` is reserved for EFI variable storage and lies within the flash
///   window starting at `flash_base`.
/// - `ffs` is mapped read-only in the ROM window at `ffs.base` for at least
///   64 bytes and lies within the flash window starting at `flash_base`.
#[cfg(all(feature = "bundle", target_os = "none", feature = "payload-uefi"))]
pub(crate) unsafe fn spi_store(
    fch: &impl fstart_driver_amd::fch::FchHw,
    clock: fstart_driver_amd::ccx::tsc::Tsc,
    sharing: fstart_driver_amd::fch::spi::Sharing,
    nvram: crate::layout::Region,
    ffs: crate::layout::Region,
    flash_base: u64,
) -> Option<Storage> {
    use fstart_driver_amd::fch::{SPI_BASE, lpc, spi::flash::Extent};
    use fstart_driver_amd::window::Window;
    use tock_registers::interfaces::Readable;

    let base = fch.lpc().at(lpc::SPI_BASE_ADDRESS).read(lpc::SpiBase::BASE);
    if base != SPI_BASE >> 8 {
        fstart_log::warn!("options: SPI100 not decoded at its fixed base, settings are volatile");
        return None;
    }
    if ffs.size < 64 {
        return None;
    }
    let extent = Extent {
        offset: u32::try_from(nvram.base.checked_sub(flash_base)?).ok()?,
        size: u32::try_from(nvram.size).ok()?,
    };
    let ffs_offset = u32::try_from(ffs.base.checked_sub(flash_base)?).ok()?;
    // SAFETY: caller guarantees `ffs` is mapped for at least 64 bytes and
    // hands exclusive SPI100 ownership to CrabEFI from DRAM for `extent`.
    unsafe {
        let probe = core::slice::from_raw_parts(ffs.base as *const u8, 64);
        storage(clock, sharing, extent, ffs_offset, probe, None)
    }
}
