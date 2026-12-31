//! Cantiga reset preparation; an unprepared CF9 reset can power the board off.
//! Register sequence: coreboot gm45/early_reset.c and raminit.c.

use super::IntelGm45;
use super::regs::{Channel, ClkCfg, Dcc, Drc0, Drc1, Drc2, JedecControl, MchBar, PmStatus};
use crate::restart::Restart;
use fstart_pci::ecam::EcamDevice;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

fn prepare(mch: MchBar) {
    mch.reg(MchBar::CLKCFG)
        .modify(ClkCfg::POWER_UP.val(0) + ClkCfg::UPDATE::SET);
    for ch in Channel::ALL {
        let is_ch0 = ch == Channel::A;
        mch.reg(MchBar::drc0(ch))
            .modify(Drc0::RANKS.val(u32::from(is_ch0)));
        mch.reg(MchBar::drc1(ch))
            .modify(Drc1::NOT_POPULATED.val(if is_ch0 { 14 } else { 15 }));
        mch.reg(MchBar::drc2(ch))
            .modify(Drc2::NOT_POPULATED.val(if is_ch0 { 14 } else { 15 }));
        for pair in 0..2 {
            mch.reg(MchBar::drb(ch, pair)).set(0x0004_0004);
        }
    }
    mch.reg(MchBar::DCC).modify(Dcc::COMMAND::Nop);
}

impl IntelGm45 {
    pub(super) fn prepare_reset_geometry(&self) {
        let mch = self.mchbar();
        prepare(mch);
        let hb = self.hostbridge();
        hb.jedec_control.modify(JedecControl::DDR_RESET::CLEAR);
        hb.jedec_control.modify(JedecControl::DDR_RESET::SET);
        mch.reg(MchBar::DCC).modify(Dcc::INITIALIZED::SET);
    }

    fn cold_restart(&self) -> Restart {
        self.prepare_reset_geometry();
        Restart::system()
    }

    /// Bootblock raminit finished and left its scratchpad marker, with no RAM
    /// initialization in progress. True in every later stage of the same boot.
    pub(super) fn raminit_completed(&self) -> bool {
        self.mchbar().reg(MchBar::SCRATCHPAD).get() == 0xcafe
            && EcamDevice::new(0, 0x1f, 0).read8(0xa2) & (1 << 7) == 0
    }

    /// Coreboot romstage soft-reset and interrupted-raminit checks. Bootblock
    /// only: later stages see the same marker without GEN_RST_STS.
    pub(super) fn recover_early_reset(&self) -> Result<(), Restart> {
        let lpc = EcamDevice::new(0, 0x1f, 0);
        let power = lpc.read16(0xa4);
        lpc.write16(0xa4, power); // acknowledge sticky W1C reset status
        if self.mchbar().reg(MchBar::SCRATCHPAD).get() == 0xcafe && power & (1 << 9) == 0 {
            fstart_log::info!("gm45: completed warm boot needs a prepared reset");
            return Err(self.cold_restart());
        }
        let progress = lpc.read8(0xa2);
        if progress & (1 << 7) != 0 {
            lpc.write8(0xa2, progress & !(1 << 7));
            fstart_log::info!("gm45: interrupted RAM initialization, resetting");
            return Err(self.cold_restart());
        }
        Ok(())
    }

    pub(super) fn enter_raminit(&self) -> Result<(), Restart> {
        let lpc = EcamDevice::new(0, 0x1f, 0);
        lpc.or8(0xa2, 1 << 7);
        let pm_status = self.mchbar().reg(MchBar::PM_STATUS);
        let status = pm_status.extract();
        pm_status.set(status.get()); // W1C: write back read bits
        if status.is_set(PmStatus::WARM_RESET) && !status.is_set(PmStatus::SELF_REFRESH) {
            lpc.and8(0xa2, !(1 << 7));
            return Err(self.cold_restart());
        }
        Ok(())
    }

    pub(super) fn finish_raminit(&self) {
        EcamDevice::new(0, 0x1f, 0).and8(0xa2, !(1 << 7));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_geometry_matches_coreboot_and_preserves_unrelated_bits() {
        let mut words = [u32::MAX; 0x4000 / 4];
        // SAFETY: aligned 16 KiB backing buffer for MCHBAR.
        let mch = unsafe { MchBar::new(words.as_mut_ptr() as u64) };
        prepare(mch);
        assert_eq!(mch.reg(MchBar::drc0(Channel::A)).read(Drc0::RANKS), 1);
        assert_eq!(mch.reg(MchBar::drc0(Channel::B)).read(Drc0::RANKS), 0);
        assert_eq!(
            mch.reg(MchBar::drc1(Channel::A)).read(Drc1::NOT_POPULATED),
            14
        );
        assert_eq!(
            mch.reg(MchBar::drc2(Channel::B)).read(Drc2::NOT_POPULATED),
            15
        );
        assert_eq!(mch.reg(MchBar::drb(Channel::A, 1)).get(), 0x0004_0004);
        assert_eq!(mch.reg(MchBar::CLKCFG).read(ClkCfg::POWER_UP), 0);
        assert!(mch.reg(MchBar::CLKCFG).is_set(ClkCfg::UPDATE));
        assert_eq!(mch.reg(MchBar::DCC).read(Dcc::COMMAND), 1);
        assert_eq!(words[0x1210 / 4], u32::MAX);
    }
}
