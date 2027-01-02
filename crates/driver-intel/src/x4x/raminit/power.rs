//! Performance and power settings, after training.

use super::super::regs::{FsbClock, HostBridge};
use super::controller::Controller;
use super::jedec::enable_scheduler;
use super::speed::{Dram, MemoryClock, Speed};
use tock_registers::interfaces::{Readable, Writeable};

impl Controller<'_> {
    pub(super) fn enable_enhancements(&self, hb: &HostBridge) {
        let mch = self.mch;
        let fsb = self.setup.fsb;
        let clock = self.setup.point.speed().clock();
        mch.write32(0xfb0, 0x1000_d024);
        mch.write32(0xfb4, 0xc842);
        mch.write32(0xfbc, 0xf);
        mch.write32(0xfc4, 0x0fe2_2244);
        mch.write8(0x12f, 0x5c);
        mch.setbits8(0xfb0, 1);
        if clock <= MemoryClock::Mt800 {
            mch.setbits8(0x12f, 1 << 1);
        } else {
            mch.clrbits8(0x12f, 1 << 1);
        }
        mch.clrsetbits8(0x6c0, 0xf0, 0xa0);
        mch.write32(0xfa8, 0x0030_d400);
        for (_, ch) in self.channels() {
            enable_scheduler(ch);
            ch.setbits16(0x272, 1 << 8);
            ch.clrsetbits8(0x243, 0x3, 0x1);
            ch.write32(0x288, 0x0804_0200);
            ch.write32(0x28c, 0xff40_2010);
            ch.write32(0x290, 0x04f2_091c);
        }

        let unlocked = hb.reset_control.get();
        hb.reset_control.set(unlocked | 1);
        let fast_bus = u32::from(fsb == FsbClock::Mt1333);
        mch.clrsetbits32(0xfa0, 0x2_0002, 0x2 | fast_bus << 17);
        let arbiter = match (fsb, clock) {
            (FsbClock::Mt1333, MemoryClock::Mt1067) => 0x2190_00c3,
            (FsbClock::Mt1333, _) => 0x2191_00c3,
            (FsbClock::Mt1067, _) => 0x2190_00c2,
            (FsbClock::Mt800, _) => 0x2191_00c2,
        };
        mch.clrsetbits32(0xfa4, 0x2191_00c3, arbiter);
        let queue = match fsb {
            FsbClock::Mt800 => 0x53,
            FsbClock::Mt1067 => 0x5a,
            FsbClock::Mt1333 => 0x62,
        };
        mch.write32(0x2c, 0x4_4a00 | queue);
        mch.write32(0x30, 0x001f_5a86);
        mch.write32(0x34, 0x0190_2810);
        mch.write32(0x38, 0xf700_0000);
        let snoop = match fsb {
            FsbClock::Mt800 => 0x2301_4410,
            _ => 0x6501_4410,
        };
        mch.write32(0x3c, snoop);
        let defer = match fsb {
            FsbClock::Mt1333 => 0x8b03_8000,
            _ => 0x8f03_8000,
        };
        mch.clrsetbits32(0x40, 0x8f03_8000, defer);
        let slow_bus = u32::from(fsb != FsbClock::Mt1333);
        mch.write32(0x20, 0x1_3001 | slow_bus << 17);
        hb.reset_control.set(unlocked & !1);

        // Repeat the driver compensation from time to time.
        mch.clrsetbits16(0x160, 0xfff, 0x999);
        mch.setbits16(0x1b4, 0x3000);
        mch.setbits8(0x130, 1 << 7 | 1 << 1);
    }

    pub(super) fn save_power(&self) {
        let mch = self.mch;
        let point = &self.setup.point;
        let settings = point.settings();
        let both = self.channels().count() == 2;
        mch.write32(0x14, if both { 0x0010_461f } else { 0x0010_691f });
        mch.write32(0x18, 0xdf64_37f7);
        mch.write32(0x1c, 0);
        mch.clrsetbits32(0x24, 0xe000_0000, 0x6000_0000);
        mch.clrsetbits32(0x44, 0x1fef_0000, 0x006b_0000);
        mch.write16(0x115, settings.power_down.0);
        mch.clrsetbits32(0x117, 0x00ff_ffff, settings.power_down.1);
        mch.write8(0x124, 0x7);
        mch.write16(0x12a, 0x0080);
        mch.write8(0x12c, 0xa0);
        mch.clrbits16(0x174, 1 << 15);
        mch.setbits16(0x188, 0x1f00);
        mch.clrbits8(0x18c, 1 << 3);
        mch.setbits8(0x192, 1);
        mch.setbits8(0x193, 0xf);
        mch.clrsetbits16(0x1b4, 0x480, 0x80);
        mch.clrsetbits16(0x210, 0x1fff, 0x3f);
        let clock_gate = match point.speed() {
            Speed::Ddr2_667 => 0x23_0000,
            Speed::Ddr2_800 | Speed::Ddr3_800 => 0x28_0000,
            Speed::Ddr3_1067 => 0x35_0000,
            Speed::Ddr3_1333 => 0xff_0000,
        };
        mch.clrsetbits32(0x6d1, 0x00ff_03ff, 0x100 | clock_gate);
        mch.setbits8(0x212, 0x7f);
        mch.clrsetbits32(0x2c0, 0xf_fff0, 0xc_c5f0);
        mch.setbits8(0x2c4, 0x70);
        mch.clrsetbits32(0x2d1, 0x00ff_ffff, 0x00ff_2831);
        mch.write32(0x2d4, 0x4045_3600);
        mch.write32(0x300, 0x0c0b_0a08);
        mch.write32(0x304, 0x0604_0201);
        mch.clrsetbits32(0x30c, 0x4_3c0f, 0x4_1405);
        let (exit, entry) = match self.dram() {
            Dram::Ddr2 => (0x232, 0x2864),
            Dram::Ddr3 => (0x764, 0x78c8),
        };
        mch.write16(0x610, exit);
        mch.write16(0x612, entry);
        mch.clrsetbits32(0x62c, 0x0c00_0000, 0x0400_0000);
        mch.write32(0xae4, 0);
        mch.clrsetbits32(0xc00, 0xf_0000, 0x1_0000);
        for (offset, value) in [
            (0xf00, 0x393a_3b3c),
            (0xf04, 0x3d3e_3f40),
            (0xf08, 0x393a_3b3c),
            (0xf0c, 0x3d3e_3f40),
        ] {
            mch.write32(offset, value);
        }
        mch.clrbits32(0xf18, 0xfff0_0001);
        for (offset, value) in [
            (0xf48, 0xfff0_ffe0),
            (0xf4c, 0xffc0_ff00),
            (0xf50, 0xfc00_f000),
            (0xf54, 0xc000_8000),
        ] {
            mch.write32(offset, value);
        }
        mch.setbits32(0xf6c, 0xffff_0000);
        mch.clrbits32(0xfac, 0x8000_0000);
        mch.clrbits32(0xfb8, 0xff00_0000);
        mch.clrsetbits32(0xfbc, 0x7_f800, 0xf000);
        mch.write32(0x1104, 0x0300_3232);
        mch.write32(0x1108, 0x74);
        let slowest = self.setup.fsb == FsbClock::Mt800;
        mch.write32(0x110c, if slowest { 0xaa } else { 0x100 });
        mch.write32(0x1110, 0x1081_0300);
        mch.write32(0x1114, 0);

        // Early steppings hang with this bit set.
        let gating = if self.revision < 3 { 0x38 } else { 0x3c };
        for (_, ch) in self.channels() {
            ch.write8(0x239, point.write_latency() as u8 + 15);
            ch.write16(0x23c, settings.idle);
            ch.clrsetbits32(0x248, 0x0070_6033, 0x0040_6033);
            ch.setbits32(0x260, 1 << 16);
            ch.write8(0x264, settings.self_refresh);
            ch.clrsetbits8(0x592, 0x3f, gating);
            ch.clrsetbits8(0x593, 0x1f, 0x1e);
        }
        for lane in 0..8 {
            mch.clrbits8(0x561 + lane * 4, 1 << 3);
        }
    }
}
