//! GM45 romstage work following DDR3 training (coreboot gm45/pm.c,
//! pcie.c and iommu.c). ICH9 DMI setup follows training/PM and precedes this.

use super::IntelGm45;
use super::regs::{
    Deven, DmiBar, DmiCap2, DmiCtl, DmiE1c, DmiE2c, DmiF00, DmiF0, DmiF4, DmiF14, DmiFc,
    DmiLinkCap, DmiLinkCtl, EpBar, Esd, LinkDecl, MchBar, PmFfc, PmMisc1, PortVcCap1, RemapBar,
    SdvoCtl, Stepping, Vc0Rctl, Vc1Rcap, Vc1Rctl, Vc1Status, remap,
};
use crate::gmch::poll::wait_clear;
use crate::ich9::ich9;
use fstart_core::services::ServiceError;
use fstart_pci::ecam::EcamDevice;
use fstart_pci::{PCI_EXP_LNKCTL, PCI_EXP_SLTCAP};
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

const VC_POLL_LIMIT: u32 = 0x7_ffff;
/// PCI Express capability of the PEG port (00:01.0).
const PEG_PCIE_CAP: u16 = 0xa0;

impl IntelGm45 {
    fn init_peg(&self, stepping: Stepping, peg_x16: bool) {
        let peg = EcamDevice::new(0, 1, 0);
        // Coreboot gm45/pcie.c init_pcie() + setup_aspm() PEG sequence.
        self.hostbridge().deven.modify(Deven::PEG::SET);

        peg.and8_or8(0x224, !31, if peg_x16 { 16 } else { 0 } | 1);
        peg.and16(0x224, !(1 << 8));
        // Slot 0, power limit 75 * 10^0 W.
        peg.write32(PEG_PCIE_CAP + PCI_EXP_SLTCAP, 75 << 7);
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
        peg.or32(PEG_PCIE_CAP + PCI_EXP_LNKCTL, 3);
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
        let aspm = match lpc.device_id() {
            ich9::DID_ICH9M_LPC_AMT | ich9::DID_ICH9M_LPC_BASE => {
                DmiLinkCtl::ASPM_L0S::SET + DmiLinkCtl::ASPM_L1::SET
            }
            ich9::DID_ICH9DH_LPC
            | ich9::DID_ICH9DO_LPC
            | ich9::DID_ICH9R_LPC
            | ich9::DID_ICH9_LPC => DmiLinkCtl::ASPM_L0S::SET,
            _ => return Err(ServiceError::HardwareError),
        };
        let rcba_reg = lpc.read32(ich9::RCBA);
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

        dmi.reg(DmiBar::CTL)
            .modify(DmiCtl::F13.val(3) + DmiCtl::BIT21::CLEAR + DmiCtl::F26.val(2));
        dmi.reg(DmiBar::CIR).set(0x8600_0040);
        dmi.reg(DmiBar::FC).modify(
            DmiFc::BIT0::SET
                + DmiFc::BIT1::SET
                + DmiFc::BIT4::SET
                + DmiFc::BIT11.val(u32::from(!stepping.is_b2_or_later())),
        );
        // DMILCTL2 de-emphasis was cleared before raminit; do not replay it.
        dmi.reg(DmiBar::F4).modify(DmiF4::BIT4::CLEAR);
        dmi.reg(DmiBar::F0).modify(DmiF0::F24.val(3));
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
        dmi.reg(DmiBar::F00)
            .modify(DmiF00::F8.val(3) + DmiF00::F3.val(7));
        dmi.reg(DmiBar::F14).modify(DmiF14::BIT17::CLEAR);
        dmi.reg(DmiBar::E1C)
            .modify(DmiE1c::BIT0::SET + DmiE1c::BIT8::CLEAR);
        dmi.reg(DmiBar::E2C).modify(DmiE2c::F20.val(13));
        dmi.reg(DmiBar::E2C).set(0x88d0_7333);

        // The host and southbridge must advertise matching L0s/L1 support.
        dmi.reg(DmiBar::LINK_CTL).modify(aspm);
        dmi.reg(DmiBar::LINK_CAP)
            .modify(DmiLinkCap::L0S_EXIT_LAT.val(2) + DmiLinkCap::L1_EXIT_LAT.val(2));
        dmi.reg(DmiBar::CAP2)
            .modify(DmiCap2::F20::CLEAR + DmiCap2::F24::CLEAR);
        dmi.reg(DmiBar::ESD).modify(Esd::COMPONENT_ID.val(1));
        dmi.reg(DmiBar::LINK1)
            .write(LinkDecl::TARGET_COMPONENT.val(2) + LinkDecl::VALID::SET);
        dmi.reg(DmiBar::LINK1_ADDR).set(rcba);
        dmi.reg(DmiBar::LINK2)
            .modify(LinkDecl::TARGET_COMPONENT.val(1) + LinkDecl::F1.val(0) + LinkDecl::VALID::SET);
        dmi.reg(DmiBar::LINK2_ADDR).set(self.config.mchbar as u32);
        ep.reg(EpBar::ESD).modify(Esd::COMPONENT_ID.val(1));
        ep.reg(EpBar::LINK1)
            .modify(LinkDecl::TARGET_COMPONENT.val(1) + LinkDecl::F1.val(0) + LinkDecl::VALID::SET);
        ep.reg(EpBar::LINK1_ADDR).set(self.config.dmibar as u32);
        if peg_enabled {
            ep.reg(EpBar::LINK2).modify(LinkDecl::VALID::SET);
        }
        Ok(())
    }

    /// Coreboot gm45 `init_iommu()`'s ME test: HECI (0:3.0) answers. DEVEN
    /// can enable 0:3.0 while no ME firmware runs, so DEVEN is not enough.
    pub(super) fn me_active() -> bool {
        EcamDevice::new(0, 3, 0).revision_id() != 0xff
    }

    pub(super) fn post_dram_iommu(&self, stepping: Stepping) {
        let mch = self.mchbar();
        let unit = |base: u32| RemapBar::BASE.val(base >> 12) + RemapBar::ENABLE::SET;
        mch.reg(MchBar::IOMMU_VC1).write(unit(remap::VC1));
        if stepping == Stepping::B2 {
            mch.reg(MchBar::IOMMU_GFX).set(0);
        } else {
            mch.reg(MchBar::IOMMU_GFX).write(unit(remap::GFX));
        }
        if Self::me_active() {
            mch.reg(MchBar::IOMMU_ME).write(unit(remap::ME));
        } else {
            mch.reg(MchBar::IOMMU_ME).set(0);
        }
        mch.reg(MchBar::IOMMU_VC0).write(unit(remap::VC0));
        if stepping == Stepping::B3 {
            mch.reg(MchBar::PM_FFC)
                .modify(PmFfc::B3_IOMMU_WORKAROUND::SET);
            let peg = EcamDevice::new(0, 1, 0);
            if peg.revision_id() != 0xff {
                peg.or32(0xfc, 1 << 15);
            }
        }
        mch.reg(MchBar::PM_MISC1).modify(PmMisc1::IOMMU_FINAL::SET);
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
