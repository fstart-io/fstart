// SPDX-License-Identifier: MIT OR Apache-2.0
//! The lock of the boot flash, for a SoC whose flash is all in
//! [`Layout::flash`](crate::layout::Layout::flash): before the payload
//! everything but the settings store, which the payload writes, and that
//! before the OS. A SoC offers it with [`DieSoc::flash_options`].
#[cfg(all(feature = "bundle", target_os = "none"))]
use super::{Ctx, DieSoc};
#[cfg(all(feature = "bundle", target_os = "none"))]
use crate::layout::Region;
#[cfg(all(feature = "bundle", target_os = "none"))]
use fstart_driver_amd::{
    ccx::tsc::Tsc,
    fch::{
        FchHw,
        spi::protect::{self, Range},
    },
};
use fstart_options::{Kind, Knob, Meta, OptionSet};

/// What the user may change in the payload's settings menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// Only SMM writes the boot flash once the OS runs. Off, the OS can
    /// update the firmware, and so can whoever controls the OS.
    pub lock_flash: bool,
}

pub static OPTIONS: OptionSet<Options> = OptionSet {
    knobs: &[Knob::new(
        Meta {
            key: "lock_flash",
            form: "Security",
            label: "Lock the firmware flash",
            help: "Keep the OS from writing the firmware flash. Turn off to update the firmware from the OS.",
            kind: Kind::Bool,
        },
        |options| options.lock_flash as u32,
        |options, value| options.lock_flash = value != 0,
    )],
    board: Options { lock_flash: true },
};

/// Lock the flash as the user wants it, but for the settings store if the
/// payload writes it (`store_open`). Returns what locks that before the OS.
#[cfg(all(feature = "bundle", target_os = "none"))]
pub(super) fn before_payload<S: DieSoc>(
    ctx: &Ctx<'_, S>,
    store_open: bool,
) -> Result<Option<fn()>, &'static str> {
    match S::flash_options(ctx.config) {
        None => Ok(None),
        Some(Options { lock_flash: false }) => {
            fstart_log::warn!("{}: the OS can write the boot flash", S::NAME);
            Ok(None)
        }
        Some(Options { lock_flash: true }) => lock::<S>(&ctx.hw.fch, store_open),
    }
}

#[cfg(all(feature = "bundle", target_os = "none"))]
fn lock<S: DieSoc>(fch: &impl FchHw, store_open: bool) -> Result<Option<fn()>, &'static str> {
    let flash = S::LAYOUT.flash;
    if store_open && let Some(store) = S::NVRAM {
        let beside = [
            range(flash.base, store.base)?,
            range(store.end(), flash.end())?,
        ];
        // An error now, not in front of the OS.
        range(store.base, store.end())?;
        protect::protect(fch, &beside)?;
        fstart_log::info!("flash: locked but for the settings");
        return Ok(Some(close_store::<S>));
    }
    let whole = range(flash.base, flash.end())?;
    protect::protect(fch, &[whole])?;
    protect::close(fch, whole)?;
    fstart_log::info!("flash: locked");
    Ok(None)
}

/// Protect the settings store too, the last thing before the OS.
#[cfg(all(feature = "bundle", target_os = "none"))]
fn close_store<S: DieSoc>() {
    // SAFETY: the payload is done with the FCH and its flash.
    let fch =
        unsafe { fstart_driver_amd::fch::Native::new(Tsc::native(&crate::silicon::hw::msr())) };
    let closed = (S::NVRAM.ok_or("no settings store"))
        .and_then(|Region { base, size }| range(base, base + size))
        .and_then(|store| protect::close(&fch, store));
    if let Err(what) = closed {
        fstart_log::error!("flash: {}", what);
    }
}

#[cfg(all(feature = "bundle", target_os = "none"))]
fn range(start: u64, end: u64) -> Result<Range, &'static str> {
    u32::try_from(start)
        .ok()
        .zip(u32::try_from(end - start).ok())
        .and_then(|(start, size)| Range::new(start, size))
        .ok_or("the flash's layout doesn't fit its protection")
}
