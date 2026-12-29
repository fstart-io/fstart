//! Intel x86 microcode update loader.
//!
//! [`fstart_core::intel_microcode`] parses the concatenated update records.
//! The CPU authenticates the encrypted/signed payload when firmware writes the
//! data pointer to `IA32_BIOS_UPDT_TRIG`; this crate only selects the update
//! that matches the current processor signature/platform flags.

use crate::x86::cpuid;
use crate::x86::msr::{rdmsr, wrmsr};
use fstart_core::intel_microcode::{self, Record, records};
use spin::mutex::SpinMutex;

const IA32_PLATFORM_ID: u32 = 0x17;
const IA32_BIOS_UPDT_TRIG: u32 = 0x79;
const IA32_BIOS_SIGN_ID: u32 = 0x8b;

/// Result of attempting a microcode update on the current CPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateStatus {
    /// A matching update was found and successfully installed.
    Updated { old_rev: u32, new_rev: u32 },
    /// The CPU already has this revision or a newer one installed.
    AlreadyCurrent { rev: u32 },
    /// The blob contained no update matching this CPU signature/platform.
    NoMatchingPatch,
}

/// Error while parsing or loading an Intel microcode update.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum MicrocodeError {
    /// Optional post-relocation reload has no matching, non-downgrade patch.
    NoReloadPatch,
    /// The blob has a malformed update record.
    Record(intel_microcode::Error),
    /// The update data pointer does not meet Intel's 16-byte alignment.
    UnalignedUpdate,
    /// A matching update was found but the CPU did not report the new revision.
    LoadFailed { expected: u32, actual: u32 },
}

/// The update selected for the current CPU.
#[derive(Debug, Clone, Copy)]
struct Patch<'a> {
    /// Encrypted update data, 16-byte aligned: what `IA32_BIOS_UPDT_TRIG` takes.
    data: &'a [u8],
    revision: u32,
}

impl<'a> Patch<'a> {
    fn new(record: Record<'a>) -> Result<Self, MicrocodeError> {
        let data = record.data();
        if data.as_ptr() as usize & 15 != 0 {
            return Err(MicrocodeError::UnalignedUpdate);
        }
        Ok(Self {
            data,
            revision: record.revision(),
        })
    }

    fn address(self) -> u64 {
        self.data.as_ptr() as u64
    }
}

/// Select the best patch for the BSP, apply it under `with_mtrrs_disabled` if
/// behind, and return a validated low-memory payload for the `.code32` SIPI
/// trampoline.
///
/// Assumes homogeneous stepping across logical CPUs; drivers on mixed-stepping
/// systems should not opt into trampoline loading without per-CPU matching.
///
/// # Safety
///
/// BSP-only, on Intel CPUs, in RAM (never in CAR), before any AP starts.
/// `blob` must be physically reachable by the CPU for `IA32_BIOS_UPDT_TRIG`
/// and remain mapped throughout MP init.
pub unsafe fn prepare_bsp_and_sipi<'a>(
    blob: &'a [u8],
) -> Option<crate::x86::mp::SipiMicrocode<'a>> {
    let patch = match find_for_current_cpu(blob) {
        Ok(Some(patch)) => patch,
        Ok(None) => {
            fstart_log::warn!("microcode: no matching Intel patch found for SIPI");
            return None;
        }
        Err(error) => {
            fstart_log::error!("microcode: SIPI lookup failed: {:?}", error);
            return None;
        }
    };
    let Some(prepared) = crate::x86::mp::SipiMicrocode::new(patch.data, patch.revision) else {
        fstart_log::error!(
            "microcode: patch rev={:#x} at {:#x} len={} cannot be addressed by 32-bit SIPI trampoline",
            patch.revision,
            patch.address(),
            patch.data.len()
        );
        return None;
    };
    if current_revision() < patch.revision {
        // SAFETY: caller guarantees BSP-only in RAM before any AP starts and a
        // physically reachable firmware blob.
        let result = unsafe { crate::x86::mtrr::with_mtrrs_disabled(|| load(patch)) };
        match result {
            Ok(UpdateStatus::Updated { old_rev, new_rev }) => {
                fstart_log::info!("microcode: bsp updated {:#x} -> {:#x}", old_rev, new_rev);
            }
            Ok(UpdateStatus::AlreadyCurrent { rev }) => {
                fstart_log::info!("microcode: bsp already current rev={:#x}", rev);
            }
            Ok(UpdateStatus::NoMatchingPatch) => {}
            Err(error) => {
                fstart_log::error!("microcode: bsp update failed: {:?}", error);
                return None;
            }
        }
    }
    Some(prepared)
}

fn current_signature_and_platform() -> (u32, u32) {
    let (sig, _, _, _) = cpuid(1);
    let family = ((sig >> 8) & 0xf) + ((sig >> 20) & 0xff);
    let model = ((sig >> 4) & 0xf) + (((sig >> 16) & 0xf) << 4);

    let mut platform = 0;
    if model >= 5 || family > 6 {
        // SAFETY: IA32_PLATFORM_ID is present on Intel CPUs in the families
        // that use these microcode updates.  If this is not Intel, the caller
        // should not provide an Intel microcode blob.
        let msr = unsafe { rdmsr(IA32_PLATFORM_ID) };
        platform = 1u32 << (((msr >> 50) & 7) as u32);
    }

    (sig, platform)
}

/// Read the currently installed microcode revision.
///
/// This uses the CPUID sequence coreboot uses because some Intel CPUs are
/// sensitive to exactly how `IA32_BIOS_SIGN_ID` is sampled.
pub fn current_revision() -> u32 {
    // SAFETY: IA32_BIOS_SIGN_ID is the architectural Intel microcode revision
    // reporting MSR.  Writing zero, executing CPUID(1), then reading it is the
    // documented discovery sequence.
    unsafe {
        wrmsr(IA32_BIOS_SIGN_ID, 0);
        let _ = cpuid(1);
        (rdmsr(IA32_BIOS_SIGN_ID) >> 32) as u32
    }
}

/// The newest update for the current CPU in a concatenated blob.
fn find_for_current_cpu<'a>(blob: &'a [u8]) -> Result<Option<Patch<'a>>, MicrocodeError> {
    let (sig, platform) = current_signature_and_platform();
    let mut best: Option<Record<'_>> = None;
    for record in records(blob) {
        let record = record.map_err(MicrocodeError::Record)?;
        if record.matches(sig, platform)
            && best.is_none_or(|best| record.revision() > best.revision())
        {
            best = Some(record);
        }
    }
    best.map(Patch::new).transpose()
}

/// Serialize `IA32_BIOS_UPDT_TRIG` across logical processors: Intel SDM Vol. 3
/// §9.11.6.1 forbids concurrent microcode updates on Hyper-Threading siblings.
static MICROCODE_LOCK: SpinMutex<()> = SpinMutex::new(());

/// Load a selected patch on the current CPU.
///
/// # Safety
///
/// The caller must ensure the patch data is reachable at its current physical
/// address by this CPU and remains alive for the duration of the WRMSR.
unsafe fn load(patch: Patch<'_>) -> Result<UpdateStatus, MicrocodeError> {
    let _guard = MICROCODE_LOCK.lock();
    let old_rev = current_revision();
    if old_rev >= patch.revision {
        return Ok(UpdateStatus::AlreadyCurrent { rev: old_rev });
    }

    unsafe { wrmsr(IA32_BIOS_UPDT_TRIG, patch.address()) };

    let new_rev = current_revision();
    if new_rev == patch.revision {
        Ok(UpdateStatus::Updated { old_rev, new_rev })
    } else {
        Err(MicrocodeError::LoadFailed {
            expected: patch.revision,
            actual: new_rev,
        })
    }
}

/// Find and apply the best matching patch for the current CPU.
///
/// # Safety
///
/// The blob must be physically reachable by the CPU for MSR-triggered loading.
pub unsafe fn update_current_cpu(blob: &[u8]) -> Result<UpdateStatus, MicrocodeError> {
    let Some(patch) = find_for_current_cpu(blob)? else {
        return Ok(UpdateStatus::NoMatchingPatch);
    };
    unsafe { load(patch) }
}

/// Re-trigger the installed update after SMM relocation on CPUs that require
/// the second load (e.g. Haswell). Never loads a lower revision.
///
/// # Safety
///
/// Same trusted firmware blob and privileged CPU requirements as [`update_current_cpu`].
pub unsafe fn reload_current_cpu(blob: &[u8]) -> Result<(), MicrocodeError> {
    let patch = find_for_current_cpu(blob)?;
    let _guard = MICROCODE_LOCK.lock();
    let patch = validate_reload(patch, current_revision())?;
    unsafe { wrmsr(IA32_BIOS_UPDT_TRIG, patch.address()) };
    let actual = current_revision();
    if actual != patch.revision {
        return Err(MicrocodeError::LoadFailed {
            expected: patch.revision,
            actual,
        });
    }
    Ok(())
}

fn validate_reload<'a>(
    patch: Option<Patch<'a>>,
    installed: u32,
) -> Result<Patch<'a>, MicrocodeError> {
    patch
        .filter(|patch| patch.revision >= installed)
        .ok_or(MicrocodeError::NoReloadPatch)
}

/// Read-only revision check for CPUs whose microcode was already loaded on the
/// BSP and in the SIPI trampoline before MTRR replay. Never writes
/// `IA32_BIOS_UPDT_TRIG` after caching is enabled.
pub fn verify_current_cpu_logged(blob: &[u8]) {
    let cpu_index = crate::x86::mp::current_cpu_index();
    let actual = current_revision();
    match find_for_current_cpu(blob) {
        Ok(Some(patch)) if actual >= patch.revision => {
            fstart_log::info!("microcode: cpu{} verified rev={:#x}", cpu_index, actual);
        }
        Ok(Some(patch)) => {
            fstart_log::error!(
                "microcode: cpu{} rev={:#x} behind patch rev={:#x} (skipping post-replay update)",
                cpu_index,
                actual,
                patch.revision
            );
        }
        Ok(None) => {
            fstart_log::warn!("microcode: cpu{} no matching Intel patch found", cpu_index);
        }
        Err(error) => {
            fstart_log::error!("microcode: cpu{} lookup failed: {:?}", cpu_index, error);
        }
    }
}

/// Apply a microcode blob and log the result. For a CPU driver's `update_microcode`.
///
/// # Safety
///
/// Same requirements as [`update_current_cpu`].
pub unsafe fn update_current_cpu_logged(blob: &[u8]) {
    match unsafe { update_current_cpu(blob) } {
        Ok(UpdateStatus::Updated { old_rev, new_rev }) => {
            fstart_log::info!("microcode: updated {:#x} -> {:#x}", old_rev, new_rev);
        }
        Ok(UpdateStatus::AlreadyCurrent { rev }) => {
            fstart_log::info!("microcode: already current rev={:#x}", rev);
        }
        Ok(UpdateStatus::NoMatchingPatch) => {
            fstart_log::warn!("microcode: no matching Intel patch found");
        }
        Err(MicrocodeError::LoadFailed { expected, actual }) => {
            fstart_log::error!(
                "microcode: update failed expected={:#x} actual={:#x}",
                expected,
                actual
            );
        }
        Err(MicrocodeError::NoReloadPatch) => {
            fstart_log::warn!("microcode: no eligible reload patch");
        }
        Err(MicrocodeError::Record(error)) => {
            fstart_log::error!("microcode: malformed update record: {:?}", error);
        }
        Err(MicrocodeError::UnalignedUpdate) => {
            fstart_log::error!("microcode: update data is not 16-byte aligned");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reload_accepts_the_installed_revision_but_not_an_older_one() {
        let patch = Patch {
            data: &[],
            revision: 9,
        };
        assert_eq!(validate_reload(Some(patch), 9).map(|p| p.revision), Ok(9));
        assert_eq!(
            validate_reload(Some(patch), 10).unwrap_err(),
            MicrocodeError::NoReloadPatch
        );
        assert_eq!(
            validate_reload(None, 0).unwrap_err(),
            MicrocodeError::NoReloadPatch
        );
    }
}
