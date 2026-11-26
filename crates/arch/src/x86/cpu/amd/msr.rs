//! AMD64 MSRs every AMD family since K8 has: memory routing, MMCONFIG,
//! SMM and the P-state definitions the TSC runs at. Family-specific ones
//! live with their drivers.

use crate::x86::cpu::msr::{Msr, MsrAccess};
use tock_registers::LocalRegisterCopy;
use tock_registers::interfaces::Readable;
use tock_registers::register_bitfields;

register_bitfields![u64,
    pub Syscfg [
        /// Fixed-MTRR RdDram/WrDram bits are honoured.
        MTRR_FIX_DRAM_EN OFFSET(18) NUMBITS(1) [],
        /// Fixed-MTRR RdDram/WrDram bits are accessible.
        MTRR_FIX_DRAM_MOD_EN OFFSET(19) NUMBITS(1) [],
        /// Variable MTRRs route below TOP_MEM to DRAM.
        MTRR_VAR_DRAM_EN OFFSET(20) NUMBITS(1) [],
        TOM2_EN OFFSET(21) NUMBITS(1) [],
        /// Memory between 4 GiB and TOM2 is write-back.
        TOM2_WB OFFSET(22) NUMBITS(1) [],
        /// Secure memory encryption enable.
        SMEE OFFSET(23) NUMBITS(1) [],
        /// SEV-SNP VM permission levels (16-byte RMP entries).
        VMPL_EN OFFSET(25) NUMBITS(1) [],
        /// Host multi-key memory encryption enable (SME-MK; CPUID
        /// `8000_0023h` EAX\[0\] says the part has it).
        HMKEE OFFSET(26) NUMBITS(1) []
    ],
    pub Hwcr [
        SMM_LOCK OFFSET(0) NUMBITS(1) [],
        /// Nonzero writes to the MCA status registers (and the locked
        /// thresholding fields) are allowed.
        MC_STATUS_WR_EN OFFSET(18) NUMBITS(1) [],
        /// The TSC counts at the P0 frequency (fixed to 1 from Family 10h).
        TSC_FREQ_SEL OFFSET(24) NUMBITS(1) [],
        /// Core performance boost disable.
        CPB_DIS OFFSET(25) NUMBITS(1) [],
        /// Bit 31, which the Zen 6 vendor code sets together with SmmLock
        /// (`HWCR |= 0x8000_0001`, Dell AmdCcxZen6Dxe `0xe85d..0xe872`,
        /// instruction-read; GIGABYTE DXE `0x7ed8`). Its meaning is not
        /// public: the Family 17h/19h PPRs mark it reserved.
        LOCK_31 OFFSET(31) NUMBITS(1) []
    ],
    /// TOP_MEM: DRAM below 4 GiB ends here.
    pub TopMem [
        ADDRESS OFFSET(23) NUMBITS(17) []
    ],
    /// TOM2: DRAM from 4 GiB ends here.
    pub TopMem2 [
        ADDRESS OFFSET(22) NUMBITS(18) []
    ],
    /// MMIO_CFG_BASE: the ECAM window (not an Intel PCIEXBAR).
    pub MmioCfgBase [
        ENABLE OFFSET(0) NUMBITS(1) [],
        /// log2 of the bus count.
        BUS_RANGE OFFSET(2) NUMBITS(4) [],
        /// Base address bits [51:20] (the vendor masks `[63:20]` to the
        /// physical address width, 52 bits on Zen 6).
        ADDRESS OFFSET(20) NUMBITS(32) []
    ],
    /// PStateCurLim.
    pub PstateCurLim [
        /// The highest P-state the hardware allows now.
        CUR_PSTATE_LIMIT OFFSET(0) NUMBITS(3) [],
        /// The lowest-performance P-state.
        PSTATE_MAX_VAL OFFSET(4) NUMBITS(3) []
    ],
    /// PStateDef (MSR 0xC001_0064+, 64-bit), Family 17h–19h.
    pub PstateDef [
        CPU_FID OFFSET(0) NUMBITS(8) [],
        CPU_DFS_ID OFFSET(8) NUMBITS(6) [],
        CPU_VID OFFSET(14) NUMBITS(8) [],
        IDD_VALUE OFFSET(22) NUMBITS(8) [],
        IDD_DIV OFFSET(30) NUMBITS(2) [],
        /// VID bit8 on SVI3 (Genoa); reserved on the SVI2 models.
        CPU_VID_HIGH OFFSET(32) NUMBITS(1) [],
        PSTATE_EN OFFSET(63) NUMBITS(1) []
    ],
    /// PStateDef (MSR 0xC001_0064+, 64-bit), Family 1Ah (Zen 5: 5 MHz * CpuFid).
    pub PstateDef1Ah [
        CPU_FID OFFSET(0) NUMBITS(12) [],
        PSTATE_EN OFFSET(63) NUMBITS(1) []
    ],
    pub SmmMask [
        A_VALID OFFSET(0) NUMBITS(1) [],
        T_VALID OFFSET(1) NUMBITS(1) [],
        TM_TYPE_DRAM OFFSET(12) NUMBITS(3) [WriteBack = 6],
        MASK OFFSET(17) NUMBITS(35) []
    ],
    /// CPPC_CAP1 (MSR 0xC001_02B0, 64-bit): native AMD CPPC performance levels.
    pub CppcCap1 [
        LOWEST_PERF OFFSET(0) NUMBITS(8) [],
        LOWEST_NONLINEAR_PERF OFFSET(8) NUMBITS(8) [],
        NOMINAL_PERF OFFSET(16) NUMBITS(8) [],
        HIGHEST_PERF OFFSET(24) NUMBITS(8) []
    ],
    /// CPPC_REQUEST (MSR 0xC001_02B3, 64-bit): native AMD CPPC request fields.
    pub CppcRequest [
        MAX_PERF OFFSET(0) NUMBITS(8) [],
        MIN_PERF OFFSET(8) NUMBITS(8) [],
        DESIRED_PERF OFFSET(16) NUMBITS(8) [],
        EPP OFFSET(24) NUMBITS(8) []
    ],
    /// VM_CR (C001_0114, APM vol. 2 §15.30.1).
    pub VmCr [
        /// SVMDIS and itself are read-only until reset or the SVM_KEY
        /// unlocks them.
        LOCK OFFSET(3) NUMBITS(1) [],
        /// EFER.SVME cannot be set.
        SVMDIS OFFSET(4) NUMBITS(1) []
    ]
];

pub const SYSCFG: Msr<Syscfg::Register> = Msr::new(0xc001_0010);
pub const HWCR: Msr<Hwcr::Register> = Msr::new(0xc001_0015);
pub const TOP_MEM: Msr<TopMem::Register> = Msr::new(0xc001_001a);
pub const TOP_MEM2: Msr<TopMem2::Register> = Msr::new(0xc001_001d);
pub const MMIO_CFG_BASE: Msr<MmioCfgBase::Register> = Msr::new(0xc001_0058);
pub const PSTATE_CURRENT_LIMIT: Msr<PstateCurLim::Register> = Msr::new(0xc001_0061);
/// P-state 0's definition; P-state `n` is `PSTATE_0.offset(n)`.
pub const PSTATE_0: Msr<PstateDef::Register> = Msr::new(0xc001_0064);
pub const SMM_BASE: Msr = Msr::new(0xc001_0111);
pub const SMM_ADDR: Msr = Msr::new(0xc001_0112);
pub const SMM_MASK: Msr<SmmMask::Register> = Msr::new(0xc001_0113);
pub const MPERF: Msr = Msr::new(0x0000_00e7);
pub const APERF: Msr = Msr::new(0x0000_00e8);
pub const CPPC_CAP1: Msr<CppcCap1::Register> = Msr::new(0xc001_02b0);
pub const CPPC_ENABLE: Msr = Msr::new(0xc001_02b1);
pub const CPPC_REQUEST: Msr<CppcRequest::Register> = Msr::new(0xc001_02b3);
pub const VM_CR: Msr<VmCr::Register> = Msr::new(0xc001_0114);
/// The key that unlocks VM_CR.LOCK; 0 means no key, the lock holds until
/// reset.
pub const SVM_KEY: Msr = Msr::new(0xc001_0118);

/// Core MHz of a Family 17h+ P-state definition, `None` if it isn't
/// enabled.
pub fn pstate_mhz(value: u64) -> Option<u32> {
    let pstate = LocalRegisterCopy::<u64, PstateDef::Register>::new(value);
    if !pstate.is_set(PstateDef::PSTATE_EN) {
        return None;
    }
    let fid = pstate.read(PstateDef::CPU_FID) as u32;
    let divisor = pstate.read(PstateDef::CPU_DFS_ID) as u32;
    if divisor == 0 {
        return Some(4000);
    }
    let mhz =
        if (8..=0x1a).contains(&divisor) || divisor > 0x1a && divisor <= 0x3e && divisor & 1 == 0 {
            200 * fid / divisor
        } else {
            25 * fid
        };
    Some(if mhz == 0 { 4000 } else { mhz })
}

/// Core MHz of a Family 1Ah P-state definition (`5 * CpuFid`), `None` if it
/// isn't enabled or has a zero multiplier.
pub fn pstate_mhz_1ah(value: u64) -> Option<u32> {
    let pstate = LocalRegisterCopy::<u64, PstateDef1Ah::Register>::new(value);
    if !pstate.is_set(PstateDef1Ah::PSTATE_EN) {
        return None;
    }
    let fid = pstate.read(PstateDef1Ah::CPU_FID) as u32;
    (fid != 0).then_some(5 * fid)
}

/// Core MHz of an AMD Family 17h+ P-state definition for the given CPU family.
pub fn pstate_mhz_for_family(family: u32, value: u64) -> Option<u32> {
    if family >= 0x1a {
        pstate_mhz_1ah(value)
    } else {
        pstate_mhz(value)
    }
}

/// Nominal P0 frequency (MHz) of an AMD Family 17h+ CPU, always read from
/// `PSTATE_0` regardless of `CurPstateLimit`.
pub fn nominal_p0_mhz_for_family(family: u32, cpu: &impl MsrAccess) -> Option<u32> {
    pstate_mhz_for_family(family, cpu.reg(PSTATE_0).get())
}

/// The TSC frequency (MHz) of a Family 17h+ CPU for the given CPU family:
/// Family 1Ah always uses P0 regardless of `CurPstateLimit`; earlier families
/// use the highest P-state allowed by `CurPstateLimit` (P0 on Rome, lower on
/// Picasso at boot).
pub fn tsc_mhz_for_family(family: u32, cpu: &impl MsrAccess) -> Option<u32> {
    if family >= 0x1a {
        return nominal_p0_mhz_for_family(family, cpu);
    }
    let highest = cpu
        .reg(PSTATE_CURRENT_LIMIT)
        .read(PstateCurLim::CUR_PSTATE_LIMIT);
    pstate_mhz(cpu.reg(PSTATE_0.offset(highest as u32)).get())
}

/// The TSC frequency of the executing Family 17h+ CPU.
pub fn tsc_mhz(cpu: &impl MsrAccess) -> Option<u32> {
    #[cfg(all(target_os = "none", any(target_arch = "x86", target_arch = "x86_64")))]
    let family = crate::x86::family_model().0;
    #[cfg(not(all(target_os = "none", any(target_arch = "x86", target_arch = "x86_64"))))]
    let family = 0x17;
    tsc_mhz_for_family(family, cpu)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockMsrs([(u32, u64); 3]);

    impl MsrAccess for MockMsrs {
        fn read(&self, index: u32) -> u64 {
            self.0
                .iter()
                .find_map(|&(i, v)| (i == index).then_some(v))
                .unwrap_or(0)
        }
        fn write(&self, _index: u32, _value: u64) {}
    }

    #[test]
    fn pstate_frequencies() {
        assert_eq!(pstate_mhz((1 << 63) | 100 | (8 << 8)), Some(2500));
        assert_eq!(pstate_mhz((1 << 63) | 100 | (10 << 8)), Some(2000));
        assert_eq!(pstate_mhz((1 << 63) | 100), Some(4000));
        assert_eq!(pstate_mhz(100 | (8 << 8)), None);
        assert_eq!(pstate_mhz_for_family(0x1a, (1 << 63) | 640), Some(3200));
        assert_eq!(pstate_mhz_for_family(0x1a, 1 << 63), None);
        assert_eq!(pstate_mhz_for_family(0x1a, 640), None);
    }

    #[test]
    fn family_1ah_tsc_and_nominal_select_p0_regardless_of_limit() {
        let fam17 = MockMsrs([
            (PSTATE_CURRENT_LIMIT.index(), 1),
            (PSTATE_0.index(), (1 << 63) | 100 | (8 << 8)),
            (PSTATE_0.offset(1).index(), (1 << 63) | 100 | (10 << 8)),
        ]);
        assert_eq!(tsc_mhz_for_family(0x17, &fam17), Some(2000));
        assert_eq!(nominal_p0_mhz_for_family(0x17, &fam17), Some(2500));

        let fam1a = MockMsrs([
            (PSTATE_CURRENT_LIMIT.index(), 1),
            (PSTATE_0.index(), (1 << 63) | 640),
            (PSTATE_0.offset(1).index(), (1 << 63) | 400),
        ]);
        assert_eq!(tsc_mhz_for_family(0x1a, &fam1a), Some(3200));
        assert_eq!(nominal_p0_mhz_for_family(0x1a, &fam1a), Some(3200));
    }
}
