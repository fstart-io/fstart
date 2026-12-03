// SPDX-License-Identifier: MIT OR Apache-2.0
//! Generic Intel A/B RW ramstage support: reopens [`RwSession`] from
//! `fstart_store` ([`fstart_store::tag::SLOT_HANDOFF`]), validates RO's
//! authoritative slot layout, enforces `PR0..PR4` + southbridge opcode lock +
//! `HSFS.FLOCKDN`, and hands off to [`fstart_payload::ab::boot`].

extern crate alloc;

use super::IntelTail;
use crate::{IntelBoard, IntelChipsetConfig, IntelEarlyPlatform};
use fstart_arch::x86::boot::halt;
use fstart_driver_intel::IntelSouthbridgeDriver;
use fstart_driver_intel::southbridge::spi::{FlashExtent, lock_spibar, protect_ranges};
use fstart_payload::ab::AbLaunchConfig;
use fstart_stage::slot::ActiveSlotHandoff;
use fstart_stage::slot::rw::RwSession;
use zerocopy::FromBytes;

include!(concat!(env!("OUT_DIR"), "/capsule_trust_cert.rs"));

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
pub fn open_from_store<B: IntelBoard>(store: &fstart_store::Store) -> Option<IntelAbContext> {
    let update = B::FACTS.update?;
    let entry = store.find(fstart_store::tag::SLOT_HANDOFF)?;
    if entry.len() != core::mem::size_of::<ActiveSlotHandoff>() {
        return None;
    }
    // SAFETY: `store.address(&entry)` points to `entry.len()` readable bytes in DRAM.
    let handoff = unsafe { ActiveSlotHandoff::read_from_addr(store.address(&entry) as u64) }?;
    let tail = IntelTail::read_from_bytes(&handoff.platform_tail).ok()?;
    let session = RwSession::from_handoff(handoff)?;
    if session.layout() != update.layout {
        fstart_log::error!("intel-ab rw: RO slot layout disagrees with RW board policy");
        return None;
    }
    Some(IntelAbContext { session, tail })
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
    if tpm.is_crb() || tpm.probe().is_none() {
        if policy.required() || (policy.enabled() && ab.session.handoff().tpm_present != 0) {
            fstart_log::error!("intel-ab rw: required/enrolled TPM absent at pre-boot lock");
            return Err(());
        }
        return Ok(());
    }
    fstart_driver_tpm::tpm20::lock_platform_hierarchy(&mut tpm).map_err(|_| {
        fstart_log::error!("intel-ab rw: TPM2_HierarchyControl(PLATFORM) lock failed");
    })
}

/// Program `PR0..PR1` (RO + A/B + journal, plus writable IFD/ME via `FRAP`),
/// engage the southbridge SPI opcode lockdown *before* `FLOCKDN`, and latch
/// `HSFS.FLOCKDN` with readback verification.
fn lock_spi_full<B: IntelBoard>(protected: &[(u32, u32)]) -> Result<(), ()> {
    // SAFETY: ECAM + SPIBAR mapped; program PR0..PR1 (plus IFD/ME if FRAP writable).
    unsafe { protect_ranges(protected) }.map_err(|_| {
        fstart_log::error!("intel-ab rw: SPIBAR PR0..PR1 write-protect failed");
    })?;
    // Program PREOP/OPTYPE/OPMENU and southbridge BCR lock BEFORE FLOCKDN latches.
    Sb::<B>::lock_spi(B::CONFIG.southbridge());
    // SAFETY: ECAM + SPIBAR mapped; latch HSFS.FLOCKDN and verify readback.
    unsafe { lock_spibar() }.map_err(|_| {
        fstart_log::error!("intel-ab rw: SPIBAR FLOCKDN latch failed");
    })
}

/// Defense-in-depth lockdown for S3 resume paths so SPI flash and the TPM
/// platform hierarchy are never left unlocked before jumping to the OS wake vector.
pub(crate) fn lock_before_resume<B: IntelBoard>(ab: &IntelAbContext) -> Result<(), ()> {
    let update = B::FACTS.update.ok_or(())?;
    let protected = ab.protected_ranges().ok_or(())?;
    lock_spi_full::<B>(&protected)?;
    lock_tpm_platform(ab, update.tpm)
}

/// Launch the configured payload through [`fstart_payload::ab::boot`] with
/// Intel SPIBAR `PR0..PR4` + southbridge opcode lock + `HSFS.FLOCKDN`.
pub(crate) fn launch_ab<B: IntelBoard>(
    ab: &IntelAbContext,
    payload_handoff: fstart_payload::Handoff<'_>,
) -> ! {
    let Some(update) = B::FACTS.update else {
        fstart_log::error!("intel-ab rw: board has no UpdatePolicy");
        halt();
    };
    let Some(protected) = ab.protected_ranges() else {
        fstart_log::error!("intel-ab rw: invalid RO bounds in handoff");
        halt();
    };
    let [(ro_offset, _), (ab_base, ab_size)] = protected;
    let chip_size = ab.tail.flash_size.get();

    #[cfg(feature = "fail-trial")]
    if ab.session.trial().trial_active {
        fstart_log::warn!("intel-ab rw: simulating broken trial before confirmation -> cold reset");
        fstart_log::flush();
        fstart_arch::x86::boot::full_reset();
    }

    let trust_certs: alloc::vec::Vec<&[u8]> = update
        .capsule_trust_certs
        .iter()
        .copied()
        .chain(BUILD_CAPSULE_TRUST_CERT)
        .collect();

    let ab_extent = FlashExtent {
        offset: ab_base,
        size: ab_size,
        chip_size,
    };

    fstart_payload::ab::boot(
        &ab.session,
        payload_handoff,
        AbLaunchConfig {
            label: "intel-ab rw",
            flash_capacity: ro_offset,
            ab_flash_base: ab_base,
            firmware_guid: update.firmware_guid,
            lowest_supported_version: update.lowest_supported_version,
            trust_certs: &trust_certs,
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
                lock_spi_full::<B>(&protected)?;
                fstart_log::info!(
                    "intel-ab rw: post-capsule SPIBAR PR0..PR1 + southbridge + FLOCKDN engaged"
                );
                Ok(())
            },
            lock_all: || {
                // Verify FLOCKDN remains latched and lock TPM platform hierarchy.
                unsafe { lock_spibar() }.map_err(|_| {
                    fstart_log::error!("intel-ab rw: pre-boot SPIBAR FLOCKDN verification failed");
                })?;
                lock_tpm_platform(ab, update.tpm)
            },
            _flash: core::marker::PhantomData,
        },
    )
}
