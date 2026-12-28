// SPDX-License-Identifier: MIT OR Apache-2.0
//! 32-bit IA32 EFIAPI (cdecl) `EDKII_PEI_MP_SERVICES2_PPI` no-op table.
//!
//! Client FSP-S images take AP ownership if `CpuMpPpi` is NULL even when
//! `SkipMpInit` is set. Supplying a single-processor no-op table keeps MP
//! bring-up and SMM relocation owned by the firmware.

#[cfg(target_os = "none")]
use crate::api::CallError;

#[cfg(target_os = "none")]
core::arch::global_asm!(
    ".section .text.asm._fsp_mp_noop, \"ax\"",
    ".code32",
    "_fsp_mp_noop_get_num:",
    "movl 8(%esp), %eax",
    "testl %eax, %eax",
    "jz 1f",
    "movl $1, (%eax)",
    "1:",
    "movl 12(%esp), %eax",
    "testl %eax, %eax",
    "jz 2f",
    "movl $1, (%eax)",
    "2:",
    "xorl %eax, %eax",
    "ret",
    "_fsp_mp_noop_unsupported:",
    "movl $0x80000003, %eax",
    "ret",
    ".section .rodata._fsp_mp_noop, \"a\"",
    ".align 4",
    ".global _fsp_mp_service2_noop_ppi",
    "_fsp_mp_service2_noop_ppi:",
    ".long _fsp_mp_noop_get_num",
    ".long _fsp_mp_noop_unsupported",
    ".long _fsp_mp_noop_unsupported",
    ".long _fsp_mp_noop_unsupported",
    ".long _fsp_mp_noop_unsupported",
    ".long _fsp_mp_noop_unsupported",
    ".long _fsp_mp_noop_unsupported",
    ".long _fsp_mp_noop_unsupported",
    ".code64",
    options(att_syntax),
);

#[cfg(target_os = "none")]
unsafe extern "C" {
    static _fsp_mp_service2_noop_ppi: [u32; 8];
}

/// Return the 32-bit address of the no-op `EDKII_PEI_MP_SERVICES2_PPI` table,
/// failing with [`CallError::Unreachable`] if linked above 4 GiB.
#[cfg(target_os = "none")]
pub fn mp_services2_noop_ptr() -> Result<u32, CallError> {
    u32::try_from((&raw const _fsp_mp_service2_noop_ppi).expose_provenance())
        .map_err(|_| CallError::Unreachable)
}
