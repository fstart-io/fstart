// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel XIP RO/A/B ramstage finalization: trial confirmation, peer slot sync,
//! and verified Bay Trail SPI hardware lockdown (`PR0..PR3` + `FLOCKDN` +
//! `BCR.LE`/`BCR.EISS`/`BCR.WPD=0` + `RCBA.GCS.BILD`).

use super::handoff::IntelAbStoreHandoff;
use crate::facts::AbConfig;
use fstart_core::services::ServiceError;
use fstart_driver_intel::baytrail::spi::{
    BaytrailSpi, MAX_PROTECTED_RANGES, ProtectedRange, SECTOR_SIZE, lock_and_verify,
    program_protected_ranges,
};
use fstart_ffs::slot_state::{SlotLayout, confirm_trial_and_sync};
use zerocopy::FromBytes;

/// Read and validate [`IntelAbStoreHandoff`] persisted by `romstage` in `store`.
/// Returns `Ok(None)` on regular (non-A/B) boots where no `SLOT_HANDOFF` entry exists.
/// Verifies that the RO-provided slot layout and active slot bounds match the
/// BIOS geometry and the postcar boot-media window.
pub(crate) fn read_store_handoff(
    store: &fstart_store::Store,
    firmware_base: u64,
    bios_size: u32,
    boot_media_base: u64,
    boot_media_size: usize,
) -> Result<Option<IntelAbStoreHandoff>, ServiceError> {
    let Some(entry) = store.find(fstart_store::tag::SLOT_HANDOFF) else {
        return Ok(None);
    };
    if entry.len() < core::mem::size_of::<IntelAbStoreHandoff>() {
        return Err(ServiceError::InvalidParam);
    }
    let addr = store.address(&entry);
    // SAFETY: `entry` is a valid DRAM range inside `store`.
    let bytes = unsafe {
        core::slice::from_raw_parts(
            addr as *const u8,
            core::mem::size_of::<IntelAbStoreHandoff>(),
        )
    };
    let handoff =
        IntelAbStoreHandoff::read_from_bytes(bytes).map_err(|_| ServiceError::InvalidParam)?;
    if !handoff.valid(firmware_base, bios_size) {
        return Err(ServiceError::InvalidParam);
    }
    if handoff.slot_mmio_base.get() != boot_media_base
        || handoff.slot_size.get() as usize != boot_media_size
    {
        fstart_log::error!(
            "intel-ab rw: postcar boot media ({:#x}+{:#x}) != store handoff ({:#x}+{:#x})",
            boot_media_base,
            boot_media_size,
            handoff.slot_mmio_base.get(),
            handoff.slot_size.get(),
        );
        return Err(ServiceError::InvalidParam);
    }
    Ok(Some(handoff))
}

/// Build the Bay Trail SPI Protected Ranges (`PR0..PR3`) directly from RO's
/// handoff (`layout` + `ro_size`) so RW binaries never depend on compiled-in
/// flash slot offsets:
/// - `PR0`: immutable RO bank (`[bios_size - ro_size .. bios_size)`)
/// - `PR1`: `SLOT_STATE` ping-pong journal sectors
/// - `PR2`: `RW_A`
/// - `PR3`: `RW_B` (or zeroed unused entry in `RoA`)
fn baytrail_protected_ranges(
    layout: SlotLayout,
    bios_size: u32,
    ro_size: u32,
) -> [ProtectedRange; 4] {
    let ro_offset = bios_size - ro_size;
    let (s0, s1) = layout.state_sectors();
    let state_min = s0.min(s1);
    let state_max_end = s0.max(s1).saturating_add(SECTOR_SIZE);
    let slot_a = layout.extent(fstart_ffs::slot_state::Slot::A);
    let slot_b = layout.extent(fstart_ffs::slot_state::Slot::B);
    [
        ProtectedRange {
            bios_offset: ro_offset,
            size: ro_size,
        },
        ProtectedRange {
            bios_offset: state_min,
            size: state_max_end.saturating_sub(state_min),
        },
        ProtectedRange {
            bios_offset: slot_a.map_or(0, |e| e.offset),
            size: slot_a.map_or(0, |e| e.size),
        },
        ProtectedRange {
            bios_offset: slot_b.map_or(0, |e| e.offset),
            size: slot_b.map_or(0, |e| e.size),
        },
    ]
}

/// Confirm any active trial (and sync peer slot if required by rollback floor),
/// then program `PR0..PR3` BEFORE `southbridge.finalize_init()` sets `FLOCKDN`.
///
/// Returns the encoded `PR0..PR4` words so [`finish_lockdown`] can verify
/// hardware readback after `finalize_init()`.
pub(crate) fn confirm_and_program_pr(
    store: &fstart_store::Store,
    firmware_base: u64,
    ab: &AbConfig,
    bios_size: u32,
    boot_media_base: u64,
    boot_media_size: usize,
) -> Result<Option<[u32; MAX_PROTECTED_RANGES]>, ServiceError> {
    let Some(h) = read_store_handoff(
        store,
        firmware_base,
        bios_size,
        boot_media_base,
        boot_media_size,
    )?
    else {
        return Ok(None);
    };
    let Some(mut trial) = h.slot.trial_confirm(h.tpm_present != 0, h.tpm_floor.get()) else {
        fstart_log::error!("intel-ab rw: invalid ActiveSlotHandoff");
        return Err(ServiceError::InvalidParam);
    };

    fstart_log::info!(
        "intel-ab rw: slot={} fw={} sec={} floor={} trial={} sync={} (RO verify {} ms)",
        trial.running_slot.name(),
        trial.running_fw_version,
        trial.running_sec_version,
        trial.effective_floor,
        u8::from(trial.trial_active),
        u8::from(trial.sync_pending),
        h.ro_verify_us.get() / 1000,
    );

    if ab.fail_trial_before_confirm && trial.trial_active {
        fstart_log::warn!("intel-ab rw: fail-trial active -> cold reset before confirmation");
        fstart_log::flush();
        fstart_arch::x86::boot::system_reset(true);
    }

    let bios_flash_offset = h.bios_flash_offset.get();
    let ro_size = h.ro_size.get();
    let ro_offset = bios_size - ro_size;

    // Open a bounded SPI handle covering only the RW half `[0 .. ro_offset)`:
    // immutable RO `[ro_offset .. bios_size)` is strictly out of bounds.
    let mut spi = BaytrailSpi::new(bios_flash_offset, 0, ro_offset)?;
    let modified = confirm_trial_and_sync(&mut spi, &mut trial)?;
    if modified {
        fstart_log::info!(
            "intel-ab rw: confirmed slot {} (fw={}, sec={}) in SLOT_STATE",
            trial.running_slot.name(),
            trial.running_fw_version,
            trial.running_sec_version,
        );
    }

    let ranges = baytrail_protected_ranges(trial.layout, bios_size, ro_size);
    let encoded = program_protected_ranges(bios_flash_offset, &ranges)?;
    fstart_log::info!(
        "intel-ab rw: programmed PR0..PR3 = [{:#010x}, {:#010x}, {:#010x}, {:#010x}]",
        encoded[0],
        encoded[1],
        encoded[2],
        encoded[3],
    );
    Ok(Some(encoded))
}

/// Complete Bay Trail SPI lockdown (`BCR.WPD=0/LE=1/EISS=1`, `HSFS.FLOCKDN=1`,
/// `RCBA.GCS.BILD=1`) and verify hardware readback of every lock bit and `PR0..PR4`.
pub(crate) fn finish_lockdown(
    expected_prs: &[u32; MAX_PROTECTED_RANGES],
) -> Result<(), ServiceError> {
    lock_and_verify(expected_prs)?;
    fstart_log::info!(
        "intel-ab rw: SPI lockdown verified (FLOCKDN=1, BCR.LE=1/EISS=1/WPD=0, GCS.BILD=1, PR0..PR3 locked)"
    );
    Ok(())
}

/// Boot CrabEFI with a bounded `FstartCapsuleBackend` over Bay Trail SPI and
/// deferred hardware lockdown (`post_capsule_lock` + `pre_boot_lock`), so
/// Capsule-on-Disk updates can flash the inactive slot before `PR0..PR3` +
/// `FLOCKDN` are engaged prior to third-party EFI execution.
#[cfg(feature = "payload-uefi-basic")]
pub(crate) fn boot_uefi_with_capsule(
    handoff: fstart_payload::Handoff<'_>,
    h: &IntelAbStoreHandoff,
    ab: &AbConfig,
    bios_size: u32,
    lock_deferred_spi: &(dyn Fn() + Sync),
) -> ! {
    use core::sync::atomic::{AtomicBool, Ordering};
    use fstart_core::ffs::trust::TrustBlock;
    use fstart_core::services::FlashRegion;
    use fstart_payload::crabefi::FirmwareInfo;
    use fstart_payload::crabefi::capsule::{CapsuleConfig, FstartCapsuleBackend};

    static SPI_LOCKED: AtomicBool = AtomicBool::new(false);

    struct GuardedSpi {
        inner: BaytrailSpi,
    }

    impl FlashRegion for GuardedSpi {
        fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), ServiceError> {
            self.inner.read(offset, bytes)
        }

        fn program(&mut self, offset: u32, bytes: &[u8]) -> Result<(), ServiceError> {
            if SPI_LOCKED.load(Ordering::Acquire) {
                return Err(ServiceError::IoError);
            }
            self.inner.program(offset, bytes)
        }

        fn erase(&mut self, offset: u32, length: u32) -> Result<(), ServiceError> {
            if SPI_LOCKED.load(Ordering::Acquire) {
                return Err(ServiceError::IoError);
            }
            self.inner.erase(offset, length)
        }
    }

    let Some(trust) = TrustBlock::parse(&h.trust_bytes) else {
        fstart_log::error!("intel-ab rw: invalid TrustBlock in handoff");
        fstart_arch::x86::boot::halt();
    };
    let Some(slot) = h.slot.trial_confirm(h.tpm_present != 0, h.tpm_floor.get()) else {
        fstart_log::error!("intel-ab rw: invalid ActiveSlotHandoff");
        fstart_arch::x86::boot::halt();
    };

    fstart_log::info!(
        "intel-ab rw: slot={} fw={} sec={} floor={} trial={} sync={} (RO verify {} ms)",
        slot.running_slot.name(),
        slot.running_fw_version,
        slot.running_sec_version,
        slot.effective_floor,
        u8::from(slot.trial_active),
        u8::from(slot.sync_pending),
        h.ro_verify_us.get() / 1000,
    );

    if ab.fail_trial_before_confirm && slot.trial_active {
        fstart_log::warn!("intel-ab rw: fail-trial active -> cold reset before confirmation");
        fstart_log::flush();
        fstart_arch::x86::boot::system_reset(true);
    }

    let bios_flash_offset = h.bios_flash_offset.get();
    let ro_size = h.ro_size.get();
    let ro_offset = bios_size - ro_size;
    let Ok(spi) = BaytrailSpi::new(bios_flash_offset, 0, ro_offset) else {
        fstart_log::error!("intel-ab rw: BaytrailSpi init failed");
        fstart_arch::x86::boot::halt();
    };

    let engage_lock = || -> Result<(), ()> {
        if SPI_LOCKED.load(Ordering::Acquire) {
            return Ok(());
        }
        let ranges = baytrail_protected_ranges(slot.layout, bios_size, ro_size);
        let encoded = program_protected_ranges(bios_flash_offset, &ranges).map_err(|err| {
            fstart_log::error!("intel-ab rw: program PR0..PR3 failed ({:?})", err);
        })?;
        lock_deferred_spi();
        finish_lockdown(&encoded).map_err(|err| {
            fstart_log::error!("intel-ab rw: SPI lockdown verification failed ({:?})", err);
        })?;
        SPI_LOCKED.store(true, Ordering::Release);
        Ok(())
    };

    let fw_size = slot.layout.extent(slot.running_slot).map_or(0, |e| e.size);
    let trust_certs: [&[u8]; 0] = [];
    let mut capsule_backend = match FstartCapsuleBackend::new(
        GuardedSpi { inner: spi },
        || engage_lock().map_err(|()| fstart_payload::crabefi::StorageError::IoError),
        CapsuleConfig {
            flash_capacity: ro_offset,
            slot,
            image_family: trust.image_family,
            root_keys: trust.valid_keys(),
            firmware_info: FirmwareInfo {
                guid: ab.firmware_guid,
                version: slot.running_fw_version,
                lowest_supported_version: ab.lowest_supported_version,
                fw_size,
            },
            trust_certs: &trust_certs,
        },
    ) {
        Ok(b) => b,
        Err(_) => {
            fstart_log::error!("intel-ab rw: FstartCapsuleBackend init failed");
            fstart_arch::x86::boot::halt();
        }
    };

    let trial_confirmed = AtomicBool::new(false);
    let post_capsule_lock = || -> Result<(), ()> {
        if !trial_confirmed.swap(true, Ordering::AcqRel) {
            let mut confirm_spi =
                BaytrailSpi::new(bios_flash_offset, 0, ro_offset).map_err(|_| ())?;
            let mut trial = slot;
            match confirm_trial_and_sync(&mut confirm_spi, &mut trial) {
                Ok(true) => {
                    fstart_log::info!(
                        "intel-ab rw: confirmed slot {} (fw={}, sec={}) in SLOT_STATE",
                        trial.running_slot.name(),
                        trial.running_fw_version,
                        trial.running_sec_version,
                    );
                }
                Ok(false) => {}
                Err(err) => {
                    fstart_log::error!("intel-ab rw: trial confirmation failed ({:?})", err);
                    return Err(());
                }
            }
        }
        engage_lock()
    };

    let pre_boot_lock = || -> Result<(), ()> { engage_lock() };

    let mut local_handoff = fstart_payload::Handoff::new(handoff.description, handoff.placement);
    local_handoff.boot_policy = handoff.boot_policy;
    local_handoff.settings = handoff.settings;
    local_handoff.capsule_backend = Some(&mut capsule_backend);
    local_handoff.post_capsule_lock = Some(&post_capsule_lock);
    local_handoff.pre_boot_lock = Some(&pre_boot_lock);
    fstart_payload::boot(local_handoff, ())
}
