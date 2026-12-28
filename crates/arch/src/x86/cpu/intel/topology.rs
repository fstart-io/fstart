// SPDX-License-Identifier: MIT OR Apache-2.0
//! Shared Intel CPU topology helpers (CPUID leaves 0x1F / 0x0B and MSR 0x35).

use super::ratio::{CORE_THREAD_COUNT, CoreThreadCount};
use crate::x86::cpu::msr::{MsrAccess, NativeMsr};
use crate::x86::{cpuid, cpuid_count};
use tock_registers::interfaces::Readable;

/// Level type for SMT (logical thread) in CPUID leaves `0x0B` and `0x1F`.
const TOPOLOGY_LEVEL_SMT: u32 = 1;

/// Read the SMT x2APIC shift from the highest supported topology leaf
/// (`0x1F` V2 extended topology, falling back to `0x0B`).
fn smt_shift() -> Option<(u32, u32)> {
    let max_leaf = cpuid(0).0;
    for leaf in [0x1f, 0x0b] {
        if max_leaf < leaf {
            continue;
        }
        let (eax, ebx, ecx, edx) = cpuid_count(leaf, 0);
        if (ebx & 0xffff) != 0 && ((ecx >> 8) & 0xff) == TOPOLOGY_LEVEL_SMT {
            return Some((eax & 0x1f, edx));
        }
    }
    None
}

/// Whether the executing logical processor is a secondary SMT sibling.
///
/// Returns `false` on single-threaded cores and when the CPU exposes no SMT
/// topology leaf (`0x1F` or `0x0B`).
#[must_use]
pub(super) fn is_ht_sibling() -> bool {
    let Some((shift, apic_id)) = smt_shift() else {
        return false;
    };
    shift != 0 && (apic_id & ((1u32 << shift) - 1)) != 0
}

/// Total enabled logical threads in the package from `MSR_CORE_THREAD_COUNT`
/// (`0x35`).
///
/// # Safety
///
/// Caller must ensure `MSR_CORE_THREAD_COUNT` (`0x35`) exists on this Intel
/// processor model.
#[must_use]
pub(super) unsafe fn msr_logical_cpu_count() -> Option<u16> {
    // SAFETY: caller guarantees MSR 0x35 exists on this CPU model.
    let cpu = unsafe { NativeMsr::new() };
    let count = cpu.reg(CORE_THREAD_COUNT).read(CoreThreadCount::THREADS) as u16;
    (count != 0).then_some(count)
}
