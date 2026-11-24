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
use fstart_ffs::slot_state::confirm_trial_and_sync;
use zerocopy::FromBytes;

/// Read and validate [`IntelAbStoreHandoff`] persisted by `romstage` in `store`.
/// Returns `Ok(None)` on regular (non-A/B) boots where no `SLOT_HANDOFF` entry exists.
pub(crate) fn read_store_handoff(
    store: &fstart_store::Store,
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
    if !handoff.valid() {
        return Err(ServiceError::InvalidParam);
    }
    Ok(Some(handoff))
}

/// Build the 4 Bay Trail SPI Protected Ranges (`PR0..PR3`) covering:
/// - `PR0`: immutable RO bank (`[ro_offset .. bios_size)`)
/// - `PR1`: `SLOT_STATE` ping-pong journal sectors
/// - `PR2`: `RW_A`
/// - `PR3`: `RW_B`
fn baytrail_protected_ranges(ab: &AbConfig, bios_size: u32) -> [ProtectedRange; 4] {
    let ro_offset = ab.ro_offset(bios_size);
    let state_min = ab.state_sector_0.min(ab.state_sector_1);
    let state_max_end = ab
        .state_sector_0
        .max(ab.state_sector_1)
        .saturating_add(SECTOR_SIZE);
    [
        ProtectedRange {
            bios_offset: ro_offset,
            size: ab.ro_size,
        },
        ProtectedRange {
            bios_offset: state_min,
            size: state_max_end.saturating_sub(state_min),
        },
        ProtectedRange {
            bios_offset: ab.slot_a_offset,
            size: ab.slot_a_size,
        },
        ProtectedRange {
            bios_offset: ab.slot_b_offset,
            size: ab.slot_b_size,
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
    ab: &AbConfig,
    bios_size: u32,
) -> Result<Option<[u32; MAX_PROTECTED_RANGES]>, ServiceError> {
    let Some(h) = read_store_handoff(store)? else {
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
    let ro_offset = ab.ro_offset(bios_size);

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

    let ranges = baytrail_protected_ranges(ab, bios_size);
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
