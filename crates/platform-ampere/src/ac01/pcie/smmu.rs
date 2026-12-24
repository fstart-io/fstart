//! The SMMUv3 in front of each root complex (Arm IHI 0070).

use super::RootComplex;
use fstart_core::mmio::{BarReg, MmioWindow};
use tock_registers::interfaces::Readable;
use tock_registers::register_bitfields;

register_bitfields![u32,
    /// Control Register 0 and its acknowledgement (0x20 and 0x24, 32 bit).
    CR0 [
        SMMU_ENABLE OFFSET(0) NUMBITS(1) [],
    ],
    /// Global Bypass Attribute (0x44, 32 bit).
    GBPA [
        ABORT OFFSET(20) NUMBITS(1) [],
    ],
];

const CONTROL: [BarReg<u32, CR0::Register>; 2] = [BarReg::new(0x20), BarReg::new(0x24)];
const BYPASS: BarReg<u32, GBPA::Register> = BarReg::new(0x44);

/// Whether DMA behind `root` reaches memory untranslated: its SMMU is off
/// and lets transactions through.
pub fn is_bypassed(root: RootComplex) -> bool {
    // SAFETY: the SMMU comes first in the root complex's registers, which
    // are mapped; this only reads them.
    let smmu = unsafe { MmioWindow::new(root.csr().base as usize, 0x1000) };
    !CONTROL
        .into_iter()
        .any(|control| smmu.reg(control).is_set(CR0::SMMU_ENABLE))
        && !smmu.reg(BYPASS).is_set(GBPA::ABORT)
}
