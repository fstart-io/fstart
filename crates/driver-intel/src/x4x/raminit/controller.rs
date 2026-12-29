//! Memory controller setup before the memory is initialized: clocks, command
//! launch, timings, compensation and termination.

use super::super::regs::{
    CLKCFG, Channel, ClkCfg, DRT0, DRT1, DRT2, DRT3, DRT4, Drt0, Drt1, Drt2, Drt3, Drt4, packed,
};
use super::speed::{Dram, MemoryClock, crossing};
use super::topology::Setup;
use fstart_core::mmio::MmioWindow;
use fstart_core::services::ServiceError;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

/// The memory controller and the memory it is set up for.
#[derive(Clone, Copy)]
pub(super) struct Controller<'a> {
    pub mch: MmioWindow,
    pub setup: &'a Setup,
    /// Host bridge PCI revision.
    pub revision: u8,
}

impl Controller<'_> {
    pub(super) fn dram(&self) -> Dram {
        self.setup.point.speed().dram()
    }

    /// The populated channels, with their registers.
    pub(super) fn channels(&self) -> impl Iterator<Item = (Channel, MmioWindow)> + '_ {
        self.setup
            .topology
            .channels()
            .map(|channel| (channel, channel.window(self.mch)))
    }

    /// Run the memory at the selected clock.
    pub(super) fn select_clock(&self) -> Result<(), ServiceError> {
        let mch = self.mch;
        mch.setbits32(0x1c, u32::MAX);
        match self.dram() {
            Dram::Ddr2 => mch.clrbits8(0x1a8, 1 << 2),
            Dram::Ddr3 => mch.setbits8(0x1a8, 1 << 2),
        }
        let clock = self.setup.point.speed().clock().clkcfg();
        let clkcfg = mch.reg(CLKCFG);
        clkcfg.modify(ClkCfg::MEMORY.val(clock) + ClkCfg::UPDATE::SET);
        // The chip refuses clocks it is not sold for.
        if clkcfg.read(ClkCfg::MEMORY) != clock {
            fstart_log::error!("x4x: the chipset rejects this memory clock");
            return Err(ServiceError::NotSupported);
        }
        Ok(())
    }

    pub(super) fn program_crossing(&self) -> Result<(), ServiceError> {
        let mch = self.mch;
        let crossing =
            crossing(self.setup.fsb, self.setup.point.speed()).ok_or(ServiceError::NotSupported)?;
        mch.setbits16(0xc1c, 1 << 15);
        let [c04, c50, c54, d8, dc, e8, ec, f8, fc, x708, x70c] = crossing.registers;
        mch.write32(0xc04, c04);
        mch.write32(0xc50, c50);
        mch.write32(0xc54, c54);
        mch.setbits8(0xc08, 1 << 7);
        for (offset, value) in [
            (0x6d8, d8),
            (0x6e0, d8),
            (0x6dc, dc),
            (0x6e4, dc),
            (0x6e8, e8),
            (0x6f0, e8),
            (0x6ec, ec),
            (0x6f4, ec),
            (0x6f8, f8),
            (0x6fc, fc),
            (0x708, x708),
            (0x70c, x70c),
        ] {
            mch.write32(offset, value);
        }
        Ok(())
    }

    pub(super) fn program_io_clock(&self) {
        let mch = self.mch;
        mch.write32(0x1bc, 0x0806_0402);
        mch.setbits16(0x1c0, 1 << 9);
        mch.setbits16(0x1c0, 1 << 8);
        mch.setbits16(0x1c0, 1 << 5);
        mch.clrbits16(0x1c0, 1 << 0);
        // The clock select is stepped to its value.
        let steps: &[u8] = match self.setup.point.speed().clock() {
            MemoryClock::Mt800 | MemoryClock::Mt1067 => {
                mch.setbits8(0x5d9, 1 << 1);
                mch.setbits8(0x9d9, 1 << 1);
                &[0xc0, 0xe0, 0xa0]
            }
            MemoryClock::Mt667 | MemoryClock::Mt1333 => {
                mch.clrbits8(0x5d9, 1 << 1);
                mch.clrbits8(0x9d9, 1 << 1);
                &[0x40]
            }
        };
        for step in steps {
            mch.clrsetbits8(0x189, 0xf0, *step);
        }
        mch.setbits32(0x594, 1 << 31);
        mch.setbits32(0x994, 1 << 31);
    }

    pub(super) fn program_launch(&self) {
        let point = &self.setup.point;
        for (_, ch) in self.channels() {
            ch.write32(0x220, point.launch_mode());
            ch.write32(0x224, point.settings().launch);
            ch.write32(0x21c, 0);
            ch.setbits32(0x248, 1 << 23);
        }
        let mch = self.mch;
        mch.clrsetbits32(0x2c0, 0x58 << 24, 0x48 << 24);
        mch.setbits32(0x2c0, 0xf << 5);
        mch.clrsetbits32(0x2c4, 0xf, 0xc);
        if self.dram() == Dram::Ddr3 {
            mch.setbits32(0x2c4, 1 << 8);
        }
    }

    pub(super) fn program_timings(&self) {
        for (_, ch) in self.channels() {
            self.program_channel_timings(ch);
        }
        let mch = self.mch;
        mch.clrsetbits16(0x125, 0x1ff << 5, 0x1f << 5 | 0xe << 10);
        mch.clrsetbits16(0x127, 0x7ff, 0x540);
        mch.setbits8(0x129, 0x1f);
        mch.setbits8(0x12c, 0xa0);
        mch.clrsetbits32(0x241, 0x1_ffff, 0x11);
        mch.clrsetbits32(0x641, 0x1_ffff, 0x11);
        mch.clrbits8(0x246, 1 << 4);
        mch.clrbits8(0x646, 1 << 4);
        mch.write32(0x120, 2 << 29 | 1 << 28 | 1 << 23 | 0xd_7f5f);
        // Copied from channel A, even if it is empty.
        let rp = packed(mch, DRT1).read(Drt1::RP) as u8;
        mch.clrsetbits8(0x12d, 0xf0, rp << 4);
        let rcd = packed(mch, DRT3).read(Drt3::RCD) as u8;
        mch.clrsetbits8(0x12d, 0x0f, rcd);
        mch.write8(0x12f, 0x4c);
        self.program_refresh();
    }

    fn program_channel_timings(&self, ch: MmioWindow) {
        let setup = self.setup;
        let timings = &setup.timings;
        let speed = setup.point.speed();
        let clock = speed.clock();
        let cas = setup.point.cas();
        let write_latency = setup.write_latency();
        let [ta1, ta2, ta3, ta4] = setup.point.settings().turnaround;
        let eight_banks = setup.has_eight_banks();
        // Precharging all of eight banks takes a clock more.
        let rp_all = timings.rp + u32::from(eight_banks);

        ch.setbits8(0x26f, 0x3);
        ch.clrsetbits8(0x228, 0x7, 0x2);
        ch.clrbits8(0x240, 0xf0);
        ch.clrsetbits8(0x240, 0x0f, cas as u8 - 3);
        ch.clrsetbits16(0x265, 0x3f00, (cas as u16 + 6) << 8);

        packed(ch, DRT0).write(
            Drt0::RAS.val(timings.ras as u16)
                + Drt0::WRITE_TO_PRECHARGE.val((write_latency + 4 + timings.wr) as u16)
                + Drt0::READ_TO_PRECHARGE.val(2 + timings.rtp.max(2) as u16)
                + Drt0::ENABLE::SET,
        );
        let activates = if eight_banks {
            let page_2k = setup.topology.dimms().any(|dimm| dimm.page_bytes == 2048);
            let second_set = ch.read8(0x26f) & 1 << 1 != 0;
            Drt1::FAW.val(speed.four_activates(second_set, page_2k).max(timings.faw))
        } else {
            Drt1::FAW_DISABLE::SET
        };
        packed(ch, DRT1).write(
            Drt1::RFC.val(timings.rfc)
                + Drt1::RP_ALL.val(rp_all)
                + Drt1::RP.val(timings.rp)
                + Drt1::RRD.val(timings.rrd)
                + activates,
        );
        packed(ch, DRT2).write(
            Drt2::RCD.val(timings.rcd as u16)
                + Drt2::READ_TO_READ.val(4)
                + Drt2::READ_TO_WRITE.val(ta2.into())
                + Drt2::WRITE_TO_READ.val(ta4.into()),
        );
        packed(ch, DRT3).write(
            Drt3::RCD.val(timings.rcd)
                + Drt3::WTR.val(write_latency + 4 + timings.wtr)
                + Drt3::WRITE_TO_WRITE.val(ta3.into())
                + Drt3::READ_TO_READ.val(4)
                + Drt3::WRITE_TO_READ.val(ta1.into()),
        );
        packed(ch, DRT4).write(Drt4::RP_ALL.val(rp_all as u16) + Drt4::RFC.val(timings.rfc as u16));

        let refresh_exit: u16 = match speed.dram() {
            Dram::Ddr2 => 100,
            Dram::Ddr3 => 256,
        };
        ch.clrsetbits16(0x260, 0x1ff << 1, refresh_exit << 1);
        ch.write8(0x264, 0xff);
        ch.clrsetbits8(0x25d, 0x3f, timings.ras as u8);
        ch.write16(0x244, 0x2310);

        let fast = u32::from(clock != MemoryClock::Mt667);
        ch.clrsetbits8(0x246, 0x1f, (fast as u8) << 2 | 1);
        // Read latency in bus clocks.
        let latency = (cas + 7 + fast) * speed.period_ps() / setup.fsb.period_ps();
        ch.clrsetbits32(0x248, 0x0f00_1f00, 0x0e00_0000 | latency << 8);

        // Write data path, relative to the write latency.
        let long = u16::from(write_latency > 2);
        let steps = write_latency as u16 - 1 - long - fast as u16;
        let gate = steps | steps << 4;
        let gate = match clock {
            MemoryClock::Mt1333 => gate.saturating_sub(1),
            _ => gate,
        };
        ch.clrsetbits16(0x24d, 0x1ff, gate | long << 8 | (fast as u16) << 9);
        ch.write16(0x25e, 0x15a5);
        ch.clrbits32(0x265, 0x1f);
        let refresh_interval = match clock {
            MemoryClock::Mt667 => 2600,
            MemoryClock::Mt800 => 3120,
            MemoryClock::Mt1067 => 4171,
            MemoryClock::Mt1333 => 5200,
        };
        ch.clrsetbits32(0x269, 0x000f_ffff, 0x3f << 14 | refresh_interval);
        ch.setbits8(0x274, 1);
        ch.clrbits8(0x24c, 3);

        let lead = match (speed.dram(), clock, cas) {
            (Dram::Ddr2, MemoryClock::Mt667, _) => 1,
            (Dram::Ddr2, ..) => 2,
            (Dram::Ddr3, MemoryClock::Mt1333, _) => 2,
            (Dram::Ddr3, ..) => 1,
        };
        ch.clrsetbits16(0x24d, 0x1f << 10, (lead + write_latency as u16 + 9) << 10);
        ch.clrsetbits8(0x267, 0x3f, 0x13);
        ch.clrsetbits8(0x268, 0xff, 0x4a);

        let interval = ((ch.read16(0x269) & 0xc000) >> 2) + (2 << 12);
        ch.clrsetbits16(0x26d, 0x7fff, interval | 0x15 << 6 | 0x1f);
        ch.clrsetbits32(0x269, 0xfa30_0000, 1 << 25 | 6 << 27);
        ch.clrbits8(0x271, 1 << 7);
        ch.clrbits8(0x274, 3 << 1);
    }

    fn program_refresh(&self) {
        let mch = self.mch;
        let refresh = match self.dram() {
            Dram::Ddr2 => 1 << 31 | 0x80 << 14 | 1 << 13 | 0xa << 9,
            Dram::Ddr3 => {
                mch.write8(0x114, 0x42);
                let speed = self.setup.point.speed();
                let busy = self.setup.timings.rfc + 10_000 / speed.period_ps();
                ((512 - busy.clamp(5, 512)) / 2) << 22 | 0x80 << 14 | 0xa << 9
            }
        };
        mch.clrsetbits32(0x6c0, 0xffff_ff00, refresh);
        mch.clrsetbits8(0x6c4, 0x7, 0x2);
    }

    /// Set up the driver strength compensation, and start it.
    pub(super) fn program_compensation(&self) {
        let groups = match self.dram() {
            Dram::Ddr2 => &DDR2_COMPENSATION,
            Dram::Ddr3 => &DDR3_COMPENSATION,
        };
        for (channel, ch) in self.channels() {
            ch.clrsetbits32(0x31c, 0xff000, 0xaa000);
            ch.write16(0x320, 0x6666);
            for (offset, value) in (0u32..).step_by(4).zip(groups.data) {
                ch.clrsetbits32(0x32a + offset, 0x3f3f_3f3f, value);
                ch.clrsetbits32(0x34a + offset, 0x3f3f_3f3f, value);
            }
            ch.clrbits8(0x31c, 1);
            for (base, group) in [0x374, 0x3a2, 0x3d0, 0x3fe, 0x42c]
                .into_iter()
                .zip(&groups.signals)
            {
                ch.clrsetbits16(base, 0xf000, 0xa000);
                ch.write16(base + 0x4, group.multiplier);
                for (offset, value) in (0xeu32..).step_by(4).zip(group.strength) {
                    ch.clrsetbits32(base + offset, 0x3f3f_3f3f, value);
                }
                ch.clrsetbits8(base, 1, group.enable.into());
            }
            if self.dram() == Dram::Ddr3 && self.setup.topology.both_slots(channel) {
                // The command signals drive two modules.
                ch.write16(0x378, 0xcccc);
            }
            for offset in [0x45a, 0x45e, 0x462, 0x466] {
                ch.clrsetbits8(offset, 0x3f, groups.reference);
            }
        }
        let mch = self.mch;
        mch.clrsetbits32(0x134, 0x6_3c00, 0x6_3c00);
        mch.clrsetbits16(0x174, 0x63ff, 0x63ff);
        mch.write16(0x178, 0x0135);
        mch.clrsetbits32(0x130, 0x07bd_ffe0, 0x07a9_ffa0);
        for channel in Channel::ALL {
            if !self.setup.topology.is_populated(channel) {
                mch.clrbits32(0x130, 1 << (27 + channel.index()));
            }
        }
        mch.setbits8(0x130, 1);
    }

    pub(super) fn wait_compensation(&self) -> Result<(), ServiceError> {
        if fstart_arch::wait_us(10_000, || self.mch.read8(0x130) & 1 == 0) {
            Ok(())
        } else {
            fstart_log::error!("x4x: compensation does not finish");
            Err(ServiceError::Timeout)
        }
    }

    /// Set which ranks terminate the data lines on reads and writes.
    pub(super) fn program_termination(&self) {
        let (tables, strength) = match self.dram() {
            Dram::Ddr2 => (&DDR2_TERMINATION, 0x66b),
            Dram::Ddr3 => (&DDR3_TERMINATION, 0x778),
        };
        for (channel, ch) in self.channels() {
            let (high, low) = tables[self.setup.topology.load(channel)];
            ch.write16(0x298, low);
            ch.write16(0x294, high);
            ch.clrsetbits16(0x29c, 0xfff, strength);
            ch.clrsetbits32(0x260, 0x070e_3c00, 0x0306_3c00);
        }
    }

    pub(super) fn enable_outputs(&self) {
        let mch = self.mch;
        for (channel, ch) in self.channels() {
            if channel == Channel::B && self.revision < 2 {
                mch.setbits8(0x5dd, 0x3f);
                mch.setbits8(0x5d8, 1);
            }
            ch.setbits8(0x5dd, 0x3f);
            ch.setbits8(0x5d8, 0x7);
        }
    }
}

struct SignalCompensation {
    multiplier: u16,
    strength: [u32; 8],
    enable: bool,
}

struct Compensation {
    data: [u32; 8],
    signals: [SignalCompensation; 5],
    reference: u8,
}

const fn signals(multiplier: u16, strength: [u32; 8], enable: bool) -> SignalCompensation {
    SignalCompensation {
        multiplier,
        strength,
        enable,
    }
}

const DDR2_COMMAND: [u32; 8] = [
    0x0202_0202,
    0x0302_0202,
    0x0404_0303,
    0x0606_0505,
    0x0202_0202,
    0x0303_0202,
    0x0404_0403,
    0x0606_0505,
];
const DDR2_CLOCK: [u32; 8] = [
    0x0403_0303,
    0x0504_0404,
    0x0707_0605,
    0x0909_0808,
    0x0303_0202,
    0x0504_0303,
    0x0707_0605,
    0x0808_0808,
];
const DDR2_COMPENSATION: Compensation = Compensation {
    data: [
        0x0404_0404,
        0x0605_0505,
        0x0909_0807,
        0x0d0c_0b0a,
        0x0404_0404,
        0x0807_0605,
        0x0c0b_0a09,
        0x100f_0e0d,
    ],
    signals: [
        signals(0xaaaa, DDR2_COMMAND, false),
        signals(0x7777, DDR2_COMMAND, true),
        signals(0x7777, DDR2_COMMAND, true),
        signals(0x7777, DDR2_CLOCK, false),
        signals(0x7777, DDR2_CLOCK, false),
    ],
    reference: 0x12,
};

const DDR3_CONTROL: [u32; 8] = [
    0x0404_0404,
    0x0404_0404,
    0x0706_0504,
    0x0909_0808,
    0x0404_0404,
    0x0404_0404,
    0x0807_0605,
    0x0b0b_0a09,
];
const DDR3_COMPENSATION: Compensation = Compensation {
    data: [
        0x0606_0606,
        0x0606_0606,
        0x0b09_0807,
        0x1211_0f0d,
        0x0606_0606,
        0x0807_0606,
        0x0d0b_0a09,
        0x1616_1511,
    ],
    signals: [
        signals(
            0xbbbb,
            [
                0x0505_0505,
                0x0505_0505,
                0x0606_0605,
                0x0908_0707,
                0x0505_0505,
                0x0505_0505,
                0x0706_0606,
                0x0909_0807,
            ],
            false,
        ),
        signals(0x6666, DDR3_CONTROL, true),
        signals(0x6666, DDR3_CONTROL, true),
        signals(0x6666, [0x3434_3434; 8], false),
        signals(0x6666, [0x3434_3434; 8], false),
    ],
    reference: 0x36,
};

/// Values of channel offsets 0x294 and 0x298, by [`super::topology::Topology::load`].
type Termination = [(u16, u16); 16];

const DDR2_TERMINATION: Termination = [
    (0x0000, 0x0000),
    (0x0000, 0x0001),
    (0x0000, 0x0011),
    (0x0000, 0x0001),
    (0x0004, 0x0000),
    (0x0101, 0x0404),
    (0x0101, 0x4444),
    (0x0101, 0x0404),
    (0x0044, 0x0000),
    (0x1111, 0x0404),
    (0x1111, 0x4444),
    (0x1111, 0x0404),
    (0x0004, 0x0000),
    (0x0101, 0x0404),
    (0x0101, 0x4444),
    (0x0101, 0x0404),
];

const DDR3_TERMINATION: Termination = [
    (0x0000, 0x0000),
    (0x0000, 0x0001),
    (0x0000, 0x0021),
    (0x0000, 0x0001),
    (0x0004, 0x0000),
    (0x0105, 0x0405),
    (0x0105, 0x4465),
    (0x0105, 0x0405),
    (0x0084, 0x0000),
    (0x1195, 0x0405),
    (0x1195, 0x4465),
    (0x1195, 0x0405),
    (0x0004, 0x0000),
    (0x0105, 0x0405),
    (0x0105, 0x4465),
    (0x0105, 0x0405),
];
