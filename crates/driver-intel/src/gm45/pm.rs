//! GM45 post-training power setup, coreboot gm45/pm.c `init_pm(..., 0)`.
//! Frequency-scaling tables are deliberately not invoked by this romstage path.

use super::IntelGm45;
use super::raminit::MemClock;
use super::regs::{ClkCfg, ClkCfgLow, CpuCores, FsbClock, MchBar, Stepping};
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FsbPmValues {
    frequency: u16,
    c16: u8,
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

        let c14 = mch.reg(MchBar::PM_C14);
        let c16 = mch.reg(MchBar::PM_C16);
        let igd_gate = mch.reg(MchBar::IGD_GATE);
        let fc0 = mch.reg(MchBar::PM_FC0);
        let f80 = mch.reg(MchBar::PM_F80);
        let arb0 = mch.reg(MchBar::PM_ARB0);
        let arb1 = mch.reg(MchBar::PM_ARB1);
        let arb2 = mch.reg(MchBar::PM_ARB2);
        let fsb0 = mch.reg(MchBar::PM_FSB0);
        let fsb1 = mch.reg(MchBar::PM_FSB1);
        let fsb2 = mch.reg(MchBar::PM_FSB2);
        let misc0 = mch.reg(MchBar::PM_MISC0);
        let misc1 = mch.reg(MchBar::PM_MISC1);
        let misc2 = mch.reg(MchBar::PM_MISC2);
        let b00 = mch.reg(MchBar::PM_B00);
        let bd8 = mch.reg(MchBar::PM_BD8);
        let ffc = mch.reg(MchBar::PM_FFC);

        c14.set(0);
        mch.reg(MchBar::PM_C20).set(0);
        fc0.set(0x001f_00fd);
        fc0.set(fc0.get() | (3 << 25) | (1 << 11));
        mch.reg(MchBar::PM_FB0).set(3);
        igd_gate.set(igd_gate.get() | 2);
        mch.reg(MchBar::PM_C3A).set(v.frequency);
        c16.set((c16.get() & !0x7f) | u16::from(v.c16));
        mch.reg(MchBar::PM_FB8).set(3);
        mch.reg(MchBar::PM_C38).set(v.frequency);
        igd_gate.set(igd_gate.get() | (1 << 5));
        c16.set(c16.get() | (3 << 12));
        mch.reg(MchBar::PM_F60).set(0x0103_0419);
        mch.reg(MchBar::PM_F00).set(v.f00);
        mch.reg(MchBar::PM_F04).set(v.f04);
        mch.reg(MchBar::PM_F08).set(0x730f);
        mch.reg(MchBar::PM_F0C).set(v.f0c);
        f80.set(f80.get() | (1 << 31));

        arb0.set(
            (arb0.get() & !((0x3f << 24) | (1 << 19)))
                | if cores == CpuCores::Quad { 1 << 24 } else { 0 }
                | (1 << 13)
                | (1 << 21)
                | (1 << 9),
        );
        fsb0.set(
            (fsb0.get()
                & !((if b2_plus { 1 << 30 } else { 0 }) | (1 << 29) | (3 << 21) | (1 << 16)))
                | if b2_plus && fsb != FsbClock::Mhz1067 {
                    1 << 30
                } else {
                    0
                }
                | if b2_plus { (1 << 28) | (1 << 25) } else { 0 }
                | if fsb != FsbClock::Mhz667 { 1 << 21 } else { 0 }
                | (1 << 3)
                | u32::from(b3_or_a1),
        );
        arb1.set(
            (arb1.get() & !(3 << 24))
                | (1 << 31)
                | if cores == CpuCores::Dual { 1 << 26 } else { 0 }
                | (1 << 21)
                | (2 << 24)
                | (3 << 4)
                | if b3_or_a1 { 1 << 30 } else { 0 },
        );
        misc0.set((misc0.get() & !7) | 4);
        misc1.set(misc1.get() | (1 << 29) | (1 << 11) | if b3_or_a1 { 1 << 21 } else { 0 });
        b00.set((b00.get() & !1) | (1 << 7));
        fsb1.set(
            (fsb1.get() & !(if fsb == FsbClock::Mhz1067 { !2u8 } else { 0 }))
                | if fsb == FsbClock::Mhz1067 { 0 } else { 1 << 6 },
        );
        fsb2.set(fsb2.get() | 3 | (1 << 2) | if b3_or_a1 { 1 << 4 } else { 0 });
        if misc0.get() & (1 << 8) != 0 {
            misc0.set(misc0.get() & !(7 << 4));
        }
        misc2.set(misc2.get() | (1 << 1));
        bd8.set(bd8.get() | (3 << 2));
        if b3_or_a1 {
            c14.set(c14.get() | (1 << 1));
        }
        ffc.set((ffc.get() & !0x7ff) | 0x7c0);
        arb2.set((arb2.get() & !(0xff << 2)) | (0xaa << 2));
        if stepping == Stepping::ConversionA1 {
            arb0.set(arb0.get() | (1 << 12));
            misc1.set(misc1.get() | (3 << 22));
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
            arb1.set(arb1.get() & !(1 << 31));
        }
        // Only this conditional last write touches the upper CLKCFG half.
        if fsb == FsbClock::Mhz1067 && mem_clock == MemClock::Mhz333 {
            mch.reg(MchBar::CLKCFG).modify(ClkCfg::UPPER_GATE::CLEAR);
        }
    }

    pub(super) fn mark_post_dram(&self) {
        self.mchbar().reg(MchBar::SCRATCHPAD).set(0xcafe);
    }

    pub(super) fn enable_b3_iommu_workaround(&self) {
        let ffc = self.mchbar().reg(MchBar::PM_FFC);
        ffc.set(ffc.get() | (1 << 4));
    }

    pub(super) fn enable_iommu_final(&self) {
        let misc1 = self.mchbar().reg(MchBar::PM_MISC1);
        misc1.set(misc1.get() | (1 << 3));
    }
}
