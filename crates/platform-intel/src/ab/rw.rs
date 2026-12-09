// SPDX-License-Identifier: MIT OR Apache-2.0
//! Generic Intel A/B RW ramstage support: reopens [`RwSession`] from
//! `fstart_store` ([`fstart_store::tag::SLOT_HANDOFF`]), validates RO's
//! authoritative slot layout, enforces `PR0..PR4` + southbridge opcode lock +
//! `HSFS.FLOCKDN`, and hands off to [`fstart_payload::ab::boot`].

extern crate alloc;

use super::IntelTail;
use crate::{IntelBoard, IntelChipsetConfig, IntelEarlyPlatform};
use fstart_arch::x86::boot::halt;
use fstart_driver_intel::southbridge::spi::{FlashExtent, lock_spibar, protect_ranges};
use fstart_driver_intel::{
    BiosWriteLockPolicy, IntelSouthbridgeDriver, SpiConfigLockSlot, SpiConfigLocked,
};
use fstart_payload::ab::AbLaunchConfig;
use fstart_stage::slot::ActiveSlotHandoff;
use fstart_stage::slot::rw::RwSession;
use zerocopy::FromBytes;

type Sb<B> = <<B as crate::IntelBoardFacts>::Platform as IntelEarlyPlatform>::Southbridge;

/// Active Intel A/B RW session reconstructed from `fstart_store`.
pub struct IntelAbContext {
    pub session: RwSession,
    pub tail: IntelTail,
}

impl IntelAbContext {
    /// Start of the RO-authoritative `SLOT_STATE` + A/B flash region.
    /// Mutable board regions (`mrc-cache`, `varstore`) must end at or below this offset.
    #[must_use]
    pub fn ab_base(&self) -> u32 {
        let (s0, s1) = self.session.layout().state_sectors();
        s0.min(s1)
    }

    /// Compute the `(ro_range, ab_range)` protected SPI ranges from RO's
    /// authoritative handoff.
    fn protected_ranges(&self) -> Option<[(u32, u32); 2]> {
        let ab_base = self.ab_base();
        let ro_offset = self.tail.ro_offset.get();
        let ro_size = self.tail.ro_size.get();
        if ro_size == 0 || ro_offset <= ab_base {
            return None;
        }
        Some([(ro_offset, ro_size), (ab_base, ro_offset - ab_base)])
    }
}

/// Reopen the active A/B handoff written by `romstage` into `store`, and verify
/// RO's authoritative slot layout matches the board's compiled update policy.
///
/// Returns `Ok(None)` on monolithic boots (no `SLOT_HANDOFF` entry in `store`),
/// `Ok(Some(_))` on a verified A/B boot, or `Err(())` if a `SLOT_HANDOFF` entry
/// is present but fails validation (fail-closed).
pub fn open_from_store<B: IntelBoard>(
    store: &fstart_store::Store,
) -> Result<Option<IntelAbContext>, &'static str> {
    let Some(entry) = store.find(fstart_store::tag::SLOT_HANDOFF) else {
        return Ok(None);
    };
    let update = B::FACTS
        .resolve_update::<B>()
        .ok_or("missing update policy")?;
    if entry.len() != core::mem::size_of::<ActiveSlotHandoff>() {
        return Err("invalid SLOT_HANDOFF size");
    }
    // SAFETY: `store.address(&entry)` points to `entry.len()` readable bytes in DRAM.
    let handoff = unsafe { ActiveSlotHandoff::read_from_addr(store.address(&entry) as u64) }
        .ok_or("invalid ActiveSlotHandoff")?;
    let tail =
        IntelTail::read_from_bytes(&handoff.platform_tail).map_err(|_| "invalid IntelTail")?;
    let session = RwSession::from_handoff(handoff).ok_or("invalid RwSession")?;
    let (expected_layout, expected_ro) = B::FACTS
        .ab_layout_for::<B::Platform>()
        .ok_or("missing A/B layout")?;
    if session.layout() != update.layout
        || session.layout() != expected_layout
        || tail.flash_size.get() != B::FACTS.flash_size
        || tail.ro_offset.get() != expected_ro.offset
        || tail.ro_size.get() != expected_ro.size
    {
        fstart_log::error!("intel-ab rw: RO slot layout or tail disagrees with RW board policy");
        return Err("RO/RW layout mismatch");
    }
    Ok(Some(IntelAbContext { session, tail }))
}

/// Engage TPM 2.0 platform hierarchy lock whenever a TPM responds (even if
/// rollback policy is disabled) so no TPM keeps an empty platform auth into
/// the OS. Fails closed if the policy requires a TPM or locking fails.
fn lock_tpm_platform(
    ab: &IntelAbContext,
    policy: fstart_ffs::slot_state::TpmFloorPolicy,
) -> Result<(), ()> {
    // SAFETY: standard x86 TIS locality 0 MMIO window (`0xfed4_0000`).
    let mut tpm = unsafe {
        fstart_driver_tpm::tis::Tis::new(fstart_driver_tpm::tis::BASE, fstart_arch::x86::Udelay)
    };
    if tpm.is_crb()
        || !tpm
            .probe()
            .is_some_and(|id| id.family == fstart_driver_tpm::Family::Tpm20)
    {
        if policy.required() || (policy.enabled() && ab.session.handoff().tpm_present != 0) {
            fstart_log::error!("intel-ab rw: required/enrolled TPM 2.0 absent at pre-boot lock");
            return Err(());
        }
        return Ok(());
    }
    // When rollback policy is disabled, RO skips TPM2_Startup; ensure the TPM
    // is started before locking the platform hierarchy (accepting INITIALIZE).
    match fstart_driver_tpm::tpm20::startup(&mut tpm, fstart_driver_tpm::tpm20::StartupType::Clear)
    {
        Ok(()) | Err(fstart_driver_tpm::Error::Code(fstart_driver_tpm::tpm20::rc::INITIALIZE)) => {}
        Err(_) => {
            fstart_log::error!("intel-ab rw: TPM2_Startup failed before platform lock");
            return Err(());
        }
    }
    fstart_driver_tpm::tpm20::lock_platform_hierarchy(&mut tpm).map_err(|_| {
        fstart_log::error!("intel-ab rw: TPM2_HierarchyControl(PLATFORM) lock failed");
    })
}

/// Program `PR0..PR1` (RO + A/B + journal, plus writable IFD/ME via `FRAP`),
/// engage the southbridge SPI opcode/config lockdown, and latch `HSFS.FLOCKDN`
/// (plus `DLOCK`/`WRSDIS`/`BILD` on PCH100) with readback verification.
fn lock_spi_full<B: IntelBoard>(protected: &[(u32, u32)]) -> Result<SpiConfigLocked, ()> {
    if !Sb::<B>::SUPPORTS_AB_SPI {
        fstart_log::error!("intel-ab rw: southbridge lacks deferred SPI lockdown");
        return Err(());
    }
    // SAFETY: ECAM + SPIBAR mapped; program PR0..PR1 (plus IFD/ME if FRAP writable).
    unsafe { protect_ranges(protected) }.map_err(|_| {
        fstart_log::error!("intel-ab rw: SPIBAR PR0..PR1 write-protect failed");
    })?;
    // Program PREOP/OPTYPE/OPMENU, hide SPI if configured, and latch FLOCKDN
    // (leaving BIOS write gates open for payload varstore writes until Stage 2).
    Sb::<B>::lock_spi_config(B::CONFIG.southbridge()).map_err(|_| {
        fstart_log::error!("intel-ab rw: southbridge SPI config lockdown failed");
    })
}

/// Defense-in-depth lockdown for S3 resume paths so SPI flash and the TPM
/// platform hierarchy are never left unlocked before jumping to the OS wake vector.
pub(crate) fn lock_before_resume<B: IntelBoard>(ab: &IntelAbContext) -> Result<(), ()> {
    let update = B::FACTS.resolve_update::<B>().ok_or(())?;
    let protected = ab.protected_ranges().ok_or(())?;
    let locked = lock_spi_full::<B>(&protected)?;
    Sb::<B>::lock_bios_writes(
        B::CONFIG.southbridge(),
        locked,
        BiosWriteLockPolicy::ForceLocked,
    )
    .map_err(|_| {
        fstart_log::error!("intel-ab rw: S3 resume BIOS write lock failed");
    })?;
    lock_tpm_platform(ab, update.tpm)
}

/// Launch the configured payload through [`fstart_payload::ab::boot`] with
/// Intel SPIBAR `PR0..PR4` + southbridge opcode lock + `HSFS.FLOCKDN`.
pub(crate) fn launch_ab<B: IntelBoard>(
    ab: &IntelAbContext,
    payload_handoff: fstart_payload::Handoff<'_>,
) -> ! {
    let Some(update) = B::FACTS.resolve_update::<B>() else {
        fstart_log::error!("intel-ab rw: board has no UpdatePolicy");
        halt();
    };
    let Some(protected) = ab.protected_ranges() else {
        fstart_log::error!("intel-ab rw: invalid RO bounds in handoff");
        halt();
    };
    let [(ro_offset, _), (ab_base, ab_size)] = protected;
    let chip_size = ab.tail.flash_size.get();

    let ab_extent = FlashExtent {
        offset: ab_base,
        size: ab_size,
        chip_size,
    };
    let spi_config_locked = SpiConfigLockSlot::new();

    fstart_payload::ab::boot(
        &ab.session,
        payload_handoff,
        AbLaunchConfig {
            label: "intel-ab rw",
            flash_capacity: ro_offset,
            ab_flash_base: ab_base,
            firmware_guid: update.firmware_guid,
            lowest_supported_version: update.lowest_supported_version,
            make_flash: || {
                // SAFETY: ramstage runs in DRAM; `ab_extent` covers only
                // SLOT_STATE + Slot A + Slot B, disjoint from RO and NVRAM.
                unsafe { <B::Platform as IntelEarlyPlatform>::cache_flash(ab_extent) }.map_err(
                    |_| {
                        fstart_log::error!("intel-ab rw: Intel SPI flash handle unavailable");
                    },
                )
            },
            lock_ab: || {
                // Engage PR0..PR1 + southbridge opcode lock + FLOCKDN immediately
                // after capsule processing (before UEFI drivers / shell / bootloaders
                // run). FLOCKDN does not block UEFI variable writes to the mutable
                // prefix outside PR0..PR1.
                let locked = lock_spi_full::<B>(&protected)?;
                spi_config_locked.store(locked);
                fstart_log::info!(
                    "intel-ab rw: post-capsule SPIBAR PR0..PR1 + southbridge + FLOCKDN engaged"
                );
                Ok(())
            },
            lock_all: || {
                // Close BIOSWE/WPD + latch BLE/LE (and EISS/SMM_BWP where supported)
                // so the mutable BIOS prefix outside PR0..PR1 is also write-protected
                // before external code runs, verify FLOCKDN remains latched, and lock
                // TPM platform hierarchy.
                let locked = spi_config_locked.take().ok_or_else(|| {
                    fstart_log::error!("intel-ab rw: pre-boot lock called before Stage 1B lock");
                })?;
                Sb::<B>::lock_bios_writes(
                    B::CONFIG.southbridge(),
                    locked,
                    BiosWriteLockPolicy::ForceLocked,
                )
                .map_err(|_| {
                    fstart_log::error!("intel-ab rw: pre-boot BIOS write lock failed");
                })?;
                unsafe { lock_spibar() }.map_err(|_| {
                    fstart_log::error!("intel-ab rw: pre-boot SPIBAR FLOCKDN verification failed");
                })?;
                lock_tpm_platform(ab, update.tpm)
            },
            _flash: core::marker::PhantomData,
        },
    )
}
