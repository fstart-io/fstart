//! The hardware-register portion of coreboot's `register_save_frame`.
//! This is not by itself a valid training-cache record: CPU, SPD/topology,
//! controller clock, and board policy must match before replay.

use super::{
    MchBar,
    configure_mc::{DdrioReg, io},
};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

const PER_CHANNEL: &[(u32, u32)] = &[
    (0x1204, 0x1208),
    (0x1214, 0x121c),
    (0x1404, 0x140c),
    (0x1808, 0x1810),
    (0x1a04, 0x1a0c),
    (0x1c14, 0x1c1c),
];
const COMMON: &[(u32, u32)] = &[(0x2000, 0x2008), (0x3a14, 0x3a1c), (0x3a24, 0x3a24)];
const MCMAIN: &[(u32, u32)] = &[
    (0x4000, 0x4014),
    (0x4024, 0x4028),
    (0x40d0, 0x40d0),
    (0x4220, 0x4224),
    (0x4294, 0x4294),
    (0x429c, 0x42a0),
    (0x42ec, 0x42fc),
    (0x4328, 0x4328),
    (0x438c, 0x4390),
];
const MISC: &[(u32, u32)] = &[
    (0x5884, 0x5888),
    (0x5890, 0x589c),
    (0x58a4, 0x58a4),
    (0x58d0, 0x58e4),
    (0x5880, 0x5880),
    (0x5000, 0x50dc),
    (0x59b8, 0x59b8),
];
/// Per-byte DDRIO DATA register count:
/// 16 rank train/per-bit + 1 tx_xtalk + 4 rx_offset_vdq + 8 shifted DATA regs.
const PER_BYTE_WORDS: usize = 16 + 1 + 4 + 8;
pub(super) const WORDS: usize = 2 * 9 * PER_BYTE_WORDS + 2 * 17 + 7 + 2 * 22 + 71;

const SHIFTED_DATA_REGS: [DdrioReg; 8] = [
    DdrioReg::OffsetComp,
    DdrioReg::Control1,
    DdrioReg::Control2,
    DdrioReg::VrefControl,
    DdrioReg::VsshiControl,
    DdrioReg::OffsetTrain,
    DdrioReg::Control0,
    DdrioReg::VrefAdjust,
];

#[cfg(test)]
pub(super) fn offsets(bdw: bool) -> [Option<u32>; WORDS] {
    let mut offsets = [None; WORDS];
    visit(bdw, |i, off| offsets[i] = Some(off));
    offsets
}

/// Visit every saved register slot. Haswell DDRIO DATA FUBs alias writes in
/// `0x80..=0xff` to `0x00..=0x7f`, so per-byte registers are enumerated
/// explicitly instead of spanning a single range. On Haswell, `rx_offset_vdq`
/// slots `1..4` are skipped (left zero in the frame).
fn visit(bdw: bool, mut f: impl FnMut(usize, u32)) {
    let mut i = 0;
    // Both channels and all nine byte lanes, even if ECC is disabled.
    for ch in 0..2 {
        for byte in 0..9 {
            for off in (0x00..=0x3c).step_by(4) {
                f(i, io(off, ch, 0, byte));
                i += 1;
            }
            f(i, io(0x48, ch, 0, byte));
            i += 1;
            if bdw {
                for rank in 0..4 {
                    f(i, io(0x50, ch, rank, byte));
                    i += 1;
                }
            } else {
                f(i, io(0x4c, ch, 0, byte));
                i += 4;
            }
            for reg in SHIFTED_DATA_REGS {
                f(i, reg.byte(bdw, ch, byte));
                i += 1;
            }
        }
    }
    let mut group = |base: u32, ranges: &[(u32, u32)]| {
        for &(first, last) in ranges {
            for off in (first..=last).step_by(4) {
                f(i, base + off);
                i += 1;
            }
        }
    };
    for ch in 0..2 {
        group(0x100 * ch, PER_CHANNEL);
    }
    group(0, COMMON);
    for ch in 0..2 {
        group(0x400 * ch, MCMAIN);
    }
    group(0, MISC);
    debug_assert_eq!(i, WORDS);
}

#[repr(transparent)]
#[derive(FromBytes, IntoBytes, KnownLayout, Immutable)]
pub struct TrainingRegisters([u32; WORDS]);
impl TrainingRegisters {
    pub const EMPTY: Self = Self([0; WORDS]);
    pub fn capture(&mut self, mch: MchBar, bdw: bool) {
        self.0.fill(0);
        visit(bdw, |i, off| self.0[i] = mch.read32(off));
    }
    /// # Safety
    /// Only replay validated cache data from the same CPU, memory and board
    /// wiring, at the restore-training point of the fast/warm/S3 schedule.
    pub unsafe fn restore(&self, mch: MchBar, bdw: bool) {
        visit(bdw, |i, off| mch.write32(off, self.0[i]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layout() {
        let hsw = offsets(false);
        assert_eq!(hsw[PER_BYTE_WORDS], Some(0x200));
        assert_eq!(hsw[9 * PER_BYTE_WORDS], Some(0x100));
        assert_eq!(hsw[17], Some(0x4c));
        assert_eq!(hsw[18], None);
        assert_eq!(hsw[21], Some(0x5c));
        assert_eq!(hsw[28], Some(0x78));
        assert_eq!(hsw[2 * 9 * PER_BYTE_WORDS], Some(0x1204));
        assert_eq!(hsw[WORDS - 1], Some(0x59b8));

        let bdw = offsets(true);
        assert_eq!(bdw[17], Some(0x50));
        assert_eq!(bdw[20], Some(0x5c));
        assert_eq!(bdw[21], Some(0x68));
        assert_eq!(bdw[28], Some(0x84));
        assert_eq!(bdw[WORDS - 1], Some(0x59b8));
    }
}
