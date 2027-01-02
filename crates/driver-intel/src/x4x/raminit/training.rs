//! Data training: center DQ on writes and DQS on reads in their windows.

use super::super::regs::Channel;
use super::controller::Controller;
use super::dll::{ChannelDelays, set_dq, set_read_delay};
use super::jedec::{rank_address, read_memory, write_memory};
use super::speed::{Delay, MemoryClock, ReadDelay};
use fstart_core::mmio::MmioWindow;
use fstart_core::services::ServiceError;

/// One bit per byte lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Lanes(u8);

impl Lanes {
    const NONE: Self = Self(0);
    const ALL: Self = Self(0xff);

    const fn contains(self, lane: usize) -> bool {
        self.0 >> lane & 1 != 0
    }

    /// The lanes in which a burst differs from what was written.
    fn differing(read: [u32; 2], written: u32) -> Self {
        let bytes = read.into_iter().flat_map(u32::to_le_bytes);
        let expected = written.to_le_bytes().into_iter().cycle();
        Self(
            bytes
                .zip(expected)
                .enumerate()
                .filter(|(_, (byte, expected))| byte != expected)
                .fold(0, |lanes, (lane, _)| lanes | 1 << lane),
        )
    }

    const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// Which end of a window a search is after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edge {
    /// The first delay that works.
    Start,
    /// The first delay past the window.
    End,
}

impl Edge {
    fn is_at(self, failing: Lanes, lane: usize) -> bool {
        failing.contains(lane) == (self == Self::End)
    }
}

fn write_burst(address: u32, pattern: u32) {
    write_memory(address, pattern);
    write_memory(address + 4, pattern);
}

fn check_burst(address: u32, pattern: u32) -> Lanes {
    Lanes::differing([read_memory(address), read_memory(address + 4)], pattern)
}

/// The patterns, with the offsets they go to.
fn bursts(patterns: &[u32]) -> impl Iterator<Item = (u32, u32)> + '_ {
    (0u32..).step_by(8).zip(patterns.iter().copied())
}

impl Controller<'_> {
    fn rank_addresses(&self, channel: Channel) -> impl Iterator<Item = u32> + '_ {
        self.setup
            .topology
            .ranks(channel)
            .map(move |rank| rank_address(channel, rank))
    }

    /// Write all patterns once for each of them, and check that one.
    fn failing_writes(&self, channel: Channel) -> Lanes {
        let mut failing = Lanes::NONE;
        for base in self.rank_addresses(channel) {
            for (checked, expected) in bursts(&WRITE_PATTERNS) {
                for (index, (offset, pattern)) in bursts(&WRITE_PATTERNS).enumerate() {
                    if index % 16 == 0 {
                        self.mch.write32(0xf90, 1);
                    }
                    write_burst(base + offset, pattern);
                }
                failing = failing.union(check_burst(base + checked, expected));
            }
        }
        failing
    }

    fn failing_reads(&self, channel: Channel) -> Lanes {
        self.rank_addresses(channel)
            .flat_map(|base| bursts(&READ_PATTERNS).map(move |(at, p)| (base + at, p)))
            .fold(Lanes::NONE, |failing, (address, pattern)| {
                failing.union(check_burst(address, pattern))
            })
    }

    /// Center DQ between DQS edges. The lanes disturb each other, so all of
    /// them move together, and each has to hold its result for some steps.
    pub(super) fn train_writes(&self, delays: &mut [ChannelDelays; 2]) -> Result<(), ServiceError> {
        if self.setup.point.speed().clock() == MemoryClock::Mt667 {
            // The defaults are good enough at this speed.
            return Ok(());
        }
        let speed = self.setup.point.speed();
        for (channel, ch) in self.channels() {
            let delays = &mut delays[channel.index()];
            // DQ is always later than DQS.
            let mut search = delays.dqs;
            for (lane, delay) in search.iter().enumerate() {
                set_dq(ch, lane, *delay);
            }
            let to_start = self.search_write_edge(channel, ch, &mut search, Edge::Start)?;
            let to_end = self.search_write_edge(channel, ch, &mut search, Edge::End)?;
            delays.dq = delays.dqs;
            for (lane, dq) in delays.dq.iter_mut().enumerate() {
                // The searches went `HOLD` - 1 steps past either edge.
                let start = to_start[lane] - (HOLD - 1);
                let end = to_start[lane] + to_end[lane] - (HOLD - 1);
                let center = (start + end) / 2;
                for _ in 0..center {
                    dq.step_up(speed)?;
                }
                set_dq(ch, lane, *dq);
                fstart_log::debug!(
                    "x4x: ch{} lane {} write window {}..{}, DQ {}.{}.{}.{}",
                    channel as u32,
                    lane as u32,
                    start,
                    end,
                    u8::from(dq.half),
                    dq.quarter,
                    dq.tap,
                    dq.pi
                );
            }
        }
        Ok(())
    }

    /// Move DQ later until every lane is past `edge`. Returns the steps taken.
    fn search_write_edge(
        &self,
        channel: Channel,
        ch: MmioWindow,
        delays: &mut [Delay; 8],
        edge: Edge,
    ) -> Result<[u32; 8], ServiceError> {
        let speed = self.setup.point.speed();
        let mut steps = [0; 8];
        let mut held = [0; 8];
        let mut pending = [true; 8];
        while pending.contains(&true) {
            let failing = self.failing_writes(channel);
            for (lane, delay) in delays.iter_mut().enumerate() {
                // A lane that is done moves on if the others disturb it.
                if edge.is_at(failing, lane) {
                    if held[lane] == HOLD {
                        pending[lane] = false;
                        continue;
                    }
                    held[lane] += 1;
                }
                delay.step_up(speed).inspect_err(|_| {
                    fstart_log::error!(
                        "x4x: ch{} lane {}: no {} of the write window",
                        channel as u32,
                        lane as u32,
                        if edge == Edge::Start { "start" } else { "end" }
                    );
                })?;
                set_dq(ch, lane, *delay);
                steps[lane] += 1;
            }
        }
        Ok(steps)
    }

    /// Center the read DQS in the data, averaged over some rounds.
    pub(super) fn train_reads(&self, delays: &mut [ChannelDelays; 2]) -> Result<(), ServiceError> {
        const ROUNDS: u8 = 3;
        let mut centers = [[0u8; 8]; 2];
        let mut totals = [[0u16; 8]; 2];
        for _ in 0..ROUNDS {
            for (channel, ch) in self.channels() {
                for base in self.rank_addresses(channel) {
                    for (offset, pattern) in bursts(&READ_PATTERNS) {
                        write_burst(base + offset, pattern);
                    }
                }
                let mut steps = [0; 8];
                self.search_read_edge(channel, ch, &mut steps, Edge::Start)?;
                let start = steps;
                self.search_read_edge(channel, ch, &mut steps, Edge::End)?;
                for (total, (start, end)) in
                    (totals[channel.index()].iter_mut()).zip(start.into_iter().zip(steps))
                {
                    *total += (u16::from(start) + u16::from(end)) / 2;
                }
            }
        }
        for (centers, totals) in centers.iter_mut().zip(totals) {
            *centers = totals.map(|total| (total / u16::from(ROUNDS)) as u8);
        }
        for (channel, ch) in self.channels() {
            for (lane, center) in centers[channel.index()].into_iter().enumerate() {
                let delay = ReadDelay::at(center);
                delays[channel.index()].read[lane] = delay;
                for rank in 0..4 {
                    set_read_delay(ch, lane, rank, delay);
                }
                fstart_log::debug!(
                    "x4x: ch{} lane {} read DQS {}.{}",
                    channel as u32,
                    lane as u32,
                    delay.tap,
                    delay.pi
                );
            }
        }
        Ok(())
    }

    /// Move the read DQS later from `steps` until every lane is at `edge`.
    fn search_read_edge(
        &self,
        channel: Channel,
        ch: MmioWindow,
        steps: &mut [u8; 8],
        edge: Edge,
    ) -> Result<(), ServiceError> {
        let goal = match edge {
            Edge::Start => Lanes::NONE,
            Edge::End => Lanes::ALL,
        };
        for (lane, steps) in steps.iter().enumerate() {
            set_read_delay(ch, lane, 0, ReadDelay::at(*steps));
        }
        loop {
            let failing = self.failing_reads(channel);
            if failing == goal {
                return Ok(());
            }
            let mut moved = false;
            for (lane, steps) in steps.iter_mut().enumerate() {
                if edge.is_at(failing, lane) {
                    continue;
                }
                if *steps == ReadDelay::LAST {
                    if edge == Edge::End {
                        // This lane's window is wider than the range.
                        continue;
                    }
                    fstart_log::error!(
                        "x4x: ch{} lane {}: no read window",
                        channel as u32,
                        lane as u32
                    );
                    return Err(ServiceError::HardwareError);
                }
                *steps += 1;
                moved = true;
                set_read_delay(ch, lane, 0, ReadDelay::at(*steps));
            }
            if !moved {
                return Ok(());
            }
        }
    }
}

/// How many steps in a row a lane has to give the same result.
const HOLD: u32 = 10;

impl ReadDelay {
    /// The last step of the range: 15 taps of 8 steps.
    const LAST: u8 = 15 * 8 - 1;

    const fn at(steps: u8) -> Self {
        Self {
            tap: steps / 8,
            pi: steps % 8,
        }
    }
}

const WRITE_PATTERNS: [u32; 80] = {
    const ONES: u32 = 0xffff_ffff;
    const WALK: [u32; 32] = [
        0x0303_0303,
        0x0404_0404,
        0x0909_0909,
        0x1010_1010,
        0x2121_2121,
        0x4040_4040,
        0x8181_8181,
        0x0000_0000,
        0x0303_0303,
        0x0404_0404,
        0x0909_0909,
        0x1010_1010,
        0x2121_2121,
        0x4040_4040,
        0x8181_8181,
        0x0000_0000,
        0xfdfd_fdfd,
        0xfafa_fafa,
        0xf7f7_f7f7,
        0xeeee_eeee,
        0xdfdf_dfdf,
        0xbebe_bebe,
        0x7f7f_7f7f,
        0xfefe_fefe,
        0xfdfd_fdfd,
        0xfafa_fafa,
        0xf7f7_f7f7,
        0xeeee_eeee,
        0xdfdf_dfdf,
        0xbebe_bebe,
        0x7f7f_7f7f,
        0xfefe_fefe,
    ];
    let mut patterns = [0; 80];
    let mut i = 0;
    while i < 80 {
        patterns[i] = match i {
            0..16 => [ONES, 0][i % 2],
            16..32 => [0xefef_efef, 0x1010_1010][i % 2],
            32..48 => [0xefef_efef, 0xeeee_eeee, 0x1111_1111, 0x1010_1010][i % 4],
            _ => WALK[i - 48],
        };
        i += 1;
    }
    patterns
};

/// Every other half of the write patterns' groups of 16.
const READ_PATTERNS: [u32; 40] = {
    let mut patterns = [0; 40];
    let mut i = 0;
    while i < 40 {
        patterns[i] = WRITE_PATTERNS[i / 8 * 16 + i % 8];
        i += 1;
    }
    patterns
};
