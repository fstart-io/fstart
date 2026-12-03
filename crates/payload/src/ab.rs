// SPDX-License-Identifier: MIT OR Apache-2.0
//! Shared RW A/B payload launcher helper.
//!
//! Wires [`RwSession`](fstart_stage::slot::rw::RwSession) into
//! [`crate::Handoff`] for both UEFI (CrabEFI Capsule-on-Disk + two-phase
//! `post_capsule_lock` / `pre_boot_lock`) and non-UEFI payloads
//! (`pre_launch_hook`), owning the capsule backend, write-lock latch, trial
//! confirmation, and hook ordering in one place.

use fstart_core::services::FlashRegion;
use fstart_stage::slot::rw::RwSession;

use crate::Handoff;

/// Platform parameters for [`boot`].
pub struct AbLaunchConfig<F, MF, LA, LB> {
    /// Log prefix identifying the platform (e.g. `"qemu-q35-ab"` or `"amd-ab rw"`).
    pub label: &'static str,
    /// Flash capacity bounding `SLOT_STATE`, `RW_A`, and `RW_B`.
    pub flash_capacity: u32,
    /// Base flash offset subtracted by [`GuardedFlash`](fstart_stage::slot::rw::GuardedFlash)
    /// when `make_flash` returns a subregion handle (`0` for whole-flash handles).
    pub ab_flash_base: u32,
    /// ESRT / UEFI FMP firmware class GUID.
    pub firmware_guid: [u8; 16],
    /// Lowest firmware version accepted by FMP capsule preflight.
    pub lowest_supported_version: u32,
    /// Opens a bounded [`FlashRegion`] covering `SLOT_STATE`, `RW_A`, and `RW_B`.
    pub make_flash: MF,
    /// Stage 1B hardware lock covering `SLOT_STATE`, `RW_A`, and `RW_B`.
    /// Called right after trial confirmation (and before CrabEFI's Boot Menu).
    pub lock_ab: LA,
    /// Stage 2 unconditional pre-boot hardware lock covering all flash writes
    /// (including EFI NVRAM) before any third-party EFI binary or OS runs.
    pub lock_all: LB,
    pub _flash: core::marker::PhantomData<fn() -> F>,
}

/// Launch the selected payload with RO/A/B trial confirmation, capsule
/// backend (when UEFI is selected), and fail-closed hardware flash locking.
///
/// Preserves all platform-populated fields of `handoff` (`peripherals`,
/// `variable_storage`, `runtime_reset`, `settings`, `boot_policy`).
pub fn boot<'a, F, MF, LA, LB>(
    session: &RwSession,
    handoff: Handoff<'a>,
    cfg: AbLaunchConfig<F, MF, LA, LB>,
) -> !
where
    F: FlashRegion,
    MF: Fn() -> Result<F, ()> + Sync,
    LA: Fn() -> Result<(), ()> + Sync,
    LB: Fn() -> Result<(), ()> + Sync,
{
    #[cfg(feature = "crabefi")]
    {
        use crate::crabefi::capsule::{CapsuleConfig, FstartCapsuleBackend};
        use crate::crabefi::{FirmwareInfo, StorageError};

        let Some(trust) = session.trust_block() else {
            fstart_log::error!("{}: invalid TrustBlock in handoff", cfg.label);
            halt();
        };
        let Ok(raw_flash) = (cfg.make_flash)() else {
            fstart_log::error!("{}: A/B flash handle unavailable", cfg.label);
            halt();
        };

        let trial = session.trial();
        let fw_size = session
            .layout()
            .extent(session.running_slot())
            .map_or(0, |e| e.size);

        let capsule_lock_ab = &cfg.lock_ab;
        let mut capsule_backend = match FstartCapsuleBackend::new(
            session.guarded_at(raw_flash, cfg.ab_flash_base),
            || {
                capsule_lock_ab().map_err(|()| StorageError::IoError)?;
                session.mark_write_locked();
                Ok(())
            },
            CapsuleConfig {
                flash_capacity: cfg.flash_capacity,
                slot: trial,
                image_family: trust.image_family,
                root_keys: trust.valid_keys(),
                firmware_info: FirmwareInfo {
                    guid: cfg.firmware_guid,
                    version: trial.running_fw_version,
                    lowest_supported_version: cfg.lowest_supported_version,
                    fw_size,
                },
            },
        ) {
            Ok(b) => b,
            Err(_) => {
                fstart_log::error!("{}: CapsuleBackend init failed", cfg.label);
                halt();
            }
        };

        let post_capsule_lock = || {
            let mut confirm_flash = session.guarded_at((cfg.make_flash)()?, cfg.ab_flash_base);
            session
                .confirm_trial(&mut confirm_flash, cfg.label)
                .map_err(|_| ())?;
            (cfg.lock_ab)()?;
            session.mark_write_locked();
            Ok(())
        };

        let pre_boot_lock = || {
            if !session.is_write_locked() {
                fstart_log::error!("{}: A/B flash not locked before boot", cfg.label);
                return Err(());
            }
            (cfg.lock_all)()
        };

        // Keep UEFI A/B in Capsule-on-Disk-only mode (no deferred runtime
        // variable journal while A/B SPI lockdown is active). Destructure
        // `handoff` so any new field added to `Handoff` must be explicitly
        // handled here.
        let Handoff {
            description,
            placement,
            peripherals,
            mut variable_storage,
            deferred_buffer: _,
            runtime_reset,
            settings,
            boot_policy,
            capsule_backend: _,
            post_capsule_lock: _,
            pre_boot_lock: _,
            mut pre_launch_hook,
        } = handoff;
        let launch_handoff = Handoff {
            description,
            placement,
            peripherals,
            variable_storage: variable_storage
                .as_mut()
                .map(|s| &mut **s as &mut dyn crate::crabefi::StorageBackend),
            deferred_buffer: None,
            runtime_reset,
            settings,
            boot_policy,
            capsule_backend: Some(&mut capsule_backend),
            post_capsule_lock: Some(&post_capsule_lock),
            pre_boot_lock: Some(&pre_boot_lock),
            pre_launch_hook: pre_launch_hook
                .as_mut()
                .map(|h| &mut **h as &mut dyn FnMut() -> Result<(), &'static str>),
        };
        fstart_log::flush();
        crate::boot(launch_handoff, ())
    }

    #[cfg(not(feature = "crabefi"))]
    {
        let _ = (
            cfg.flash_capacity,
            cfg.firmware_guid,
            cfg.lowest_supported_version,
        );
        let Handoff {
            description,
            placement,
            #[cfg(feature = "crabefi-basic")]
            peripherals,
            #[cfg(feature = "crabefi-basic")]
            mut variable_storage,
            #[cfg(feature = "crabefi-basic")]
                deferred_buffer: _,
            #[cfg(feature = "crabefi-basic")]
            runtime_reset,
            #[cfg(feature = "crabefi-basic")]
            settings,
            #[cfg(feature = "crabefi-basic")]
            boot_policy,
            #[cfg(feature = "crabefi-basic")]
                capsule_backend: _,
            #[cfg(feature = "crabefi-basic")]
                post_capsule_lock: _,
            #[cfg(feature = "crabefi-basic")]
                pre_boot_lock: _,
            mut pre_launch_hook,
        } = handoff;
        let mut combined_hook = || -> Result<(), &'static str> {
            if let Some(ref mut hook) = pre_launch_hook {
                hook()?;
            }
            let raw_flash = (cfg.make_flash)().map_err(|()| "A/B flash handle unavailable")?;
            let mut flash = session.guarded_at(raw_flash, cfg.ab_flash_base);
            session.confirm_trial(&mut flash, cfg.label)?;
            (cfg.lock_ab)().map_err(|()| "A/B flash lock failed")?;
            session.mark_write_locked();
            (cfg.lock_all)().map_err(|()| "pre-boot flash lock failed")?;
            Ok(())
        };
        let launch_handoff = Handoff {
            description,
            placement,
            #[cfg(feature = "crabefi-basic")]
            peripherals,
            #[cfg(feature = "crabefi-basic")]
            variable_storage: variable_storage
                .as_mut()
                .map(|s| &mut **s as &mut dyn crate::crabefi::StorageBackend),
            #[cfg(feature = "crabefi-basic")]
            deferred_buffer: None,
            #[cfg(feature = "crabefi-basic")]
            runtime_reset,
            #[cfg(feature = "crabefi-basic")]
            settings,
            #[cfg(feature = "crabefi-basic")]
            boot_policy,
            #[cfg(feature = "crabefi-basic")]
            capsule_backend: None,
            #[cfg(feature = "crabefi-basic")]
            post_capsule_lock: None,
            #[cfg(feature = "crabefi-basic")]
            pre_boot_lock: None,
            pre_launch_hook: Some(&mut combined_hook),
        };
        fstart_log::flush();
        crate::boot(launch_handoff, ())
    }
}

#[cfg(feature = "crabefi")]
fn halt() -> ! {
    fstart_log::flush();
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fstart_arch::x86::boot::halt();
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    loop {
        core::hint::spin_loop();
    }
}
