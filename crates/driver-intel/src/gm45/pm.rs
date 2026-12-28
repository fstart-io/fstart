//! GM45 post-training power setup, coreboot gm45/pm.c `init_pm(..., 0)`.
//! Frequency-scaling tables are deliberately not invoked by this romstage path.

use super::IntelGm45;
use super::raminit::MemClock;
use super::regs::{
    ClkCfg, ClkCfgLow, CpuCores, FsbClock, IgdGate, MchBar, PmArb0, PmArb1, PmArb2, PmB00, PmBd8,
    PmC14, PmC16, PmF80, PmFc0, PmFfc, PmFsb0, PmFsb1, PmFsb2, PmMisc0, PmMisc1, PmMisc2, Stepping,
};
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FsbPmValues {
    frequency: u16,
    c16: u16,
    f00: u32,
    f04: u32,
    f0c: u16,
}

const fn fsb_values(fsb: FsbClock) -> FsbPmValues {
    match fsb {
        FsbClock::Mhz667 => FsbPmValues {
            frequency: 0x0ea6,
            c16: 0x0e,
            f00: 0x600,
            f04: 0x1d80,
            f0c: 0x0b96,
        },
        FsbClock::Mhz800 => FsbPmValues {
            frequency: 0x1194,
            c16: 0x10,
            f00: 0x700,
            f04: 0x2380,
            f0c: 0x0c99,
        },
        FsbClock::Mhz1067 => FsbPmValues {
            frequency: 0x1777,
            c16: 0x15,
            f00: 0x900,
            f04: 0x2e80,
            f0c: 0x10a4,
        },
    }
}

impl IntelGm45 {
    pub(super) fn post_dram_pm(
        &self,
        stepping: Stepping,
        fsb: FsbClock,
        mem_clock: MemClock,
        cores: CpuCores,
    ) {
        let v = fsb_values(fsb);
        let mch = self.mchbar();
        let b2_plus = stepping.is_b2_or_later();
        let b3_or_a1 = stepping.is_b3_or_conv_a1();

        mch.reg(MchBar::PM_C14).set(0);
        mch.reg(MchBar::PM_C20).set(0);
        mch.reg(MchBar::PM_FC0).set(0x001f_00fd);
        mch.reg(MchBar::PM_FC0)
            .modify(PmFc0::F25.val(3) + PmFc0::BIT11::SET);
        mch.reg(MchBar::PM_FB0).set(3);
        mch.reg(MchBar::IGD_GATE).modify(IgdGate::BIT1::SET);
        mch.reg(MchBar::PM_C3A).set(v.frequency);
        mch.reg(MchBar::PM_C16).modify(PmC16::F0.val(v.c16));
        mch.reg(MchBar::PM_FB8).set(3);
        mch.reg(MchBar::PM_C38).set(v.frequency);
        mch.reg(MchBar::IGD_GATE).modify(IgdGate::BIT5::SET);
        mch.reg(MchBar::PM_C16).modify(PmC16::F12.val(3));
        mch.reg(MchBar::PM_F60).set(0x0103_0419);
        mch.reg(MchBar::PM_F00).set(v.f00);
        mch.reg(MchBar::PM_F04).set(v.f04);
        mch.reg(MchBar::PM_F08).set(0x730f);
        mch.reg(MchBar::PM_F0C).set(v.f0c);
        mch.reg(MchBar::PM_F80).modify(PmF80::BIT31::SET);

        mch.reg(MchBar::PM_ARB0).modify(
            PmArb0::F24.val(u32::from(cores == CpuCores::Quad))
                + PmArb0::BIT19::CLEAR
                + PmArb0::BIT21::SET
                + PmArb0::BIT13::SET
                + PmArb0::BIT9::SET,
        );
        let mut fsb0 = PmFsb0::BIT29::CLEAR
            + PmFsb0::F21.val(u32::from(fsb != FsbClock::Mhz667))
            + PmFsb0::BIT16::CLEAR
            + PmFsb0::BIT3::SET;
        if b2_plus {
            fsb0 += PmFsb0::BIT30.val(u32::from(fsb != FsbClock::Mhz1067))
                + PmFsb0::BIT28::SET
                + PmFsb0::BIT25::SET;
        }
        if b3_or_a1 {
            fsb0 += PmFsb0::BIT0::SET;
        }
        mch.reg(MchBar::PM_FSB0).modify(fsb0);
        let mut arb1 =
            PmArb1::BIT31::SET + PmArb1::F24.val(2) + PmArb1::BIT21::SET + PmArb1::F4.val(3);
        if cores == CpuCores::Dual {
            arb1 += PmArb1::BIT26::SET;
        }
        if b3_or_a1 {
            arb1 += PmArb1::BIT30::SET;
        }
        mch.reg(MchBar::PM_ARB1).modify(arb1);
        mch.reg(MchBar::PM_MISC0).modify(PmMisc0::F0.val(4));
        let mut misc1 = PmMisc1::BIT29::SET + PmMisc1::BIT11::SET;
        if b3_or_a1 {
            misc1 += PmMisc1::BIT21::SET;
        }
        mch.reg(MchBar::PM_MISC1).modify(misc1);
        mch.reg(MchBar::PM_B00)
            .modify(PmB00::BIT0::CLEAR + PmB00::BIT7::SET);
        mch.reg(MchBar::PM_FSB1)
            .modify(if fsb == FsbClock::Mhz1067 {
                // Everything but bit 1.
                PmFsb1::F0::CLEAR + PmFsb1::F2::CLEAR + PmFsb1::BIT6::CLEAR + PmFsb1::BIT7::CLEAR
            } else {
                PmFsb1::BIT6::SET
            });
        let mut fsb2 = PmFsb2::F0.val(3) + PmFsb2::BIT2::SET;
        if b3_or_a1 {
            fsb2 += PmFsb2::BIT4::SET;
        }
        mch.reg(MchBar::PM_FSB2).modify(fsb2);
        if mch.reg(MchBar::PM_MISC0).is_set(PmMisc0::BIT8) {
            mch.reg(MchBar::PM_MISC0).modify(PmMisc0::F4::CLEAR);
        }
        mch.reg(MchBar::PM_MISC2).modify(PmMisc2::BIT1::SET);
        mch.reg(MchBar::PM_BD8).modify(PmBd8::F2.val(3));
        if b3_or_a1 {
            mch.reg(MchBar::PM_C14).modify(PmC14::BIT1::SET);
        }
        mch.reg(MchBar::PM_FFC)
            .modify(PmFfc::F0::CLEAR + PmFfc::B3_IOMMU_WORKAROUND::CLEAR + PmFfc::F5.val(0x3e));
        mch.reg(MchBar::PM_ARB2).modify(PmArb2::F2.val(0xaa));
        if stepping == Stepping::ConversionA1 {
            mch.reg(MchBar::PM_ARB0).modify(PmArb0::BIT12::SET);
            mch.reg(MchBar::PM_MISC1).modify(PmMisc1::F22.val(3));
        }

        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        let super_lfm = unsafe { fstart_arch::x86::msr::rdmsr(0xee) } & (1 << 27) != 0;
        #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
        let super_lfm = false;

        let clkcfg_low = mch.reg(MchBar::CLKCFG_LOW);
        if super_lfm {
            clkcfg_low.modify(ClkCfgLow::NO_SLFM::CLEAR);
            clkcfg_low.modify(ClkCfgLow::SLFM::SET);
        } else {
            clkcfg_low.modify(ClkCfgLow::SLFM::CLEAR);
            clkcfg_low.modify(ClkCfgLow::NO_SLFM::SET);
            mch.reg(MchBar::PM_ARB1).modify(PmArb1::BIT31::CLEAR);
        }
        // Only this conditional last write touches the upper CLKCFG half.
        if fsb == FsbClock::Mhz1067 && mem_clock == MemClock::Mhz333 {
            mch.reg(MchBar::CLKCFG).modify(ClkCfg::UPPER_GATE::CLEAR);
        }
    }

    pub(super) fn mark_post_dram(&self) {
        self.mchbar().reg(MchBar::SCRATCHPAD).set(0xcafe);
    }
}
