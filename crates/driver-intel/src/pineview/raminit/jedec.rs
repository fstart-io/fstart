//! JEDEC DDR2 initialization sequences: MRS/EMRS commands, misc, ZQCL.

use super::SysInfo;
use crate::pineview::regs::{MchBar, mchbar};

const NOP_CMD: u8 = 1 << 1;
const PRE_CHARGE_CMD: u8 = 1 << 2;
const MRS_CMD: u8 = (1 << 2) | (1 << 1);
const EMRS_CMD: u8 = 1 << 3;
const EMRS1_CMD: u8 = EMRS_CMD | (1 << 4);
const EMRS2_CMD: u8 = EMRS_CMD | (1 << 5);
const EMRS3_CMD: u8 = EMRS_CMD | (1 << 5) | (1 << 4);
const CBR_CMD: u8 = (1 << 3) | (1 << 2);
const NORMAL_OP_CMD: u8 = (1 << 3) | (1 << 2) | (1 << 1);

/// Send a DDR2 command via the JEDEC register.
///
/// Ported from coreboot `sdram_jedec()`. The command value is written
/// to bits [5:1] of C0JEDEC. The MRS/EMRS value is used as a
/// 32-bit address that is read (triggering the DRAM command).
fn send_jedec_cmd(mch: &MchBar, rank: u8, jmode: u8, jval: u16) {
    let addr: u32 = ((jval as u32) << 3) | ((rank as u32) * (1 << 27));

    let v = mch.read8(mchbar::C0JEDEC);
    mch.write8(mchbar::C0JEDEC, (v & !0x3E) | jmode);

    // Issue the command by reading from the computed address. On real
    // hardware this triggers the DRAM command via the MC. This is an
    // intentional physical DRAM strobe; use inline assembly
    // rather than constructing a Rust pointer to an arbitrary physical
    // address, which would be undefined behavior even with volatile access.
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
    unsafe { fstart_arch::x86::read_phys32(addr as usize) };
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);

    crate::ich7::HPET.delay_us(2);
}

pub fn jedec_init(si: &SysInfo, mch: &MchBar) {
    let cas = si.selected_timings.cas;
    let twr = si.selected_timings.twr;

    // MRS value: CAS[6:4] | WR[11:9] | BL=4 interleaved[1:0]=3 | BT[3]=1.
    // The first MRS adds DLL reset bit 8; the later MRS intentionally clears it.
    let mrs: u16 = ((cas as u16) << 4)
        | (((twr.wrapping_sub(1)) as u16) << 9)
        | (1 << 3) // BT = interleaved
        | 0x03; // BL = 4 (interleaved) + trailing 1

    // RTT_NOM: 150 Ω (bit 2). Dual-DIMM adds bit 6 for stronger
    // termination (50 Ω) due to additional bus loading.  This
    // matches coreboot’s `rank_is_populated(dimms, 0, 0) &&
    // rank_is_populated(dimms, 0, 2)` check — rank 2 = DIMM 1’s
    // first rank, so the condition is "both DIMMs populated".
    // A single dual-rank DIMM keeps 150 Ω (correct for DDR2 ODT).
    let mut rttnom: u16 = 1 << 2;
    let d0_pop = si.dimm_populated(0);
    let d1_pop = si.dimm_populated(1);
    if d0_pop && d1_pop {
        rttnom |= 1 << 6;
    }

    // 200 µs settling time.
    crate::ich7::HPET.delay_us(200);

    // The temporary DRB map packs populated ranks into consecutive 128 MiB
    // regions. JEDEC address strobes use that packed index, not the physical
    // rank slots used by DRA/CKE (which may have gaps).
    let mut rank = 0;
    for r in 0..super::RANKS_PER_CHANNEL {
        let dimm_idx = r / 2;
        let rank_in_dimm = (r % 2) as u8;
        let populated = si.dimms[dimm_idx]
            .as_ref()
            .is_some_and(|d| d.card_type != 0 && rank_in_dimm < d.ranks);
        if !populated {
            continue;
        }

        send_jedec_cmd(mch, rank, NOP_CMD, 0);
        send_jedec_cmd(mch, rank, PRE_CHARGE_CMD, 0);
        send_jedec_cmd(mch, rank, EMRS2_CMD, 0);
        send_jedec_cmd(mch, rank, EMRS3_CMD, 0);
        send_jedec_cmd(mch, rank, EMRS1_CMD, rttnom);
        send_jedec_cmd(mch, rank, MRS_CMD, mrs | (1 << 8));
        send_jedec_cmd(mch, rank, PRE_CHARGE_CMD, 0);
        send_jedec_cmd(mch, rank, CBR_CMD, 0);
        send_jedec_cmd(mch, rank, CBR_CMD, 0);
        send_jedec_cmd(mch, rank, MRS_CMD, mrs);
        send_jedec_cmd(mch, rank, EMRS1_CMD, rttnom | (7 << 7));
        send_jedec_cmd(mch, rank, EMRS1_CMD, rttnom);
        rank += 1;
    }

    fstart_log::info!("raminit: JEDEC init complete (CAS={}, WR={})", cas, twr);
}

pub fn sdram_misc(si: &SysInfo, mch: &MchBar) {
    let reg32 = (4u32 << 13) | (6 << 8);
    let v = mch.read32(mchbar::C0DYNRDCTRL);
    mch.write32(mchbar::C0DYNRDCTRL, (v & !(0x3FF << 8)) | reg32);
    let v = mch.read8(mchbar::C0DYNRDCTRL);
    mch.write8(mchbar::C0DYNRDCTRL, v & !(1 << 7));
    // Byte access — coreboot: mchbar_setbits8(C0REFRCTRL + 3, 1 << 0)
    let v = mch.read8(mchbar::C0REFRCTRL + 3);
    mch.write8(mchbar::C0REFRCTRL + 3, v | (1 << 0));

    if si.boot_path != crate::BootPath::S3Resume {
        let v = mch.read8(mchbar::C0JEDEC);
        mch.write8(mchbar::C0JEDEC, (v & !0x0E) | NORMAL_OP_CMD);
        let v = mch.read8(mchbar::C0JEDEC);
        mch.write8(mchbar::C0JEDEC, v & !(3 << 4));
    } else {
        sdram_zqcl(si, mch);
    }

    fstart_log::info!("raminit: misc configured");
}

pub fn sdram_zqcl(si: &SysInfo, mch: &MchBar) {
    if si.boot_path == crate::BootPath::S3Resume {
        mch.setbits32(mchbar::C0CKECTRL, 1 << 27);
        let v = mch.read8(mchbar::C0JEDEC);
        mch.write8(mchbar::C0JEDEC, (v & !0x0E) | NORMAL_OP_CMD);
        let v = mch.read8(mchbar::C0JEDEC);
        mch.write8(mchbar::C0JEDEC, v & !(3 << 4));
        mch.setbits32(mchbar::C0REFRCTRL2, 3 << 30);
    }

    fstart_log::info!("raminit: ZQCL done");
}
