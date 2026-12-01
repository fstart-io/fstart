//! Cortex-A53 implementation-defined controls.

use aarch64_cpu::registers::MIDR_EL1;
use tock_registers::interfaces::Readable;

const IMPLEMENTER_ARM: u64 = 0x41;
const PART_CORTEX_A53: u64 = 0xd03;

/// Whether this core is a Cortex-A53.
pub fn is_cortex_a53() -> bool {
    MIDR_EL1.read(MIDR_EL1::Implementer) == IMPLEMENTER_ARM
        && MIDR_EL1.read(MIDR_EL1::PartNum) == PART_CORTEX_A53
}

/// Set `CPUECTLR_EL1.SMPEN` (bit 6), which the Cortex-A53 TRM requires
/// before the data caches or the MMU are enabled. Does nothing on other
/// cores, where the encoding is a different register or undefined.
///
/// # Safety
///
/// Only EL3 may write CPUECTLR_EL1 unless `ACTLR_EL3.CPUECTLR` delegates it.
pub unsafe fn enable_smp_coherency() {
    if !is_cortex_a53() {
        return;
    }
    // SAFETY: CPUECTLR_EL1 is S3_1_C15_C2_1 on the Cortex-A53, writable at
    // the caller's exception level.
    unsafe {
        core::arch::asm!(
            "mrs {v}, S3_1_C15_C2_1",
            "orr {v}, {v}, #(1 << 6)",
            "msr S3_1_C15_C2_1, {v}",
            "isb",
            v = out(reg) _,
            options(nostack),
        );
    }
}
