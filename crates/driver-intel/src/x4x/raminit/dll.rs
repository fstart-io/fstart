//! Delay-locked loops, and the delays taken from them.

use super::super::regs::{Channel, FsbClock};
use super::controller::Controller;
use super::receive::ReceiveEnable;
use super::speed::{ControlGroup, Delay, Deskew, Dram, MemoryClock, ReadDelay, Speed};
use fstart_core::mmio::MmioWindow;
use fstart_core::services::ServiceError;
use zerocopy::{Immutable, IntoBytes, TryFromBytes};

/// The delays of a channel, as training refines them.
#[derive(Debug, Clone, Copy, TryFromBytes, IntoBytes, Immutable)]
#[repr(C)]
pub(super) struct ChannelDelays {
    pub dqs: [Delay; 8],
    pub dq: [Delay; 8],
    pub read: [ReadDelay; 8],
    pub receive: ReceiveEnable,
}

impl ChannelDelays {
    /// Whether every cached delay fits its hardware register fields.
    pub(super) fn is_valid(&self) -> bool {
        self.dqs.iter().all(Delay::is_valid)
            && self.dq.iter().all(Delay::is_valid)
            && self.read.iter().all(ReadDelay::is_valid)
            && self.receive.is_valid()
    }
}

impl Delay {
    /// One step later. Fails at the end of the range.
    pub(super) fn step_up(&mut self, speed: Speed) -> Result<(), ServiceError> {
        if self.pi < 6 {
            self.pi += 1;
        } else {
            self.pi = 0;
            if self.tap < speed.last_tap() {
                self.tap += 1;
            } else {
                self.tap = 0;
                match (self.quarter, self.half) {
                    (0 | 1, _) => self.quarter += 1,
                    (_, false) => {
                        self.half = true;
                        self.quarter -= 1;
                    }
                    (_, true) => return Err(ServiceError::HardwareError),
                }
            }
        }
        self.deskew = Deskew::at(speed, self.tap, self.pi);
        Ok(())
    }

    /// One step earlier. Fails at the end of the range.
    pub(super) fn step_down(&mut self, speed: Speed) -> Result<(), ServiceError> {
        if self.pi > 0 {
            self.pi -= 1;
        } else {
            self.pi = 6;
            if self.tap > 0 {
                self.tap -= 1;
            } else {
                self.tap = speed.last_tap();
                match (self.quarter, self.half) {
                    (1.., _) => self.quarter -= 1,
                    (0, true) => {
                        self.half = false;
                        self.quarter = 1;
                    }
                    (0, false) => return Err(ServiceError::HardwareError),
                }
            }
        }
        self.deskew = Deskew::at(speed, self.tap, self.pi);
        Ok(())
    }

    const fn fine(self) -> u8 {
        self.pi << 4 | self.tap
    }
}

impl Deskew {
    fn at(speed: Speed, tap: u8, pi: u8) -> Self {
        let (early_end, late_start) = match speed.clock() {
            MemoryClock::Mt667 | MemoryClock::Mt800 => ((3, 2), (10, 3)),
            MemoryClock::Mt1067 => ((2, 6), (8, 7)),
            MemoryClock::Mt1333 => ((3, 6), (11, 4)),
        };
        if (tap, pi) < early_end {
            Self::Early
        } else if (tap, pi) < late_start {
            Self::Off
        } else {
            Self::Late
        }
    }
}

/// Where a control signal group has its delay fields.
struct ControlFields {
    group: ControlGroup,
    register: u32,
    quarter: u8,
    early: u8,
    enable: u8,
    fine: u32,
}

const fn fields(
    group: ControlGroup,
    register: u32,
    (quarter, early, enable): (u8, u8, u8),
    fine: u32,
) -> ControlFields {
    ControlFields {
        group,
        register,
        quarter,
        early,
        enable,
        fine,
    }
}

const CONTROL_FIELDS: [ControlFields; 6] = [
    fields(ControlGroup::Clock0, 0x5a0, (14, 6, 10), 0x581),
    fields(ControlGroup::Clock1, 0x5a0, (16, 7, 11), 0x582),
    fields(ControlGroup::Control0, 0x59c, (24, 20, 21), 0x584),
    fields(ControlGroup::Control1, 0x59c, (27, 22, 23), 0x585),
    fields(ControlGroup::Control2, 0x598, (14, 12, 13), 0x586),
    fields(ControlGroup::Control3, 0x598, (10, 8, 9), 0x587),
];

pub(super) fn set_dqs(ch: MmioWindow, lane: usize, delay: Delay) {
    set_data_delay(ch, lane, delay, 1, 0x5b4, 0x520);
}

pub(super) fn set_dq(ch: MmioWindow, lane: usize, delay: Delay) {
    set_data_delay(ch, lane, delay, 0, 0x5a4, 0x500);
}

/// Set the delay of a lane, the same for all ranks. DQS (`strobe` 1) has its
/// fields next to those of DQ (`strobe` 0).
fn set_data_delay(ch: MmioWindow, lane: usize, delay: Delay, strobe: u32, deskew: u32, fine: u32) {
    let lane = lane as u32;
    let half = lane * 4 + strobe;
    ch.clrsetbits32(0x5fc, 1 << half, u32::from(delay.half) << half);
    let quarter = lane * 2 + strobe * 16;
    for rank in 0..4 {
        ch.clrsetbits32(
            deskew + rank * 4,
            0x201 << lane,
            u32::from(delay.deskew.enabled()) << (9 + lane)
                | u32::from(delay.deskew.early()) << lane,
        );
        ch.clrsetbits32(
            0x5c8 + rank * 4,
            3 << quarter,
            u32::from(delay.quarter) << quarter,
        );
        ch.clrsetbits8(fine + lane * 4 + rank, 0x7f, delay.fine());
    }
}

/// Set the read delay of a lane for one rank. Until training is over the
/// controller uses that of rank 0 for all ranks.
pub(super) fn set_read_delay(ch: MmioWindow, lane: usize, rank: u8, delay: ReadDelay) {
    let lane = lane as u32 * 4;
    let tap = rank * 4;
    ch.clrsetbits16(0x540 + lane, 0xf << tap, u16::from(delay.tap) << tap);
    let pi = rank * 3;
    ch.clrsetbits16(0x542 + lane, 0x7 << pi, u16::from(delay.pi) << pi);
}

/// Taps of the DLL that aligns the memory clock with the bus clock.
const SYNC_TAPS: u8 = 16;

impl Controller<'_> {
    pub(super) fn default_delays(&self) -> [ChannelDelays; 2] {
        let delays = self.setup.point.delays();
        [ChannelDelays {
            dqs: delays.dqs,
            dq: delays.dq,
            read: [delays.read; 8],
            receive: ReceiveEnable::default(),
        }; 2]
    }

    pub(super) fn program_delays(&self, delays: &[ChannelDelays; 2]) {
        for (channel, ch) in self.channels() {
            let delays = &delays[channel.index()];
            for lane in 0..8 {
                for rank in 0..4 {
                    set_read_delay(ch, lane, rank, delays.read[lane]);
                }
                set_dqs(ch, lane, delays.dqs[lane]);
                set_dq(ch, lane, delays.dq[lane]);
            }
        }
    }

    pub(super) fn program_dll(&self) {
        let mch = self.mch;
        let speed = self.setup.point.speed();
        let ddr3 = self.dram() == Dram::Ddr3;

        mch.clrsetbits16(0x180, 0x7e06, 0x0c04);
        mch.clrsetbits16(0x182, 0x03ff, 0x00c8);
        mch.clrsetbits16(0x18a, 0x1f1f, 0x0f0f);
        mch.clrsetbits16(0x1b4, 0x8020, 0x0100);
        mch.clrsetbits8(0x194, 0x77, 0x33);
        let charge = match speed.clock() {
            MemoryClock::Mt667 | MemoryClock::Mt1333 => 0xa,
            MemoryClock::Mt800 => 0x9,
            MemoryClock::Mt1067 => 0x7,
        };
        mch.clrsetbits16(0x19c, 0xf << 9 | 0xf, charge << 9 | charge);
        mch.clrsetbits16(0x19c, 0x2030, 0x2010);

        // Power up the DLLs, one part per microsecond.
        fstart_arch::udelay(1);
        mch.clrbits16(0x198, 1 << 8);
        mch.clrsetbits16(0x1c8, 0x1f, 0xd);
        fstart_arch::udelay(1);
        mch.clrbits8(0x190, 1);
        fstart_arch::udelay(1);
        mch.clrbits32(0x198, 0x1155_4000);
        fstart_arch::udelay(1);
        mch.clrbits32(0x198, 0x1455);
        fstart_arch::udelay(1);
        for bits in [0x1c, 0x03] {
            mch.clrbits8(0x583, bits);
            mch.clrbits8(0x983, bits);
            fstart_arch::udelay(1);
        }

        mch.clrsetbits32(0x1a0, 0x07ff_ffff, if ddr3 { 0x55_5801 } else { 0x55_1803 });
        mch.clrbits16(0x1b4, 0x800);
        if ddr3 {
            mch.clrsetbits8(0x1a8, 0xf0, 0x09);
        } else {
            mch.setbits8(0x1a8, 0xf0);
        }
        self.gate_unused_clocks();
        if ddr3 {
            mch.clrbits8(0x1a8, 1 << 0);
            mch.setbits8(0x1a8, 1 << 2);
        } else {
            mch.setbits8(0x1a8, 1 << 0);
            mch.clrbits8(0x1a8, 1 << 2);
        }

        mch.clrbits8(0x1a4, 1 << 7);
        mch.setbits8(0x1a4, 1 << 6);
        mch.setbits16(0x5f0, 1 << 10);
        for (_, ch) in self.channels() {
            ch.setbits16(0x5f0, 0x3fc);
            ch.clrbits32(0x5fc, 0xcccc_cccc);
            ch.clrsetbits8(0x5d9, 0xf0, if ddr3 { 0x60 } else { 0x70 });
            ch.write16(0x590, if ddr3 { 0xa955 } else { 0x5555 });
        }
        self.program_control_delays();
    }

    /// Stop the clocks and chip selects of ranks that are not there.
    fn gate_unused_clocks(&self) {
        let topology = &self.setup.topology;
        for channel in Channel::ALL {
            let ch = channel.window(self.mch);
            let bias = match (self.dram(), channel) {
                (Dram::Ddr3, Channel::A) => 3 << 12,
                _ => 0,
            };
            ch.clrsetbits16(0x59c, 3 << 12, bias);
            let absent = (0..4)
                .filter(|rank| topology.rank(channel, *rank).is_none())
                .fold(0, |mask, rank| mask | 0x111 << rank);
            ch.clrsetbits32(0x59c, 0xfff, absent);
            ch.clrbits8(0x594, 1);
            match self.dram() {
                Dram::Ddr2 => {
                    // Three clock pairs per slot.
                    let [a, b] = topology.slots(channel).map(|dimm| dimm.is_none());
                    let off = (u32::from(a) * 0x07) | (u32::from(b) * 0x38);
                    ch.clrsetbits32(0x5a0, 0x3f << 24, off << 24);
                }
                Dram::Ddr3 => {
                    let clocks = match channel {
                        Channel::A => [0x04, 0x01, 0x20, 0x08],
                        Channel::B => [0x01, 0x04, 0x08, 0x10],
                    };
                    for rank in topology.ranks(channel) {
                        ch.clrbits8(0x5a3, clocks[usize::from(rank)]);
                    }
                }
            }
        }
    }

    fn program_control_delays(&self) {
        let control = &self.setup.point.delays().control;
        for (_, ch) in self.channels() {
            for at in &CONTROL_FIELDS {
                let delay = control[at.group as usize];
                ch.clrsetbits32(
                    at.register,
                    3 << at.quarter | 1 << at.early | 1 << at.enable,
                    u32::from(delay.quarter) << at.quarter
                        | u32::from(delay.deskew.early()) << at.early
                        | u32::from(delay.deskew.enabled()) << at.enable,
                );
                ch.clrsetbits8(at.fine, 0x7f, delay.fine());
            }
            let command = control[ControlGroup::Command as usize];
            ch.clrsetbits8(0x598, 0x30, command.quarter << 4);
            ch.clrsetbits8(
                0x594,
                0x60,
                u8::from(command.deskew.early()) << 5 | u8::from(command.deskew.enabled()) << 6,
            );
            ch.clrsetbits8(0x580, 0x7f, command.fine());
        }
    }

    /// Align the memory clock with the bus clock.
    pub(super) fn synchronize(&self) -> Result<(), ServiceError> {
        let mch = self.mch;
        let speed = self.setup.point.speed();
        mch.clrbits16(0x180, 1 << 15 | 1 << 9);
        mch.setbits8(0x180, 1 << 2);

        let tap = self.find_sync_tap()?;
        if tap.is_none() {
            fstart_log::warn!("x4x: no common clock edge, running asynchronously");
            mch.clrbits8(0x1c8, 0x1f);
        }
        let synchronous = tap.is_some();
        let tap = tap.unwrap_or(0);
        mch.clrbits8(0x180, 1 << 7);
        match (speed, self.setup.fsb) {
            (Speed::Ddr3_1067, _) => self.load_sync_tap((tap + 3) % 12)?,
            (Speed::Ddr2_667, FsbClock::Mt800) => self.load_sync_tap((tap + 10) % 14)?,
            _ => {}
        }

        let select = match (speed.clock(), self.setup.fsb) {
            (MemoryClock::Mt1333, _) => 0x18,
            (MemoryClock::Mt667, FsbClock::Mt800) if synchronous => 0x10,
            (MemoryClock::Mt667, _) => 0x1a,
            _ if synchronous => 0x10,
            _ => 0x1a,
        };
        mch.clrbits8(0x188, 1);
        mch.clrsetbits8(0x188, 0x3e, select);
        mch.setbits8(0x188, 1);
        if speed.clock() == MemoryClock::Mt1333 {
            mch.setbits8(0x18c, 1);
        }
        Ok(())
    }

    /// The tap at which the clocks agree, or `None` if there is none.
    fn find_sync_tap(&self) -> Result<Option<u8>, ServiceError> {
        // Above 667 MT/s two taps in a row have to match.
        let first = match self.setup.point.speed().clock() {
            MemoryClock::Mt667 => self.search_sync_tap(0, u32::MAX)?,
            _ => self.search_sync_pair(0)?,
        };
        let Some(first @ 0..=1) = first else {
            return Ok(first);
        };
        // A match at the start may be the end of a window: find a real edge.
        let edge = self
            .search_sync_tap(first + 1, 0)?
            .map(|low| self.search_sync_pair(low + 1))
            .transpose()?
            .flatten();
        if edge.is_none() {
            self.load_sync_tap(0)?;
        }
        Ok(Some(edge.unwrap_or(0)))
    }

    /// The first tap from `from` on that reads `value`.
    fn search_sync_tap(&self, from: u8, value: u32) -> Result<Option<u8>, ServiceError> {
        for tap in from..SYNC_TAPS {
            if self.sync_tap_reads(tap, value)? {
                return Ok(Some(tap));
            }
        }
        Ok(None)
    }

    /// The second of the first two taps in a row that match.
    fn search_sync_pair(&self, mut from: u8) -> Result<Option<u8>, ServiceError> {
        while let Some(tap) = self.search_sync_tap(from, u32::MAX)? {
            if self.sync_tap_reads(tap + 1, u32::MAX)? {
                return Ok(Some(tap + 1));
            }
            from = tap + 2;
        }
        Ok(None)
    }

    fn sync_tap_reads(&self, tap: u8, value: u32) -> Result<bool, ServiceError> {
        if tap >= SYNC_TAPS {
            return Ok(false);
        }
        self.load_sync_tap(tap)?;
        Ok(self.mch.read32(0x184) == value)
    }

    fn load_sync_tap(&self, tap: u8) -> Result<(), ServiceError> {
        let mch = self.mch;
        mch.clrsetbits8(0x1c8, 0x1f, tap);
        mch.setbits8(0x180, 1 << 4);
        if fstart_arch::wait_us(1000, || mch.read8(0x180) & 1 << 4 == 0) {
            Ok(())
        } else {
            fstart_log::error!("x4x: the clock DLL does not load a tap");
            Err(ServiceError::Timeout)
        }
    }
}
