//! Cold-boot DDR3-1067 training, from coreboot GM45 raminit_read_write_training.c.
//! The temporary sequential 128 MiB/rank map remains active throughout.

use super::super::regs::{Channel, MchBar, ReadLane, TrainingReadCtrl, WriteGroup};
use super::*;
use fstart_core::ConstVec;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use zerocopy::byteorder::{LE, U16, U32};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

const READ_PATTERN: [u32; 40] = [
    0xfefefefe, 0x7f7f7f7f, 0xbebebebe, 0xdfdfdfdf, 0xeeeeeeee, 0xf7f7f7f7, 0xfafafafa, 0xfdfdfdfd,
    0x00000000, 0x81818181, 0x40404040, 0x21212121, 0x10101010, 0x09090909, 0x04040404, 0x03030303,
    0x10101010, 0x11111111, 0xeeeeeeee, 0xefefefef, 0x10101010, 0x11111111, 0xeeeeeeee, 0xefefefef,
    0x10101010, 0xefefefef, 0x10101010, 0xefefefef, 0x10101010, 0xefefefef, 0x10101010, 0xefefefef,
    0x00000000, 0xffffffff, 0x00000000, 0xffffffff, 0x00000000, 0xffffffff, 0x00000000, 0x00000000,
];
const WRITE_PATTERN: [u32; 80] = [
    0xffffffff, 0x00000000, 0xffffffff, 0x00000000, 0xffffffff, 0x00000000, 0xffffffff, 0x00000000,
    0xffffffff, 0x00000000, 0xffffffff, 0x00000000, 0xffffffff, 0x00000000, 0xffffffff, 0x00000000,
    0xefefefef, 0x10101010, 0xefefefef, 0x10101010, 0xefefefef, 0x10101010, 0xefefefef, 0x10101010,
    0xefefefef, 0x10101010, 0xefefefef, 0x10101010, 0xefefefef, 0x10101010, 0xefefefef, 0x10101010,
    0xefefefef, 0xeeeeeeee, 0x11111111, 0x10101010, 0xefefefef, 0xeeeeeeee, 0x11111111, 0x10101010,
    0xefefefef, 0xeeeeeeee, 0x11111111, 0x10101010, 0xefefefef, 0xeeeeeeee, 0x11111111, 0x10101010,
    0x03030303, 0x04040404, 0x09090909, 0x10101010, 0x21212121, 0x40404040, 0x81818181, 0x00000000,
    0x03030303, 0x04040404, 0x09090909, 0x10101010, 0x21212121, 0x40404040, 0x81818181, 0x00000000,
    0xfdfdfdfd, 0xfafafafa, 0xf7f7f7f7, 0xeeeeeeee, 0xdfdfdfdf, 0xbebebebe, 0x7f7f7f7f, 0xfefefefe,
    0xfdfdfdfd, 0xfafafafa, 0xf7f7f7f7, 0xeeeeeeee, 0xdfdfdfdf, 0xbebebebe, 0x7f7f7f7f, 0xfefefefe,
];
const MASKS_ABC: [[u32; 2]; 4] = [
    [0x0000ffff, 0],
    [0xffff0000, 0],
    [0, 0x0000ffff],
    [0, 0xffff0000],
];
const MASKS_F: [[u32; 2]; 4] = [
    [0xff00ff00, 0],
    [0x00ff00ff, 0],
    [0, 0xff00ff00],
    [0, 0x00ff00ff],
];

// Represent both training positions as eighth-cycle coordinates. The hardware
// bounds, not an arbitrary iteration budget, terminate all searches.
fn read_parts(steps: i32) -> Result<(u32, u32), ServiceError> {
    if !(0..14 * 8).contains(&steps) {
        return Err(ServiceError::HardwareError);
    }
    Ok(((steps / 8) as u32, (steps % 8) as u32))
}

fn write_parts(steps: i32) -> Result<(u32, u32, u32), ServiceError> {
    if !(0..4 * 12 * 8).contains(&steps) {
        return Err(ServiceError::HardwareError);
    }
    Ok((
        (steps / (12 * 8)) as u32,
        ((steps / 8) % 12) as u32,
        (steps % 8) as u32,
    ))
}

fn set_read(mch: MchBar, ch: Channel, lane: usize, steps: i32) -> Result<(), ServiceError> {
    let (t, p) = read_parts(steps)?;
    mch.reg(MchBar::read_lane(ch, lane))
        .modify(ReadLane::T.val(t) + ReadLane::P.val(p));
    Ok(())
}

fn set_write(mch: MchBar, ch: Channel, group: usize, steps: i32) -> Result<(), ServiceError> {
    let (f, t, original_p) = write_parts(steps)?;
    // DDR3-1067: boundary correction and delay-select encoding from coreboot.
    let p = if (t == 9 && original_p >= 4) || (t == 10 && original_p < 4) {
        4
    } else {
        original_p
    };
    let d = if t <= 2 {
        3
    } else if t > 9 {
        1
    } else {
        0
    };
    mch.reg(MchBar::write_group(ch, group)).modify(
        WriteGroup::T.val(t) + WriteGroup::P.val(p) + WriteGroup::F.val(f) + WriteGroup::D.val(d),
    );
    Ok(())
}

// Coreboot's coarse search advances T, then backs up one T and scans P.
// Upper searches begin 1T (read) / 3T (write) beyond lower; both must
// start inside the good eye. An unbounded edge is an error, never a success.
fn find_eye(
    start: i32,
    stride: i32,
    upper_offset: i32,
    limit: i32,
    mut program: impl FnMut(i32) -> Result<(), ServiceError>,
    mut good: impl FnMut() -> bool,
) -> Result<i32, ServiceError> {
    let mut lower = start;
    loop {
        program(lower)?;
        if good() {
            break;
        }
        lower += stride;
        if lower >= limit {
            return Err(ServiceError::HardwareError);
        }
    }
    if lower >= stride {
        lower -= stride;
        loop {
            program(lower)?;
            if good() {
                break;
            }
            lower += 1;
            if lower >= limit {
                return Err(ServiceError::HardwareError);
            }
        }
    }
    // Coreboot treats an unobserved upper edge as non-fatal: retain the
    // starting value for a narrow eye, or clamp overflow to the last code.
    let mut upper = (lower + upper_offset).min(limit - 1);
    program(upper)?;
    if !good() {
        fstart_log::warn!("gm45: training upper search starts outside eye");
        return Ok((lower + upper) / 2);
    }
    loop {
        upper += stride;
        if upper >= limit {
            fstart_log::warn!("gm45: training upper edge clamped");
            return Ok((lower + limit - 1) / 2);
        }
        program(upper)?;
        if !good() {
            break;
        }
    }
    upper -= stride;
    loop {
        program(upper)?;
        if !good() {
            break;
        }
        upper += 1;
        if upper >= limit {
            fstart_log::warn!("gm45: training upper edge clamped");
            return Ok((lower + limit - 1) / 2);
        }
    }
    Ok((lower + upper) / 2)
}

// The first temporary rank starts at physical address zero. Rust's volatile
// pointer operations require non-null pointers even when page zero is mapped;
// use x86 memory operands for these bounded training-pattern accesses.
#[inline(always)]
fn read_training_word(address: usize) -> u32 {
    let value: u32;
    // SAFETY: callers use populated temporary rank addresses and aligned offsets
    // inside the identity-mapped DRAM test region.
    unsafe {
        core::arch::asm!(
            "mov {value:e}, dword ptr [{address}]",
            address = in(reg) address,
            value = out(reg) value,
            options(nostack, preserves_flags),
        );
    }
    value
}

#[inline(always)]
fn write_training_word(address: usize, value: u32) {
    // SAFETY: callers use populated temporary rank addresses and aligned offsets
    // inside the identity-mapped DRAM test region.
    unsafe {
        core::arch::asm!(
            "mov dword ptr [{address}], {value:e}",
            address = in(reg) address,
            value = in(reg) value,
            options(nostack, preserves_flags),
        );
    }
}

fn read_test(lane: usize, addresses: &[usize]) -> bool {
    let word_offset = lane & 4;
    let mask = 0xff << ((lane & 3) * 8);
    addresses.iter().all(|&addr| {
        (word_offset..320).step_by(8).all(|off| {
            let value = read_training_word(addr + off);
            value & mask == READ_PATTERN[off / 8] & mask
        })
    })
}

fn train_read(mch: MchBar, ch: Channel, addresses: &[usize]) -> Result<(), ServiceError> {
    for &addr in addresses {
        for off in (0..320).step_by(4) {
            write_training_word(addr + off, READ_PATTERN[off / 8]);
        }
    }
    for lane in 0..8 {
        mch.reg(MchBar::read_lane(ch, lane))
            .modify(ReadLane::TRAINED_EN.val(3));
        let mean = find_eye(
            0,
            8,
            8,
            14 * 8,
            |steps| set_read(mch, ch, lane, steps),
            || read_test(lane, addresses),
        )?;
        set_read(mch, ch, lane, mean)?;
    }
    Ok(())
}

fn write_test(mch: MchBar, addresses: &[usize], masks: [u32; 2]) -> bool {
    let misc1 = mch.reg(MchBar::MISC1);
    let misc0 = mch.reg(MchBar::MISC0);
    let read_ctrl = mch.reg(MchBar::TRAINING_READ_CTRL);
    let arbitration = misc1.extract();
    let control = misc0.extract();
    misc1.modify_no_read(arbitration, Misc1::WRITE_TRAINING.val(0xf));
    misc0.modify_no_read(control, Misc0::WRITE_TRAINING::SET);
    let good = addresses.iter().all(|&addr| {
        for off in (0..640).step_by(8) {
            let pattern = WRITE_PATTERN[off / 8];
            write_training_word(addr + off, pattern);
            write_training_word(addr + off + 4, pattern);
        }
        read_ctrl.modify(TrainingReadCtrl::BIT0::SET);
        (0..640).step_by(8).all(|off| {
            let pattern = WRITE_PATTERN[off / 8];
            let first = read_training_word(addr + off);
            let second = read_training_word(addr + off + 4);
            first & masks[0] == pattern & masks[0] && second & masks[1] == pattern & masks[1]
        })
    });
    misc1.set(arbitration.get());
    misc0.set(control.get());
    good
}

fn train_write(
    mch: MchBar,
    ch: Channel,
    addresses: &[usize],
    card_f: bool,
) -> Result<(), ServiceError> {
    let masks = if card_f { &MASKS_F } else { &MASKS_ABC };
    for (group, &mask) in masks.iter().enumerate() {
        let seed = mch.reg(MchBar::write_group(ch, group)).extract();
        // Coreboot seeds from existing F/T/P fields, starting one F earlier.
        let f = seed.read(WriteGroup::SEED_F) as i32 - 1;
        let t = seed.read(WriteGroup::SEED_T) as i32;
        let p = seed.read(WriteGroup::SEED_P) as i32;
        if t >= 12 {
            return Err(ServiceError::HardwareError);
        }
        let mean = find_eye(
            (f * 12 + t) * 8 + p,
            8,
            24,
            4 * 12 * 8,
            |steps| set_write(mch, ch, group, steps),
            || write_test(mch, addresses, mask),
        )?;
        set_write(mch, ch, group, mean)?;
    }
    Ok(())
}

fn read_write_training(
    mch: MchBar,
    dimms: &Ddr3Channels,
    layout: &RankLayout,
) -> Result<(), ServiceError> {
    for ch in Channel::ALL {
        let addrs = layout.channel_ranks(ch);
        if !addrs.is_empty() {
            train_read(mch, ch, addrs)?;
        }
    }
    super::reset_readwrite_pointers(mch);
    let card_f = dimms.dimms.map(|d| d.is_some_and(|d| d.raw_card == 5));
    let ch0 = layout.channel_ranks(Channel::A);
    let ch1 = layout.channel_ranks(Channel::B);
    if !ch0.is_empty() && card_f[0] == card_f[1] {
        // Same raw-card layout: channel A groups test every populated rank.
        let mut combined = ConstVec::<usize, 4>::new(0);
        for &addr in ch0.iter().chain(ch1.iter()) {
            combined = combined.push(addr);
        }
        train_write(mch, Channel::A, combined.as_slice(), card_f[0])?;
    } else {
        for ch in Channel::ALL {
            let addrs = layout.channel_ranks(ch);
            if !addrs.is_empty() {
                train_write(mch, ch, addrs, card_f[ch.index()])?;
            }
        }
    }
    super::reset_readwrite_pointers(mch);
    Ok(())
}

/// Trained read/write timing fields, replayed on S3 resume. Coreboot keeps
/// the same CxRDTy T/P and CxWRTy F/T/P fields in CMOS; fstart journals them
/// with the SPD they were trained on through the shared memory cache.
#[repr(C)]
#[derive(FromBytes, IntoBytes, Immutable, KnownLayout, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TrainingRecord {
    magic: [u8; 8],
    spd: [[u8; 128]; 2],
    clock_mhz: U16<LE>,
    cas: u8,
    /// 1 when DDR3-1067 read/write training ran; lower clocks train nothing.
    trained: u8,
    read: [U32<LE>; 16],
    write: [U32<LE>; 8],
}

const RECORD_MAGIC: [u8; 8] = *b"GM45DDR1";
/// CxRDTy: T, P and the trained-lane enables (3 << 25).
const READ_FIELDS: u32 = ReadLane::TRAINED_EN.mask << ReadLane::TRAINED_EN.shift
    | ReadLane::T.mask << ReadLane::T.shift
    | ReadLane::P.mask << ReadLane::P.shift;
/// CxWRTy: T, P, F and the derived delay select D.
const WRITE_FIELDS: u32 = WriteGroup::T.mask << WriteGroup::T.shift
    | WriteGroup::P.mask << WriteGroup::P.shift
    | WriteGroup::F.mask << WriteGroup::F.shift
    | WriteGroup::D.mask << WriteGroup::D.shift;

impl TrainingRecord {
    pub(crate) fn new(dimms: &Ddr3Channels, timing: &Ddr3Timing) -> Self {
        Self {
            magic: RECORD_MAGIC,
            spd: dimms.spd,
            clock_mhz: (timing.clock.mhz() as u16).into(),
            cas: timing.cas,
            trained: 0,
            read: [0.into(); 16],
            write: [0.into(); 8],
        }
    }

    /// Validate a journaled record against this boot's modules and timing.
    pub(crate) fn parse(bytes: &[u8], dimms: &Ddr3Channels, timing: &Ddr3Timing) -> Option<Self> {
        let record = Self::read_from_bytes(bytes).ok()?;
        let expected = Self::new(dimms, timing);
        (record.magic == RECORD_MAGIC
            && record.spd == expected.spd
            && record.clock_mhz == expected.clock_mhz
            && record.cas == expected.cas
            && record.trained == u8::from(timing.clock == MemClock::Mhz533)
            && record
                .read
                .iter()
                .all(|value| value.get() & !READ_FIELDS == 0)
            && record
                .write
                .iter()
                .all(|value| value.get() & !WRITE_FIELDS == 0))
        .then_some(record)
    }

    fn capture(&mut self, mch: MchBar) {
        for ch in Channel::ALL {
            for lane in 0..8 {
                self.read[ch.index() * 8 + lane] =
                    (mch.reg(MchBar::read_lane(ch, lane)).get() & READ_FIELDS).into();
            }
            for group in 0..4 {
                self.write[ch.index() * 4 + group] =
                    (mch.reg(MchBar::write_group(ch, group)).get() & WRITE_FIELDS).into();
            }
        }
        self.trained = 1;
    }

    /// Coreboot `read/write_training_restore_results()`, then pointer reset.
    pub(super) fn restore(&self, mch: MchBar) {
        for ch in Channel::ALL {
            for lane in 0..8 {
                let reg = mch.reg(MchBar::read_lane(ch, lane));
                reg.set((reg.get() & !READ_FIELDS) | self.read[ch.index() * 8 + lane].get());
            }
        }
        super::reset_readwrite_pointers(mch);
        for ch in Channel::ALL {
            for group in 0..4 {
                let reg = mch.reg(MchBar::write_group(ch, group));
                reg.set((reg.get() & !WRITE_FIELDS) | self.write[ch.index() * 4 + group].get());
            }
        }
        super::reset_readwrite_pointers(mch);
    }
}

/// Cold-boot DDR3-1067 read/write training and capture for future S3 resume.
pub(super) fn train_and_capture(
    mch: MchBar,
    dimms: &Ddr3Channels,
    layout: &RankLayout,
    record: &mut TrainingRecord,
) -> Result<(), ServiceError> {
    read_write_training(mch, dimms, layout)?;
    record.capture(mch);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gm45_training_math_and_lower_edges_fail_closed() {
        assert_eq!(read_parts(13 * 8 + 7), Ok((13, 7)));
        assert!(read_parts(14 * 8).is_err());
        assert!(read_parts(-1).is_err());
        assert_eq!(write_parts(2 * 96 + 9 * 8 + 5), Ok((2, 9, 5)));
        assert!(write_parts(-1).is_err());
        assert!(write_parts(4 * 96).is_err());
        let at = core::cell::Cell::new(0);
        let eye = find_eye(
            0,
            8,
            8,
            112,
            |s| {
                at.set(s);
                Ok(())
            },
            || (11..=45).contains(&at.get()),
        );
        assert_eq!(eye, Ok(28)); // lower 11, upper 46
        let at = core::cell::Cell::new(0);
        assert_eq!(
            find_eye(
                0,
                8,
                8,
                112,
                |s| {
                    at.set(s);
                    Ok(())
                },
                || at.get() >= 11,
            ),
            Ok((11 + 111) / 2),
        );
        assert_eq!(
            find_eye(
                0,
                8,
                8,
                112,
                |s| {
                    at.set(s);
                    Ok(())
                },
                || (11..=18).contains(&at.get()),
            ),
            Ok((11 + 19) / 2),
        );
        // The initial upper code may itself exceed the register's range.
        assert_eq!(
            find_eye(
                108,
                8,
                8,
                112,
                |s| {
                    assert!(s < 112);
                    at.set(s);
                    Ok(())
                },
                || at.get() >= 108,
            ),
            Ok((108 + 111) / 2),
        );
        assert!(find_eye(0, 8, 8, 112, |_| Ok(()), || false).is_err());
    }

    #[test]
    fn gm45_training_record_replays_only_onto_the_trained_modules() {
        let timing = Ddr3Timing {
            clock: MemClock::Mhz533,
            cas: 7,
            tck_256ns: 0,
            tras: 0,
            trp: 0,
            trcd: 0,
            twr: 0,
            trfc: 0,
            trd: 0,
            trrd: 0,
            tfaw: 0,
            twl: 0,
        };
        let dimms = Ddr3Channels {
            dimms: [None, None],
            spd: [[0x11; 128], [0x22; 128]],
        };
        let mut record = TrainingRecord::new(&dimms, &timing);
        record.trained = 1;
        record.read[3] = ((3 << 25) | (5 << 20) | (2 << 16)).into();
        record.write[7] = ((9 << 28) | (4 << 24) | (1 << 18)).into();
        let bytes = record.as_bytes();
        assert!(TrainingRecord::parse(bytes, &dimms, &timing) == Some(record));
        // Swapped module, other clock or CAS, or an untrained 1067 record.
        let mut swapped = dimms;
        swapped.spd[1][120] ^= 1;
        assert!(TrainingRecord::parse(bytes, &swapped, &timing).is_none());
        let slower = Ddr3Timing {
            clock: MemClock::Mhz400,
            ..timing
        };
        assert!(TrainingRecord::parse(bytes, &dimms, &slower).is_none());
        assert!(TrainingRecord::parse(bytes, &dimms, &Ddr3Timing { cas: 8, ..timing }).is_none());
        let untrained = TrainingRecord::new(&dimms, &timing);
        assert!(TrainingRecord::parse(untrained.as_bytes(), &dimms, &timing).is_none());
        // Bits outside the restored fields and truncated payloads are rejected.
        let mut stray = record;
        stray.read[0] = (1 << 31).into();
        assert!(TrainingRecord::parse(stray.as_bytes(), &dimms, &timing).is_none());
        assert!(TrainingRecord::parse(&bytes[1..], &dimms, &timing).is_none());
    }
}
