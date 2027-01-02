//! The memory speeds, and the controller settings that go with each.

use super::super::regs::FsbClock;
use zerocopy::{Immutable, IntoBytes, TryFromBytes};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Dram {
    Ddr2,
    Ddr3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum MemoryClock {
    Mt667,
    Mt800,
    Mt1067,
    Mt1333,
}

impl MemoryClock {
    /// `CLKCFG.MEMORY` encoding.
    pub(super) const fn clkcfg(self) -> u32 {
        match self {
            Self::Mt667 => 2,
            Self::Mt800 => 3,
            Self::Mt1067 => 4,
            Self::Mt1333 => 5,
        }
    }
}

/// A memory type at a transfer rate the controller supports for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Speed {
    Ddr2_667,
    Ddr2_800,
    Ddr3_800,
    Ddr3_1067,
    Ddr3_1333,
}

impl Speed {
    pub(super) const fn dram(self) -> Dram {
        match self {
            Self::Ddr2_667 | Self::Ddr2_800 => Dram::Ddr2,
            Self::Ddr3_800 | Self::Ddr3_1067 | Self::Ddr3_1333 => Dram::Ddr3,
        }
    }

    pub(super) const fn clock(self) -> MemoryClock {
        match self {
            Self::Ddr2_667 => MemoryClock::Mt667,
            Self::Ddr2_800 | Self::Ddr3_800 => MemoryClock::Mt800,
            Self::Ddr3_1067 => MemoryClock::Mt1067,
            Self::Ddr3_1333 => MemoryClock::Mt1333,
        }
    }

    pub(super) const fn mt_per_s(self) -> u32 {
        match self.clock() {
            MemoryClock::Mt667 => 667,
            MemoryClock::Mt800 => 800,
            MemoryClock::Mt1067 => 1067,
            MemoryClock::Mt1333 => 1333,
        }
    }

    pub(super) const fn period_ps(self) -> u32 {
        match self.clock() {
            MemoryClock::Mt667 => 3000,
            MemoryClock::Mt800 => 2500,
            MemoryClock::Mt1067 => 1875,
            MemoryClock::Mt1333 => 1500,
        }
    }

    /// Clock period in the unit of the SPD decoders.
    pub(super) const fn period_256ns(self) -> u32 {
        self.period_ps() * 256 / 1000
    }

    /// Four-activate window of modules with 1 KiB and 2 KiB pages, in clocks.
    /// The controller reports which of two sets applies.
    pub(super) const fn four_activates(self, second_set: bool, page_2k: bool) -> u32 {
        let sets: [[u32; 2]; 2] = match self {
            Self::Ddr2_667 => [[12, 16], [14, 18]],
            Self::Ddr2_800 => [[14, 18], [16, 20]],
            Self::Ddr3_800 => [[16, 20], [18, 22]],
            Self::Ddr3_1067 => [[20, 26], [26, 26]],
            Self::Ddr3_1333 => [[20, 30], [22, 32]],
        };
        sets[second_set as usize][page_2k as usize]
    }

    /// Highest DLL tap that DQ and DQS delays use before the next clock phase.
    pub(super) const fn last_tap(self) -> u8 {
        match self {
            Self::Ddr2_667 => 14,
            Self::Ddr2_800 | Self::Ddr3_800 => 12,
            Self::Ddr3_1067 => 10,
            Self::Ddr3_1333 => 13,
        }
    }
}

/// Clocks a command is held on the bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CommandRate {
    One,
    Two,
}

/// Settings that depend on the CAS latency.
#[derive(Debug, Clone, Copy)]
pub(super) struct CasSettings {
    /// Command launch (channel offset 0x224).
    pub launch: u32,
    /// Write to read, read to write, write to write, read to write turnaround.
    pub turnaround: [u8; 4],
    /// Power-down entry and exit (0x115 and 0x117).
    pub power_down: (u16, u32),
    /// Power-down timing (channel offset 0x23c).
    pub idle: u16,
    /// Self-refresh timing (channel offset 0x264).
    pub self_refresh: u8,
}

const fn cas_settings(speed: Speed, rate: CommandRate, cas: u8) -> Option<CasSettings> {
    use CommandRate::{One, Two};
    use Speed::*;
    let (launch, turnaround, power_down, idle, self_refresh) = match (speed, rate, cas) {
        (Ddr2_667, Two, 5) => (0x0022_0201, [6, 6, 5, 8], (0x099, 0x10_48a9), 0x7a89, 0x78),
        (Ddr2_667, Two, 6) => (0x0023_0302, [6, 6, 5, 8], (0x099, 0x10_48a9), 0x7a89, 0x78),
        (Ddr2_800, Two, 5) => (0x0022_0201, [6, 6, 5, 8], (0x19a, 0x10_48aa), 0x7b89, 0x78),
        (Ddr2_800, Two, 6) => (0x0023_0302, [6, 6, 5, 8], (0x09a, 0x21_58aa), 0x7b89, 0x89),
        (Ddr3_800, One, 5) => (0x0803_0000, [9, 7, 9, 7], (0x189, 0x00_0aaa), 0x9bbb, 0x78),
        (Ddr3_800, One, 6) => (0x0c04_0100, [9, 7, 8, 8], (0x189, 0x10_1aaa), 0x8bbb, 0x89),
        (Ddr3_1067, One, 7) => (0x1005_0100, [9, 7, 8, 8], (0x099, 0x10_1bbb), 0x8caa, 0x8a),
        (Ddr3_1067, One, 8) => (0x1426_0200, [9, 7, 7, 9], (0x099, 0x20_2bbb), 0x7daa, 0x9a),
        (Ddr3_1067, Two, 6) => (0x0005_0101, [9, 7, 9, 7], (0x089, 0x00_0bbb), 0x9baa, 0xff),
        (Ddr3_1067, Two, 7) => (0x0426_0201, [9, 7, 8, 8], (0x099, 0x10_1bbb), 0x8caa, 0x8a),
        (Ddr3_1067, Two, 8) => (0x0847_0301, [9, 7, 7, 9], (0x099, 0x20_2bbb), 0x7daa, 0x9a),
        (Ddr3_1333, Two, 8) => (0x0807_0100, [9, 7, 8, 9], (0x19a, 0x00_78dc), 0xaecb, 0xff),
        (Ddr3_1333, Two, 9) => (0x0c28_0200, [9, 7, 7, 10], (0x19a, 0x10_88dc), 0x9fcb, 0xff),
        (Ddr3_1333, Two, 10) => (0x1049_0300, [9, 7, 6, 11], (0x19a, 0x20_98dc), 0x8fcb, 0xff),
        _ => return None,
    };
    Some(CasSettings {
        launch,
        turnaround,
        power_down,
        idle,
        self_refresh,
    })
}

/// A speed, command rate and CAS latency the controller has settings for.
#[derive(Debug, Clone, Copy)]
pub(super) struct OperatingPoint {
    speed: Speed,
    rate: CommandRate,
    cas: u8,
    settings: CasSettings,
}

impl OperatingPoint {
    pub(super) const fn new(speed: Speed, rate: CommandRate, cas: u8) -> Option<Self> {
        match cas_settings(speed, rate, cas) {
            Some(settings) => Some(Self {
                speed,
                rate,
                cas,
                settings,
            }),
            None => None,
        }
    }

    pub(super) const fn speed(&self) -> Speed {
        self.speed
    }

    pub(super) const fn cas(&self) -> u32 {
        self.cas as u32
    }

    pub(super) const fn settings(&self) -> &CasSettings {
        &self.settings
    }

    pub(super) const fn write_latency(&self) -> u32 {
        match self.speed {
            Speed::Ddr2_667 | Speed::Ddr2_800 => self.cas as u32 - 1,
            Speed::Ddr3_800 => 5,
            Speed::Ddr3_1067 => 6,
            Speed::Ddr3_1333 => 7,
        }
    }

    /// Command launch of the command rate (channel offset 0x220).
    pub(super) const fn launch_mode(&self) -> u32 {
        match self.rate {
            CommandRate::One => 0x5800_0007,
            CommandRate::Two => 0x5800_1117,
        }
    }

    /// The delays to start training from.
    pub(super) const fn delays(&self) -> &'static Delays {
        match (self.speed, self.rate) {
            (Speed::Ddr2_667, _) => &DDR2_667,
            (Speed::Ddr2_800, _) => &DDR2_800,
            (Speed::Ddr3_800, _) => &DDR3_800_1N,
            (Speed::Ddr3_1067, CommandRate::One) => &DDR3_1067_1N,
            (Speed::Ddr3_1067, CommandRate::Two) => &DDR3_1067_2N,
            (Speed::Ddr3_1333, _) => &DDR3_1333_2N,
        }
    }
}

/// The buffer a DLL output passes near either end of its taps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, TryFromBytes, IntoBytes, Immutable)]
#[repr(u8)]
pub(super) enum Deskew {
    Off,
    Early,
    Late,
}

impl Deskew {
    pub(super) const fn enabled(self) -> bool {
        !matches!(self, Self::Off)
    }

    pub(super) const fn early(self) -> bool {
        matches!(self, Self::Early)
    }
}

/// Transmit delay of a signal group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, TryFromBytes, IntoBytes, Immutable)]
#[repr(C)]
pub(super) struct Delay {
    /// Phase interpolator, 0-6: the finest step.
    pub pi: u8,
    pub tap: u8,
    pub deskew: Deskew,
    /// Quarter clocks, 0-2.
    pub quarter: u8,
    /// Half a clock on top.
    pub half: bool,
}

/// Read DQS delay of a lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, TryFromBytes, IntoBytes, Immutable)]
#[repr(C)]
pub(super) struct ReadDelay {
    pub tap: u8,
    /// 0-7.
    pub pi: u8,
}

impl Delay {
    /// Whether every field fits the hardware register width.
    pub(super) const fn is_valid(&self) -> bool {
        self.pi < 8 && self.tap < 16 && self.quarter < 4
    }
}

impl ReadDelay {
    /// Whether every field fits the hardware register width.
    pub(super) const fn is_valid(&self) -> bool {
        self.tap < 16 && self.pi < 8
    }
}

/// Index of a control signal group in [`Delays::control`].
#[derive(Debug, Clone, Copy)]
pub(super) enum ControlGroup {
    Clock0,
    Control0,
    Clock1,
    Command,
    Control1,
    Control2,
    Control3,
}

/// Transmit and receive delays to start training from.
pub(super) struct Delays {
    pub control: [Delay; 7],
    pub dqs: [Delay; 8],
    pub dq: [Delay; 8],
    pub read: ReadDelay,
}

const fn d(tap: u8, pi: u8, deskew: Deskew, quarter: u8, half: u8) -> Delay {
    Delay {
        pi,
        tap,
        deskew,
        quarter,
        half: half != 0,
    }
}

use Deskew::{Early, Late, Off};

const DDR2_667: Delays = Delays {
    control: [
        d(13, 0, Late, 0, 0),
        d(4, 1, Off, 0, 0),
        d(13, 0, Late, 0, 0),
        d(4, 5, Off, 0, 0),
        d(4, 1, Off, 0, 0),
        d(4, 1, Off, 0, 0),
        d(4, 1, Off, 0, 0),
    ],
    dqs: [
        d(1, 5, Early, 1, 0),
        d(1, 6, Early, 1, 0),
        d(2, 0, Early, 1, 0),
        d(2, 1, Early, 1, 0),
        d(2, 1, Early, 1, 0),
        d(14, 6, Late, 0, 0),
        d(14, 3, Late, 0, 0),
        d(14, 0, Late, 0, 0),
    ],
    dq: [
        d(9, 0, Off, 1, 0),
        d(9, 1, Off, 1, 0),
        d(9, 2, Off, 1, 0),
        d(9, 2, Off, 1, 0),
        d(9, 1, Off, 1, 0),
        d(6, 4, Off, 1, 0),
        d(6, 2, Off, 1, 0),
        d(5, 4, Off, 1, 0),
    ],
    read: ReadDelay { tap: 7, pi: 2 },
};
const DDR2_800: Delays = Delays {
    control: [
        d(11, 5, Late, 0, 0),
        d(0, 5, Early, 0, 0),
        d(11, 5, Late, 0, 0),
        d(1, 4, Early, 0, 0),
        d(0, 5, Early, 0, 0),
        d(0, 5, Early, 0, 0),
        d(0, 5, Early, 0, 0),
    ],
    dqs: [
        d(2, 5, Early, 1, 0),
        d(2, 6, Early, 1, 0),
        d(3, 0, Early, 1, 0),
        d(3, 0, Early, 1, 0),
        d(3, 3, Early, 1, 0),
        d(2, 0, Early, 1, 0),
        d(1, 3, Early, 1, 0),
        d(0, 3, Early, 1, 0),
    ],
    dq: [
        d(9, 3, Off, 1, 0),
        d(9, 4, Off, 1, 0),
        d(9, 5, Off, 1, 0),
        d(9, 6, Off, 1, 0),
        d(10, 0, Off, 1, 0),
        d(8, 1, Off, 1, 0),
        d(7, 5, Off, 1, 0),
        d(6, 2, Off, 1, 0),
    ],
    read: ReadDelay { tap: 7, pi: 0 },
};
const DDR3_800_1N: Delays = Delays {
    control: [
        d(8, 2, Off, 0, 0),
        d(8, 4, Off, 0, 0),
        d(9, 5, Off, 0, 0),
        d(6, 1, Off, 0, 0),
        d(8, 4, Off, 0, 0),
        d(10, 0, Off, 0, 0),
        d(10, 0, Off, 0, 0),
    ],
    dqs: [
        d(12, 0, Late, 0, 0),
        d(1, 1, Early, 1, 0),
        d(2, 4, Early, 1, 0),
        d(3, 5, Off, 1, 0),
        d(4, 3, Off, 1, 0),
        d(5, 2, Off, 1, 0),
        d(6, 1, Off, 1, 0),
        d(6, 4, Off, 1, 0),
    ],
    dq: [
        d(4, 1, Off, 1, 0),
        d(6, 4, Off, 1, 0),
        d(8, 1, Off, 1, 0),
        d(8, 6, Off, 1, 0),
        d(9, 5, Off, 1, 0),
        d(10, 2, Off, 1, 0),
        d(10, 6, Late, 1, 0),
        d(11, 4, Late, 1, 0),
    ],
    read: ReadDelay { tap: 6, pi: 3 },
};
const DDR3_1067_1N: Delays = Delays {
    control: [
        d(8, 5, Off, 0, 0),
        d(7, 6, Off, 0, 0),
        d(10, 2, Late, 0, 0),
        d(4, 4, Off, 0, 0),
        d(7, 6, Off, 0, 0),
        d(9, 2, Late, 0, 0),
        d(9, 2, Late, 0, 0),
    ],
    dqs: [
        d(2, 5, Early, 1, 0),
        d(5, 1, Off, 1, 0),
        d(6, 6, Off, 1, 0),
        d(8, 0, Off, 1, 0),
        d(8, 6, Off, 1, 0),
        d(9, 6, Late, 1, 0),
        d(10, 6, Late, 1, 0),
        d(0, 1, Early, 0, 1),
    ],
    dq: [
        d(6, 5, Off, 1, 0),
        d(9, 3, Late, 1, 0),
        d(0, 2, Early, 0, 1),
        d(1, 0, Early, 0, 1),
        d(2, 0, Early, 0, 1),
        d(2, 5, Early, 0, 1),
        d(3, 2, Off, 0, 1),
        d(4, 1, Off, 0, 1),
    ],
    read: ReadDelay { tap: 5, pi: 3 },
};
const DDR3_1067_2N: Delays = Delays {
    control: [
        d(1, 5, Early, 0, 0),
        d(0, 6, Early, 0, 0),
        d(3, 2, Off, 0, 0),
        d(2, 6, Early, 0, 0),
        d(0, 6, Early, 0, 0),
        d(2, 2, Early, 0, 0),
        d(2, 2, Early, 0, 0),
    ],
    dqs: [
        d(6, 4, Off, 0, 0),
        d(9, 1, Late, 0, 0),
        d(10, 6, Late, 0, 0),
        d(1, 0, Early, 1, 0),
        d(1, 6, Early, 1, 0),
        d(2, 5, Early, 1, 0),
        d(3, 5, Off, 1, 0),
        d(4, 1, Off, 1, 0),
    ],
    dq: [
        d(10, 5, Late, 0, 0),
        d(2, 3, Early, 1, 0),
        d(4, 1, Off, 1, 0),
        d(5, 0, Off, 1, 0),
        d(6, 0, Off, 1, 0),
        d(6, 5, Off, 1, 0),
        d(7, 2, Off, 1, 0),
        d(8, 1, Off, 1, 0),
    ],
    read: ReadDelay { tap: 5, pi: 3 },
};
const DDR3_1333_2N: Delays = Delays {
    control: [
        d(1, 6, Early, 0, 0),
        d(2, 2, Early, 0, 0),
        d(4, 2, Off, 0, 0),
        d(3, 1, Early, 0, 0),
        d(2, 2, Early, 0, 0),
        d(4, 5, Off, 0, 0),
        d(4, 5, Off, 0, 0),
    ],
    dqs: [
        d(10, 4, Off, 0, 0),
        d(0, 3, Early, 1, 0),
        d(3, 2, Early, 1, 0),
        d(5, 0, Off, 1, 0),
        d(6, 1, Off, 1, 0),
        d(7, 4, Off, 1, 0),
        d(9, 2, Off, 1, 0),
        d(9, 6, Off, 1, 0),
    ],
    dq: [
        d(1, 3, Early, 1, 0),
        d(5, 6, Off, 1, 0),
        d(8, 5, Off, 1, 0),
        d(10, 2, Off, 1, 0),
        d(11, 1, Off, 1, 0),
        d(12, 3, Late, 1, 0),
        d(13, 6, Late, 1, 0),
        d(0, 3, Early, 0, 1),
    ],
    read: ReadDelay { tap: 7, pi: 0 },
};

/// How data crosses between the bus and memory clocks.
#[derive(Debug, Clone, Copy)]
pub(super) struct Crossing {
    /// Values of 0xc04, 0xc50, 0xc54, then 0x6d8 and up.
    pub registers: [u32; 11],
    /// Receive FIFO delays, once the memory is initialized.
    pub fifo: (u32, u32),
}

/// The clock crossing settings. `None` if memory is faster than the bus.
pub(super) const fn crossing(fsb: FsbClock, speed: Speed) -> Option<Crossing> {
    let (mut registers, fifo) = match (fsb, speed.clock()) {
        (FsbClock::Mt800, MemoryClock::Mt667) => (
            [
                0x1f1f_1f1f,
                0x0d07_070b,
                0x0000_0000,
                0x1000_0000,
                0x2001_0208,
                0x0408_0000,
                0x1001_0002,
                0x0000_0000,
                0x0000_0000,
                0x0800_0000,
                0x1020_0204,
            ],
            (3, 5),
        ),
        (FsbClock::Mt1067, MemoryClock::Mt667) => (
            [
                0x6d5b_1f1f,
                0x0f0f_0f0f,
                0x0000_0000,
                0x2000_0000,
                0x8002_0410,
                0x0204_0008,
                0x1000_0100,
                0x0000_0000,
                0x0000_0000,
                0x2000_0000,
                0x4001_0208,
            ],
            (4, 8),
        ),
        (FsbClock::Mt1333, MemoryClock::Mt667) => (
            [
                0x0505_0303,
                0xffff_ffff,
                0xffff_0000,
                0x0000_0000,
                0x0802_0000,
                0x0000_0000,
                0x0002_0001,
                0x0000_0000,
                0x0000_0000,
                0x0000_0000,
                0x0401_0000,
            ],
            (5, 9),
        ),
        (FsbClock::Mt800, MemoryClock::Mt800) => (
            [
                0xffff_ffff,
                0x0503_0305,
                0x0000_ffff,
                0x0000_0000,
                0x0801_0204,
                0x0000_0000,
                0x0801_0204,
                0x0000_0000,
                0x0000_0000,
                0x0000_0000,
                0x0408_0102,
            ],
            (3, 4),
        ),
        (FsbClock::Mt1067, MemoryClock::Mt800) => (
            [
                0x0707_0707,
                0x0603_0303,
                0x0000_0000,
                0x0000_0000,
                0x0801_0200,
                0x0000_0000,
                0x0400_0102,
                0x0000_0000,
                0x0000_0000,
                0x0000_0000,
                0x0408_0100,
            ],
            (4, 6),
        ),
        (FsbClock::Mt1333, MemoryClock::Mt800) => (
            [
                0x0d0b_0707,
                0x3e1f_1f2f,
                0x0101_0000,
                0x0000_0000,
                0x1002_0400,
                0x0200_0000,
                0x0004_0100,
                0x0000_0000,
                0x0000_0000,
                0x0000_0000,
                0x0810_0200,
            ],
            (4, 7),
        ),
        (FsbClock::Mt1067, MemoryClock::Mt1067) => (
            [
                0xffff_ffff,
                0x0503_0305,
                0x0000_ffff,
                0x0000_0000,
                0x0408_0102,
                0x0000_0000,
                0x0801_0204,
                0x0000_0000,
                0x0000_0000,
                0x0000_0000,
                0x0204_0801,
            ],
            (3, 5),
        ),
        (FsbClock::Mt1333, MemoryClock::Mt1067) => (
            [
                0x0f0f_0f0f,
                0x5b1f_1f6d,
                0x0000_0000,
                0x0000_0000,
                0x0801_0204,
                0x0400_0000,
                0x0008_0102,
                0x0000_0000,
                0x0000_0000,
                0x0000_0000,
                0x0408_0102,
            ],
            (4, 7),
        ),
        (FsbClock::Mt1333, MemoryClock::Mt1333) => (
            [
                0xffff_ffff,
                0x0503_0305,
                0x0000_ffff,
                0x0000_0000,
                0x0408_0102,
                0x0000_0000,
                0x0408_0102,
                0x0000_0000,
                0x0000_0000,
                0x0000_0000,
                0x0204_0801,
            ],
            (4, 7),
        ),
        _ => return None,
    };
    if matches!((fsb, speed), (FsbClock::Mt1333, Speed::Ddr3_800)) {
        registers[1] = registers[1] & 0x00ff_ffff | 0x3d00_0000;
    }
    Some(Crossing { registers, fifo })
}
