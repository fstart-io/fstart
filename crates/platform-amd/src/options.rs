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

/// The options' report of a boot from the settings store `nvram`, starting
/// with the console level, which it sets.
///
/// # Safety
/// BSP only, before MP.
pub unsafe fn start(nvram: Option<&'static [u8]>) -> Report {
    let mut options = Report::new();
    if nvram.is_some() {
        let mut level = fstart_log::max_level();
        resolve(
            nvram,
            &fstart_log::option::KNOBS,
            &mut level,
            &mut options,
            |_| Ok(()),
        );
        // SAFETY: the caller's.
        unsafe { fstart_log::set_max_level(level) };
    }
    options
}

/// The ROM view of the settings store `nvram`.
///
/// # Safety
/// `nvram` must lie in a ROM window that stays mapped for the boot.
pub unsafe fn view(nvram: crate::layout::Region) -> &'static [u8] {
    // SAFETY: the caller's.
    unsafe { core::slice::from_raw_parts(nvram.base as *const u8, nvram.size as usize) }
}

/// The settings store `nvram` and the deferred variable buffer of a half or
/// a SoC, for [`hand_off`].
#[cfg(feature = "payload-uefi")]
pub(crate) struct Store {
    /// The ROM window the store is in.
    pub flash: crate::layout::Region,
    /// Bytes of the window the command engine must read the same, that
    /// no other 16 MiB page of the part holds there (a paired SP5 flash
    /// repeats its FFS in both halves, not its reset image).
    pub probe: crate::layout::Region,
    pub nvram: crate::layout::Region,
    pub deferred_buffer: Option<crate::layout::Region>,
}

/// Hand CrabEFI the options' form for its menu and, if the FCH decodes
/// SPI100 at its fixed base, `store` to write them and its other variables.
///
/// # Safety
/// BSP only, from DRAM: CrabEFI takes SPI100 for good and writes only the
/// store's extent.
#[cfg(feature = "payload-uefi")]
pub(crate) unsafe fn hand_off(
    handoff: &mut fstart_payload::Handoff<'_>,
    options: &Report,
    fch: &impl fstart_driver_amd::fch::FchHw,
    clock: fstart_driver_amd::ccx::tsc::Tsc,
    store: Store,
) {
    use fstart_driver_amd::fch::spi::flash::{ERASE_SIZE, Extent, Flash};
    use fstart_driver_amd::fch::{SPI_BASE, lpc, rom3};
    use fstart_driver_amd::window::Window;
    use spin::mutex::{SpinMutex, SpinMutexGuard};
    use tock_registers::interfaces::Readable;
    handoff.settings = Some(settings(options));
    if fch.lpc().at(lpc::SPI_BASE_ADDRESS).read(lpc::SpiBase::BASE) != SPI_BASE >> 8 {
        fstart_log::warn!("options: SPI100 not decoded at its fixed base, settings are volatile");
        return;
    }
    let offset = (store.nvram.base - store.flash.base) as u32;
    let probe_offset = (store.probe.base - store.flash.base) as u32;
    // SAFETY: the caller's: the window maps the probe.
    let expected = unsafe { core::slice::from_raw_parts(store.probe.base as *const u8, 64) };
    // The window shows one 16 MiB page of the part (SPIx5C); whether the
    // command engine is paged as well, the probe tells: try the page's
    // absolute offsets, then the window's.
    let page = u32::from(rom3::rom_page(fch) & 3) * rom3::PAGE_SIZE;
    let mut found = None;
    let candidates = [page, 0];
    for &base in &candidates[..if page == 0 { 1 } else { 2 }] {
        let extent = Extent {
            offset: base + offset,
            size: store.nvram.size as u32,
        };
        // SAFETY: the caller's.
        match unsafe { Flash::new(clock, extent, base + probe_offset, expected) } {
            Ok(flash) if flash.writable() => {
                found = Some(flash);
                break;
            }
            // One candidate: CrabEFI still reads the store it cannot write.
            Ok(flash) if page == 0 => found = Some(flash),
            _ => {}
        }
    }
    // Taken for good: CrabEFI keeps the store for as long as it runs.
    static STORAGE: SpinMutex<Option<FlashStorage>> = SpinMutex::new(None);
    let storage = SpinMutexGuard::leak(STORAGE.lock());
    *storage = found.map(|flash| {
        let writable = flash.writable();
        FlashStorage::new(flash, store.nvram.size as u32, ERASE_SIZE, writable)
    });
    if storage.is_none() {
        fstart_log::error!("options: SPI100 command engine unusable, settings are volatile");
    }
    handoff.variable_storage = storage
        .as_mut()
        .map(|s| s as &mut dyn fstart_payload::crabefi::StorageBackend);
    if handoff.variable_storage.is_some()
        && let Some(deferred) = store.deferred_buffer
    {
        handoff.deferred_buffer = Some(fstart_payload::Range::new(deferred.base, deferred.size));
    }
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

#[cfg(feature = "payload-uefi")]
pub(crate) type FlashStorage = fstart_payload::crabefi::settings::FlashStorage<
    fstart_driver_amd::fch::spi::flash::Flash<fstart_driver_amd::ccx::tsc::Tsc>,
>;

/// Bind a reserved flash extent to CrabEFI. The SPI command engine must
/// read the same FFS bytes as the stage's ROM window before allowing writes.
///
/// # Safety
/// SPI100 must be decoded at its fixed base. The payload owns it exclusively
/// and the caller runs from RAM. The extent is reserved for EFI variables.
#[cfg(feature = "payload-uefi")]
pub(crate) unsafe fn storage(
    clock: fstart_driver_amd::ccx::tsc::Tsc,
    extent: fstart_driver_amd::fch::spi::flash::Extent,
    probe_offset: u32,
    probe: &[u8],
) -> Option<FlashStorage> {
    use fstart_driver_amd::fch::spi::flash::{ERASE_SIZE, Flash};

    // SAFETY: the caller owns the controller and its extent.
    let Ok(flash) = (unsafe { Flash::new(clock, extent, probe_offset, probe) }) else {
        fstart_log::error!("options: SPI100 command engine unusable, settings are volatile");
        return None;
    };
    let writable = flash.writable();
    Some(FlashStorage::new(flash, extent.size, ERASE_SIZE, writable))
}

/// The options' CFR form for the payload's menu.
#[cfg(feature = "payload-uefi")]
pub(crate) fn settings(options: &Report) -> fstart_payload::crabefi::settings::FirmwareSettings {
    fstart_payload::crabefi::settings::FirmwareSettings {
        cfr: fstart_options::cfr::encode(options),
        cmos: None,
    }
}
