//! GM45 romstage work following DDR3 training (coreboot gm45/pm.c,
//! pcie.c and iommu.c). ICH9 DMI setup follows training/PM and precedes this.

use super::IntelGm45;
use super::regs::{
    Deven, DmiBar, DmiLinkCap, DmiLinkCtl, EpBar, Esd, LinkDecl, MchBar, PortVcCap1, SdvoCtl,
    Stepping, Vc0Rctl, Vc1Rcap, Vc1Rctl, Vc1Status,
};
use crate::gmch::poll::wait_clear;
use fstart_core::services::ServiceError;
use fstart_pci::ecam::EcamDevice;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

const VC_POLL_LIMIT: u32 = 0x7_ffff;

impl IntelGm45 {
    fn init_peg(&self, stepping: Stepping, peg_x16: bool) {
        let peg = EcamDevice::new(0, 1, 0);
        // Coreboot gm45/pcie.c init_pcie() + setup_aspm() PEG sequence.
        self.hostbridge().deven.modify(Deven::PEG::SET);

        peg.and8_or8(0x224, !31, if peg_x16 { 16 } else { 0 } | 1);
        peg.and16(0x224, !(1 << 8));
        // Slot 0, power limit 75 * 10^0 W.
        peg.write32(0xb4, 75 << 7);
        // GPEs.
        peg.or8(0xec, 7);
        // VC0: TC0 only, VC0 only.
        peg.and8(0x114, 1);
        peg.and8(0x104, !7);

        // Prerequisites for PEG ASPM (coreboot gm45/pcie.c setup_aspm()).
        peg.or32(0x200, 3 << 13);
        peg.and32(0x0f0, !((1 << 27) | (1 << 26)));
        peg.or32(0x0f0, 3 << 24);
        peg.and32(0x0f4, !(1 << 4));
        peg.or32(0x0fc, 1 | (1 << 1) | (1 << 4));
        peg.and32(0x0fc, !(7 << 5));
        peg.or32(0x0b0, 3);
        peg.or32(0x0f0, 3 << 24);

        if stepping == Stepping::B1 {
            peg.or32(0x0f0, 1 << 31);
            peg.or32(0x0fc, 1 << 10);
        } else {
            peg.and32(0x0f0, !(1 << 31));
            peg.and32(0x0fc, !(1 << 10));
            peg.or32(0x0fc, 1 << 14);
        }
        // All supported GM45 steppings are B1 (5) or later.
        peg.and32(0x0fc, !(1 << 13));

        peg.and32(0xa08, !(1 << 15));
        peg.or32(0xa84, 1 << 8);
        peg.and32(0xb14, !(1 << 17));
        peg.or32(0xb00, (3 << 8) | (7 << 3));
        peg.and32(0xa84, !(1 << 8));
        peg.or32(0xa84, 1 << 8);
        peg.modify32(0xb04, !(0x1f << 23), 0x0e << 23);
        peg.or32(0xb04, 1 << 31);
        peg.modify32(0xb04, !(0x03 << 29), 0x01 << 29);
    }

    pub(super) fn post_dram_pcie(&self, stepping: Stepping) -> Result<(), ServiceError> {
        let peg_enabled = self.hostbridge().deven.is_set(Deven::PEG);
        let sdvo_enabled = self.mchbar().reg(MchBar::SDVO_CTL).is_set(SdvoCtl::ENABLED);
        let peg_x16 = peg_enabled && !sdvo_enabled;

        let lpc = EcamDevice::new(0, 0x1f, 0);
        let aspm = match lpc.read16(2) {
            0x2917 | 0x2919 => 3u16,
            0x2912 | 0x2914 | 0x2916 | 0x2918 => 1u16,
            _ => return Err(ServiceError::HardwareError),
        };
        let rcba_reg = lpc.read32(0xf0);
        let rcba = rcba_reg & 0xffff_c000;
        if rcba == 0 || rcba_reg & 1 == 0 {
            return Err(ServiceError::HardwareError);
        }

        let ep = self.epbar();
        let dmi = self.dmibar();

        // Coreboot clears only VC0's low byte [7:1]; upper control fields
        // must survive this setup.
        ep.reg(EpBar::VC0).modify(Vc0Rctl::TC_VC_MAP.val(0));
        ep.reg(EpBar::PORT_CAP)
            .modify(PortVcCap1::EXTENDED_VC_COUNT.val(1));
        ep.reg(EpBar::MTS).set(0x0a0a_0a0a);
        ep.reg(EpBar::VC1_CAP)
            .modify(Vc1Rcap::MAX_TIME_SLOTS.val(10));
        ep.reg(EpBar::VC1)
            .modify(Vc1Rctl::VC_ID.val(1) + Vc1Rctl::TC_VC_MAP.val(0x40));
        for i in 0..8 {
            ep.reg(EpBar::pat(i))
                .set(if i == 7 { 0x5555 } else { 0x5555_5555 });
        }
        ep.reg(EpBar::VC1).modify(Vc1Rctl::ARB_LOAD::SET);
        wait_clear(
            &ep.reg(EpBar::VC1_STATUS),
            Vc1Status::ARB_STATUS,
            VC_POLL_LIMIT,
        )?;
        ep.reg(EpBar::VC1).modify(Vc1Rctl::ENABLE::SET);
        wait_clear(
            &ep.reg(EpBar::VC1_STATUS),
            Vc1Status::NEGOTIATION_PENDING,
            VC_POLL_LIMIT,
        )?;

        dmi.reg(DmiBar::VC0).modify(Vc0Rctl::TC_VC_MAP.val(0));
        dmi.reg(DmiBar::PORT_CAP)
            .modify(PortVcCap1::EXTENDED_VC_COUNT.val(1));
        dmi.reg(DmiBar::VC1)
            .modify(Vc1Rctl::VC_ID.val(1) + Vc1Rctl::TC_VC_MAP.val(0x40));
        dmi.reg(DmiBar::VC1).modify(Vc1Rctl::ENABLE::SET);
        wait_clear(
            &dmi.reg(DmiBar::VC1_STATUS),
            Vc1Status::NEGOTIATION_PENDING,
            VC_POLL_LIMIT,
        )?;

        let ctl = dmi.reg(DmiBar::CTL);
        ctl.set(((ctl.get() | (3 << 13)) & !((1 << 21) | (3 << 26))) | (2 << 26));
        dmi.reg(DmiBar::CIR).set(0x8600_0040);
        let fc_reg = dmi.reg(DmiBar::FC);
        let fc = ((fc_reg.get() | 0x13) & !(1 << 11))
            | if !stepping.is_b2_or_later() {
                1 << 11
            } else {
                0
            };
        fc_reg.set(fc);
        // DMILCTL2 de-emphasis was cleared before raminit; do not replay it.
        let f4 = dmi.reg(DmiBar::F4);
        f4.set(f4.get() & !(1 << 4));
        let f0 = dmi.reg(DmiBar::F0);
        f0.set(f0.get() | (3 << 24));
        for timeout in DmiBar::TIMEOUTS {
            dmi.reg(timeout).set(0x0705_0880);
        }
        // Write-once DMI registers are latched after VC1 setup.
        for lock in DmiBar::LOCKS {
            let reg = dmi.reg(lock);
            reg.set(reg.get());
        }
        if peg_enabled {
            self.init_peg(stepping, peg_x16);
        }

        // Coreboot setup_aspm: DMI prerequisites, then write-once LCTL.
        // DMI clock gating and L0s/L1 exit timing (gm45/pcie.c).
        let f00 = dmi.reg(DmiBar::F00);
        f00.set(f00.get() | (3 << 8) | (7 << 3));
        let f14 = dmi.reg(DmiBar::F14);
        f14.set(f14.get() & !(1 << 17));
        let e1c = dmi.reg(DmiBar::E1C);
        e1c.set((e1c.get() | 1) & !(1 << 8));
        let e2c = dmi.reg(DmiBar::E2C);
        e2c.set((e2c.get() & !(15 << 20)) | (13 << 20));
        e2c.set(0x88d0_7333);

        // The host and southbridge must advertise matching L0s/L1 support.
        let lctl = dmi.reg(DmiBar::LINK_CTL);
        lctl.set(lctl.get() | DmiLinkCtl::ASPM.val(aspm).value);
        dmi.reg(DmiBar::LINK_CAP)
            .modify(DmiLinkCap::L0S_EXIT_LAT.val(2) + DmiLinkCap::L1_EXIT_LAT.val(2));
        let cap2 = dmi.reg(DmiBar::CAP2);
        cap2.set(cap2.get() & !((3 << 20) | 0xff00_0000));
        dmi.reg(DmiBar::ESD).modify(Esd::COMPONENT_ID.val(1));
        dmi.reg(DmiBar::LINK1)
            .write(LinkDecl::TARGET_COMPONENT.val(2) + LinkDecl::VALID::SET);
        dmi.reg(DmiBar::LINK1_ADDR).set(rcba);
        dmi.reg(DmiBar::LINK2)
            .modify(LinkDecl::LOW24.val((1 << 16) | 1));
        dmi.reg(DmiBar::LINK2_ADDR).set(self.config.mchbar as u32);
        ep.reg(EpBar::ESD).modify(Esd::COMPONENT_ID.val(1));
        ep.reg(EpBar::LINK1)
            .modify(LinkDecl::LOW24.val((1 << 16) | 1));
        ep.reg(EpBar::LINK1_ADDR).set(self.config.dmibar as u32);
        if peg_enabled {
            ep.reg(EpBar::LINK2).modify(LinkDecl::VALID::SET);
        }
        Ok(())
    }

    /// Coreboot gm45 `init_iommu()`'s ME test: HECI (0:3.0) answers. DEVEN
    /// can enable 0:3.0 while no ME firmware runs, so DEVEN is not enough.
    pub(super) fn me_active() -> bool {
        EcamDevice::new(0, 3, 0).read8(0x08) != 0xff
    }

    pub(super) fn post_dram_iommu(&self, stepping: Stepping) {
        let mch = self.mchbar();
        mch.reg(MchBar::IOMMU_VC1).set(0xfed9_0001);
        mch.reg(MchBar::IOMMU_GFX).set(if stepping == Stepping::B2 {
            0
        } else {
            0xfed9_1001
        });
        mch.reg(MchBar::IOMMU_ME)
            .set(if Self::me_active() { 0xfed9_2001 } else { 0 });
        mch.reg(MchBar::IOMMU_VC0).set(0xfed9_3001);
        if stepping == Stepping::B3 {
            self.enable_b3_iommu_workaround();
            let peg = EcamDevice::new(0, 1, 0);
            if peg.read8(0x08) != 0xff {
                peg.or32(0xfc, 1 << 15);
            }
        }
        self.enable_iommu_final();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gm45_vc1_wait_is_bounded() {
        let mut memory = [0u32; 0x1000 / 4];
        // SAFETY: aligned 4 KiB backing buffer for DMIBAR.
        let dmi = unsafe { DmiBar::new(memory.as_mut_ptr() as u64) };
        let status = dmi.reg(DmiBar::VC1_STATUS);
        assert!(wait_clear(&status, Vc1Status::NEGOTIATION_PENDING, VC_POLL_LIMIT).is_ok());
        status.write(Vc1Status::NEGOTIATION_PENDING::SET);
        assert!(matches!(
            wait_clear(&status, Vc1Status::NEGOTIATION_PENDING, VC_POLL_LIMIT),
            Err(ServiceError::Timeout)
        ));
    }
}
