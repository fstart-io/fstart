// SPDX-License-Identifier: MIT OR Apache-2.0
//! AMD RO/A/B RW stage helpers: active-slot FFS mounting, verified two-stage
//! hardware FCH SPI lockdown (`RomProtect0..2` + `AltSPICS[PROTECT_LOCK]` +
//! `SPIRestrictedCmd`/`2` + `SPIx00[SpiHostAccessRomEn=0]`), TPM platform
//! hierarchy lockdown, and payload launch via [`fstart_payload::ab::boot`].

extern crate alloc;

use super::{
    AB_NVRAM_OFFSET, AB_NVRAM_SIZE, AB_RO_FLASH_OFFSET, AmdAbContext, BUILD_CAPSULE_TRUST_CERT,
    lower_half_probe,
};
use crate::board::Facts;
use crate::layout::{Layout, Region};
use crate::media::MountError;
use fstart_core::services::boot_media::MemoryMapped;
use fstart_core::services::memory_detect::E820Entry;
use fstart_driver_amd::ccx::tsc::Tsc;
use fstart_driver_amd::fch::spi::ProtectRange;
#[cfg(feature = "payload-uefi")]
use fstart_driver_amd::fch::spi::flash::ERASE_SIZE;
use fstart_driver_amd::fch::spi::flash::{Extent, Flash, SharedFlash};
use fstart_driver_amd::fch::{self, FchHw};
use fstart_ffs::slot_state::SlotLayout;
use fstart_payload::ab::AbLaunchConfig;
#[cfg(feature = "payload-uefi")]
use fstart_stage::slot::rw::GuardedFlash;
#[cfg(feature = "payload-uefi")]
use portable_atomic::{AtomicBool, Ordering};

/// Software write-lock latch paired with `SPIRestrictedCmd` +
/// `SPIx00[SpiHostAccessRomEn=0]` (blocks all SPI writes including `NVRAM`).
#[cfg(feature = "payload-uefi")]
static AMD_GLOBAL_SPI_LOCKED: AtomicBool = AtomicBool::new(false);

/// Non-empty marker published into `ffs_context::set_memory_mapped` so
/// downstream asset/microcode/payload loaders see the active RW slot window.
static AB_ANCHOR_MARKER: [u8; 4] = *b"AMAB";

fn halt() -> ! {
    fstart_log::flush();
    fstart_arch::x86::boot::halt()
}

/// Active RW slot region in CPU physical address space, resolved from RO's
/// handoff (`rom_window_base + active_slot_extent.offset`).
pub(crate) fn active_slot_region(ab: &AmdAbContext) -> Option<(Region, u32)> {
    let extent = ab.session.layout().extent(ab.session.running_slot())?;
    let base = ab
        .tail
        .rom_window_base
        .get()
        .checked_add(u64::from(extent.offset))?;
    Some((Region::new(base, u64::from(extent.size)), extent.offset))
}

/// Read-only view of the shared A/B EFI NVRAM region (`0xf4_0000..0xf8_0000`)
/// through the lower 16 MiB ROM window.
pub(crate) fn ab_nvram_slice(ab: &AmdAbContext) -> Option<&'static [u8]> {
    let addr = ab
        .tail
        .rom_window_base
        .get()
        .checked_add(u64::from(AB_NVRAM_OFFSET))?;
    // SAFETY: lower 16 MiB ROM window is identity-mapped read-only flash.
    Some(unsafe { core::slice::from_raw_parts(addr as *const u8, AB_NVRAM_SIZE as usize) })
}

/// Mount and re-authenticate the active RW slot FFS in DRAM, install the load
/// policy and verified directory context, and publish the active slot window
/// to `ffs_context`.
pub(crate) fn mount_ab_ffs(
    ab: &AmdAbContext,
    e820: &[E820Entry],
    layout: &Layout,
    ffs: Region,
) -> Result<(), MountError> {
    let h = ab.session.handoff();
    fstart_log::info!(
        "amd-ab rw: slot={} fw={} sec={} floor={} trial={} sync={} (RO verify {} ms)",
        ab.session.running_slot().name(),
        h.fw_version.get(),
        h.sec_version.get(),
        h.effective_floor.get(),
        h.trial_active,
        h.sync_pending,
        h.ro_verify_us.get() / 1000,
    );

    crate::media::install_load_policy(e820, layout, ffs)?;

    let size = usize::try_from(ffs.size).map_err(|_| MountError::Size)?;
    // SAFETY: active RW slot inside the identity-mapped lower 16 MiB ROM window.
    let media = unsafe { MemoryMapped::from_raw_addr(ffs.base, size) };
    let auth = ab
        .session
        .authenticate_slot_media(&media, ffs.size)
        .map_err(|_| MountError::Verify)?;

    // SAFETY: DRAM heap is initialized and `auth` was just verified against RO's TrustBlock.
    unsafe { fstart_stage::directory::install_directory_context(&media, *auth.directory()) }
        .map_err(|_| MountError::Mount)?;
    fstart_core::services::ffs_context::set_memory_mapped(&AB_ANCHOR_MARKER, ffs.base, ffs.size);
    Ok(())
}

/// Compute the three 64 KiB-aligned FCH `RomProtect` ranges covering the lower
/// 16 MiB ROM2 window (`0xff00_0000..0x1_0000_0000`):
/// - Slot 0 (`[0, state_base)`): vendor PSP / EFS / ABL partition (immutable).
/// - Slot 1 (`[AB_RO_FLASH_OFFSET, 0x100_0000)`): RO selector image (immutable).
/// - Slot 2 (`[state_base, AB_NVRAM_OFFSET)`): `SLOT_STATE`, `RW_A`, `RW_B`.
fn rom_protect_ranges(layout: SlotLayout) -> Result<[ProtectRange; 3], &'static str> {
    let (state_base, _) = layout.state_sectors();
    if state_base == 0
        || !state_base.is_multiple_of(0x1_0000)
        || state_base >= AB_NVRAM_OFFSET
        || !AB_NVRAM_OFFSET.is_multiple_of(0x1_0000)
        || !AB_RO_FLASH_OFFSET.is_multiple_of(0x1_0000)
    {
        return Err("unaligned RomProtect bounds");
    }
    let rom2 = fstart_amdfw_format::ROM2_BASE as u32;
    Ok([
        ProtectRange {
            base: rom2,
            size_64k: (state_base / 0x1_0000) as u16,
            read: false,
            write: true,
        },
        ProtectRange {
            base: rom2 + AB_RO_FLASH_OFFSET,
            size_64k: ((0x100_0000 - AB_RO_FLASH_OFFSET) / 0x1_0000) as u16,
            read: false,
            write: true,
        },
        ProtectRange {
            base: rom2 + state_base,
            size_64k: ((AB_NVRAM_OFFSET - state_base) / 0x1_0000) as u16,
            read: false,
            write: true,
        },
    ])
}

/// Stage 1A (UEFI): always program and verify `RomProtect0` (PSP) and
/// `RomProtect1` (RO) before CrabEFI runs.
#[cfg(feature = "payload-uefi")]
fn protect_immutable_regions<H: FchHw>(fch: &H, layout: SlotLayout) -> Result<(), &'static str> {
    let [psp, ro, _] = rom_protect_ranges(layout)?;
    fch::spi::protect(fch, 0, &psp);
    if !fch::spi::verify_protect(fch, 0, &psp) {
        return Err("RomProtect0 (PSP) verify failed");
    }
    fch::spi::protect(fch, 1, &ro);
    if !fch::spi::verify_protect(fch, 1, &ro) {
        return Err("RomProtect1 (RO) verify failed");
    }
    Ok(())
}

/// Stage 1B: program and verify `RomProtect0..2` (`PSP`, `RO`, `SLOT_STATE` +
/// `RW_A` + `RW_B`) and latch `AltSPICS[PROTECT_EN0 | PROTECT_LOCK]`.
fn protect_ab_slots_and_lock_ranges<H: FchHw>(
    fch: &H,
    layout: SlotLayout,
) -> Result<(), &'static str> {
    let ranges = rom_protect_ranges(layout)?;
    for (slot, range) in ranges.iter().enumerate() {
        fch::spi::protect(fch, slot as u8, range);
        if !fch::spi::verify_protect(fch, slot as u8, range) {
            return Err("RomProtect verify failed");
        }
    }
    fch::spi::lock(fch);
    if !fch::spi::verify_lock(fch) {
        return Err("AltSPICS PROTECT_LOCK verify failed");
    }
    Ok(())
}

/// Stage 2 (unconditional pre-boot lockdown): ensure `RomProtect0..2` +
/// `PROTECT_LOCK` are programmed and verified, then engage and verify global
/// SPI100 write restriction (`SPIRestrictedCmd`/`SPIRestrictedCmd2` +
/// `SPIx00[SpiHostAccessRomEn=0, SpiAccessMacRomEn=0]`).
pub(crate) fn finalize_fch_flash_lock<H: FchHw>(
    fch: &H,
    layout: SlotLayout,
) -> Result<(), &'static str> {
    let ranges = rom_protect_ranges(layout)?;
    let ranges_ok = ranges
        .iter()
        .enumerate()
        .all(|(slot, range)| fch::spi::verify_protect(fch, slot as u8, range));
    let already_locked =
        ranges_ok && fch::spi::verify_lock(fch) && fch::spi::verify_writes_restricted(fch);
    if already_locked {
        #[cfg(feature = "payload-uefi")]
        AMD_GLOBAL_SPI_LOCKED.store(true, Ordering::Release);
        return Ok(());
    }

    if !fch::spi::verify_lock(fch) {
        protect_ab_slots_and_lock_ranges(fch, layout)?;
    } else if !ranges_ok {
        return Err("RomProtect locked with unexpected ranges");
    }

    fch::spi::restrict_writes(fch)?;
    #[cfg(feature = "payload-uefi")]
    AMD_GLOBAL_SPI_LOCKED.store(true, Ordering::Release);

    let (state_base, _) = layout.state_sectors();
    fstart_log::info!(
        "amd-ab rw: FCH SPI finalized & verified (PSP=0..{:#x} AB={:#x}..{:#x} RO={:#x}..0x1000000 + PROTECT_LOCK + SPIRestrictedCmd + HostRomEn=0)",
        state_base,
        state_base,
        AB_NVRAM_OFFSET,
        AB_RO_FLASH_OFFSET,
    );
    Ok(())
}

/// Ensure the discrete TPM 2.0 platform hierarchy (`TPM_RH_PLATFORM`) is locked
/// before handing off to any payload or OS whenever RO interacted with a TPM.
fn ensure_tpm_platform_locked(ab: &AmdAbContext) -> Result<(), &'static str> {
    if ab.session.handoff().tpm_present == 0 {
        return Ok(());
    }
    if fstart_tcg::platform_hierarchy_locked() {
        fstart_log::info!("amd-ab rw: TPM platform hierarchy already locked (via fstart-tcg)");
        return Ok(());
    }
    if fstart_tcg::log().is_some() {
        fstart_tcg::lock().map_err(|_| "TPM platform hierarchy lock failed")?;
        fstart_log::info!("amd-ab rw: TPM platform hierarchy locked (via fstart-tcg)");
        return Ok(());
    }

    use fstart_driver_tpm::tis::{self, Tis};
    use fstart_driver_tpm::tpm20;

    // SAFETY: RO probed the discrete FIFO TPM at 0xfed4_0000; fstart_tcg is inactive.
    let mut tis = unsafe { Tis::new(tis::BASE, fstart_arch::x86::Udelay) };
    if tis.probe().is_none() || tis.is_crb() {
        fstart_log::error!("amd-ab rw: TPM missing when locking platform hierarchy");
        return Err("TPM missing at platform lock");
    }
    tpm20::lock_platform_hierarchy(&mut tis).map_err(|_| "TPM platform hierarchy lock failed")?;
    fstart_log::info!("amd-ab rw: TPM platform hierarchy locked (direct TIS)");
    Ok(())
}

/// Prepare shared SPI100 access, engage Stage 1A hardware protection + TPM
/// platform lock, and hand off to [`fstart_payload::ab::boot`].
pub(crate) fn launch_ab<H: FchHw + Sync>(
    ab: &AmdAbContext,
    #[allow(unused_mut)] mut payload_handoff: fstart_payload::Handoff<'_>,
    fch: &H,
    timer: Tsc,
    board: &Facts,
    #[allow(unused_variables)] options: &fstart_options::Report,
) -> ! {
    let Some(ab_cfg) = board.ab_update else {
        fstart_log::error!("amd-ab rw: board has no AB_UPDATE policy");
        halt();
    };
    let layout = ab.session.layout();
    let (state_base, _) = layout.state_sectors();

    #[cfg(feature = "fail-trial")]
    if ab.session.trial().trial_active {
        fstart_log::warn!("amd-ab rw: simulating broken trial before confirmation -> cold reset");
        fstart_log::flush();
        fstart_arch::x86::boot::full_reset();
    }

    let (probe_off, probe_bytes) = lower_half_probe(layout, ab.tail.rom_window_base.get());
    let rw_extent = Extent {
        offset: state_base,
        size: AB_RO_FLASH_OFFSET - state_base,
    };

    static mut SHARED_FLASH: Option<SharedFlash<Tsc>> = None;
    // SAFETY: BSP-only at payload handoff; SPI100 is owned exclusively from here on.
    let shared_slot = unsafe { &mut *core::ptr::addr_of_mut!(SHARED_FLASH) };
    let shared_flash = match unsafe { Flash::new(timer, rw_extent, probe_off, &probe_bytes) } {
        Ok(flash) => shared_slot.insert(SharedFlash::new(flash)),
        Err(_) => {
            fstart_log::error!("amd-ab rw: SPI100 command engine unavailable");
            halt();
        }
    };

    #[cfg(feature = "payload-uefi")]
    let mut varstore = {
        let Ok(nvram_sub) = shared_flash.subregion(Extent {
            offset: AB_NVRAM_OFFSET,
            size: AB_NVRAM_SIZE,
        }) else {
            fstart_log::error!("amd-ab rw: NVRAM subregion bounds error");
            halt();
        };
        fstart_payload::crabefi::settings::FlashStorage::new(
            GuardedFlash::new(nvram_sub, &AMD_GLOBAL_SPI_LOCKED),
            AB_NVRAM_SIZE,
            ERASE_SIZE,
            shared_flash.writable(),
        )
    };

    #[cfg(feature = "payload-uefi")]
    let mut payload_pre_launch = payload_handoff.pre_launch_hook.take();
    #[cfg(feature = "payload-uefi")]
    let payload_handoff = {
        if let Err(what) = protect_immutable_regions(fch, layout) {
            fstart_log::error!("amd-ab rw: immutable SPI protect failed ({})", what);
            halt();
        }
        if let Err(what) = ensure_tpm_platform_locked(ab) {
            fstart_log::error!("amd-ab rw: {} — halting", what);
            halt();
        }
        fstart_payload::Handoff {
            description: payload_handoff.description,
            placement: payload_handoff.placement,
            peripherals: payload_handoff.peripherals,
            variable_storage: Some(&mut varstore),
            deferred_buffer: None,
            runtime_reset: payload_handoff.runtime_reset,
            settings: Some(crate::options::settings(options)),
            boot_policy: payload_handoff.boot_policy,
            capsule_backend: None,
            post_capsule_lock: None,
            pre_boot_lock: None,
            pre_launch_hook: payload_pre_launch
                .as_mut()
                .map(|h| &mut **h as &mut dyn FnMut() -> Result<(), &'static str>),
        }
    };

    let trust_certs: alloc::vec::Vec<&[u8]> = ab_cfg
        .capsule_trust_certs
        .iter()
        .copied()
        .chain(BUILD_CAPSULE_TRUST_CERT)
        .collect();

    fstart_payload::ab::boot(
        &ab.session,
        payload_handoff,
        AbLaunchConfig {
            label: "amd-ab rw",
            flash_capacity: AB_NVRAM_OFFSET,
            ab_flash_base: state_base,
            firmware_guid: ab_cfg.firmware_guid,
            lowest_supported_version: ab_cfg.lowest_supported_version,
            trust_certs: &trust_certs,
            make_flash: || {
                shared_flash
                    .subregion(Extent {
                        offset: state_base,
                        size: AB_NVRAM_OFFSET - state_base,
                    })
                    .map_err(|_| {
                        fstart_log::error!("amd-ab rw: A/B subregion bounds error");
                    })
            },
            lock_ab: || {
                protect_ab_slots_and_lock_ranges(fch, layout).map_err(|what| {
                    fstart_log::error!("amd-ab rw: post-capsule RomProtect lock failed ({})", what);
                })?;
                fstart_log::info!(
                    "amd-ab rw: post-capsule lock engaged (RomProtect0..2 + PROTECT_LOCK)"
                );
                Ok(())
            },
            lock_all: || {
                finalize_fch_flash_lock(fch, layout).map_err(|what| {
                    fstart_log::error!("amd-ab rw: pre-boot SPI lockdown failed ({})", what);
                })?;
                ensure_tpm_platform_locked(ab).map_err(|what| {
                    fstart_log::error!("amd-ab rw: {} — halting", what);
                })
            },
            _flash: core::marker::PhantomData,
        },
    )
}
