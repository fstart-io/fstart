//! Memory initialization commands, and the address map they and training use.

use super::super::regs::{Channel, FsbClock, HostBridge};
use super::controller::Controller;
use super::speed::{Dram, Speed, crossing};
use fstart_core::mmio::MmioWindow;
use fstart_core::services::ServiceError;
use tock_registers::interfaces::Writeable;

/// Memory address of a rank in the training map: 128 MiB per rank, and
/// channel B above channel A.
pub(super) fn rank_address(channel: Channel, rank: u8) -> u32 {
    channel as u32 * (512 << 20) + u32::from(rank) * (128 << 20)
}

pub(super) fn read_memory(address: u32) -> u32 {
    debug_assert!(address.is_multiple_of(4));
    // SAFETY: an aligned address below the 1 GiB of the training map, which is
    // identity mapped and uncached. No Rust object lives in memory yet: the
    // bootblock runs from flash and cache.
    unsafe { fstart_arch::x86::read_phys32(address as usize) }
}

pub(super) fn write_memory(address: u32, value: u32) {
    debug_assert!(address.is_multiple_of(4));
    // SAFETY: as for `read_memory`.
    unsafe { fstart_arch::x86::write_phys32(address as usize, value) }
}

/// Command the controller sends for a memory read (0x271 bits 5:1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Command {
    Nop = 0x02,
    PrechargeAll = 0x04,
    ModeRegister0 = 0x06,
    ZqCalibration = 0x0a,
    Refresh = 0x0c,
    /// Reads are reads.
    Normal = 0x0e,
    ModeRegister1 = 0x18,
    ModeRegister2 = 0x28,
    ModeRegister3 = 0x38,
}

/// DDR3 rank 1 has A3/A4, A5/A6, A7/A8 and BA0/BA1 swapped.
fn swap_pair(value: u32, bit: u32) -> u32 {
    let differ = (value >> bit ^ value >> (bit + 1)) & 1;
    value ^ (differ << bit | differ << (bit + 1))
}

impl Controller<'_> {
    pub(super) fn send(&self, channel: Channel, rank: u8, command: Command, value: u32) {
        let mirrored = rank % 2 == 1
            && self
                .setup
                .topology
                .rank(channel, rank)
                .is_some_and(|dimm| dimm.mirrored);
        let (code, value) = if mirrored {
            // Bits 5:4 of the command are the bank address.
            (
                swap_pair(command as u32, 4) as u8,
                [3, 5, 7].into_iter().fold(value, swap_pair),
            )
        } else {
            (command as u8, value)
        };
        self.set_command(code);
        read_memory(rank_address(channel, rank) | value << 3);
        fstart_arch::udelay(10);
        self.set_command(Command::Normal as u8);
    }

    fn set_command(&self, code: u8) {
        self.mch.clrsetbits8(0x271, 0x3e, code);
        self.mch.clrsetbits8(0x671, 0x3e, code);
    }

    /// Map the ranks as [`rank_address`] says.
    pub(super) fn map_for_training(&self, hb: &HostBridge) {
        let mch = self.mch;
        for channel in Channel::ALL {
            let ch = channel.window(mch);
            ch.clrsetbits32(0x260, 1, 0xf << 20);
            ch.write16(0x208, 0x0101);
            ch.write16(0x20a, 0x0101);
            // Stacked, channel B's last rank holds the combined total of both
            // channels (512 MiB + 512 MiB = 16 in 64 MiB units).
            let last = match channel {
                Channel::A => 8,
                Channel::B => 16,
            };
            for (offset, boundary) in (0x200..).step_by(2).zip([2, 4, 6, last]) {
                ch.write16(offset, boundary);
            }
        }
        mch.setbits8(0x111, 1 << 1);
        mch.write32(0x104, 0);
        mch.write16(0x102, 0x400);
        mch.write8(0x110, 2 << 5 | 3 << 3);
        mch.write16(0x10e, 0);
        mch.write32(0x108, 0);
        // 1 GiB, in units of 1 MiB (bits 15:4), 64 MiB and 1 MiB.
        hb.tolud.set(0x4000);
        hb.tom.set(0x10);
        hb.touud.set(0x400);
        hb.gbsm.set(1 << 30);
        hb.bgsm.set(1 << 30);
        hb.tsegmb.set(1 << 30);
    }

    pub(super) fn reset_ddr3(&self) {
        let mch = self.mch;
        mch.clrbits8(0x1a8, 1 << 1);
        mch.setbits8(0x5da, 1 << 7);
        fstart_arch::udelay(500);
        mch.clrbits8(0x1a8, 1 << 1);
        mch.clrbits8(0x5da, 1 << 7);
        fstart_arch::udelay(500);
    }

    pub(super) fn prepare_commands(&self) {
        self.mch.setbits8(0x40, 1 << 1);
        for (_, ch) in self.channels() {
            ch.setbits32(0x260, 1 << 27);
        }
        self.mch.setbits16(0x212, 0xf << 12);
        self.mch.setbits16(0x212, 0xf << 8);
    }

    pub(super) fn initialize_memory(&self) {
        for (channel, _) in self.channels() {
            for rank in self.setup.topology.ranks(channel) {
                match self.dram() {
                    Dram::Ddr2 => self.initialize_ddr2_rank(channel, rank),
                    Dram::Ddr3 => self.initialize_ddr3_rank(channel, rank),
                }
            }
        }
    }

    fn initialize_ddr2_rank(&self, channel: Channel, rank: u8) {
        use Command::*;
        const DLL_RESET: u32 = 1 << 8;
        const OCD_DEFAULT: u32 = 7 << 7;
        let setup = self.setup;
        // Burst length 8, interleaved.
        let mode = setup.point.cas() << 4 | (setup.timings.wr - 1) << 9 | 0xb;
        let termination = u32::from(DDR2_RTT[setup.topology.load(channel)][usize::from(rank)]) << 2;
        for (command, value) in [
            (Nop, 0),
            (PrechargeAll, 0),
            (ModeRegister2, 0),
            (ModeRegister3, 0),
            (ModeRegister1, termination),
            (ModeRegister0, mode | DLL_RESET),
            (PrechargeAll, 0),
            (Refresh, 0),
            (Refresh, 0),
            (ModeRegister0, mode),
            (ModeRegister1, termination | OCD_DEFAULT),
            (ModeRegister1, termination),
        ] {
            self.send(channel, rank, command, value);
            fstart_arch::udelay(1);
        }
    }

    fn initialize_ddr3_rank(&self, channel: Channel, rank: u8) {
        use Command::*;
        let setup = self.setup;
        let write_latency = match setup.point.speed() {
            Speed::Ddr3_1067 => 1,
            Speed::Ddr3_1333 => 2,
            _ => 0,
        } << 3;
        // Terminate writes with 120 ohm if there are two modules.
        let dynamic = u32::from(setup.topology.both_slots(channel)) << 10;
        let recovery = match setup.timings.wr {
            wr @ 5..=8 => wr - 4,
            wr => (wr / 2) & 7,
        };
        const INTERLEAVED: u32 = 1 << 3;
        const DLL_RESET: u32 = 1 << 8;
        const FAST_POWER_DOWN_EXIT: u32 = 1 << 12;
        let mode = FAST_POWER_DOWN_EXIT
            | recovery << 9
            | DLL_RESET
            | (setup.point.cas() - 4) << 4
            | INTERLEAVED;
        self.send(channel, rank, Nop, 0);
        fstart_arch::udelay(200);
        self.send(channel, rank, ModeRegister2, write_latency | dynamic);
        self.send(channel, rank, ModeRegister3, 0);
        self.send(channel, rank, ModeRegister1, self.ddr3_mode1(channel, rank));
        self.send(channel, rank, ModeRegister0, mode);
        self.send(channel, rank, ZqCalibration, 1 << 10);
    }

    /// DDR3 mode register 1 for normal operation.
    pub(super) fn ddr3_mode1(&self, channel: Channel, rank: u8) -> u32 {
        let termination = DDR3_RTT[self.setup.topology.load(channel)][usize::from(rank)];
        u32::from(termination) << 2 | DDR3_DRIVE_34_OHM
    }

    /// Reset the memory once more after leveling, which leaves it confused.
    pub(super) fn reset_ddr3_again(&self) {
        let mch = self.mch;
        mch.setbits8(0x1a8, 1 << 1);
        mch.clrbits8(0x5da, 1 << 7);
        mch.clrbits8(0x1a8, 1 << 1);
        mch.clrsetbits8(0x5da, 0x3, 0x1);
        fstart_arch::udelay(200);
        mch.clrbits8(0x1a8, 1 << 1);
        mch.setbits8(0x5da, 1 << 7);
        mch.clrbits8(0x5da, 1 << 7);
        fstart_arch::udelay(500);
        mch.setbits8(0x5da, 0x3);
        mch.clrbits8(0x5da, 0x3);
        self.initialize_memory();
    }

    /// Hand the memory over to the controller: refresh and normal reads.
    pub(super) fn finish_commands(&self) -> Result<(), ServiceError> {
        let mch = self.mch;
        let fifo = crossing(self.setup.fsb, self.setup.point.speed())
            .ok_or(ServiceError::NotSupported)?
            .fifo;
        mch.clrbits8(0x40, 1 << 1);
        for (channel, ch) in self.channels() {
            let early = matches!(
                (self.setup.point.speed(), self.setup.fsb, channel),
                (Speed::Ddr2_667, FsbClock::Mt1067, Channel::B)
            );
            let (first, second) = (fifo.0, fifo.1 - u32::from(early));
            ch.clrsetbits32(0x274, 0xf_ff00, 2 << 18 | first << 13 | second << 8);
            ch.clrbits8(0x274, 1 << 7);
            enable_scheduler(ch);
            ch.setbits8(0x271, 0xe);
        }
        mch.setbits8(0x2c4, 1 << 3);
        mch.setbits8(0x2c3, 1 << 6);
        mch.setbits8(0x2c4, 1 << 2);
        for (_, ch) in self.channels() {
            ch.setbits32(0x268, 3 << 30);
        }
        Ok(())
    }

    /// Open every bank once.
    pub(super) fn open_banks(&self) {
        for (channel, _) in self.channels() {
            for rank in self.setup.topology.ranks(channel) {
                for bank in 0..4 {
                    read_memory(rank_address(channel, rank) | 0x80_0000 | bank << 12);
                }
            }
        }
    }
}

pub(super) fn enable_scheduler(ch: MmioWindow) {
    ch.setbits8(0x26c, 1);
    ch.write32(0x278, 0x8814_1881);
    ch.write16(0x27c, 0x0041);
    ch.write8(0x292, 0xf2);
}

/// Output driver impedance of RZQ/7.
pub(super) const DDR3_DRIVE_34_OHM: u32 = 1 << 1;

/// On-die termination by module load and rank: mode register 1 bits 6 and 2.
const DDR2_RTT: [[u8; 4]; 16] = [
    [0x00, 0x00, 0x00, 0x00],
    [0x01, 0x00, 0x00, 0x00],
    [0x01, 0x01, 0x00, 0x00],
    [0x01, 0x00, 0x00, 0x00],
    [0x00, 0x00, 0x01, 0x00],
    [0x11, 0x00, 0x11, 0x00],
    [0x11, 0x11, 0x11, 0x00],
    [0x11, 0x00, 0x11, 0x00],
    [0x00, 0x00, 0x01, 0x01],
    [0x11, 0x00, 0x11, 0x11],
    [0x11, 0x11, 0x11, 0x11],
    [0x11, 0x00, 0x11, 0x11],
    [0x00, 0x00, 0x01, 0x00],
    [0x11, 0x00, 0x11, 0x00],
    [0x11, 0x11, 0x11, 0x00],
    [0x11, 0x00, 0x11, 0x00],
];

/// Nominal termination by module load and rank: mode register 1 bits 9, 6 and 2.
const DDR3_RTT: [[u8; 4]; 16] = [
    [0x00, 0x00, 0x00, 0x00],
    [0x11, 0x00, 0x00, 0x00],
    [0x11, 0x11, 0x00, 0x00],
    [0x11, 0x00, 0x00, 0x00],
    [0x00, 0x00, 0x11, 0x00],
    [0x81, 0x00, 0x81, 0x00],
    [0x81, 0x81, 0x81, 0x00],
    [0x81, 0x00, 0x81, 0x00],
    [0x00, 0x00, 0x11, 0x11],
    [0x81, 0x00, 0x81, 0x81],
    [0x81, 0x81, 0x81, 0x81],
    [0x81, 0x00, 0x81, 0x81],
    [0x00, 0x00, 0x11, 0x00],
    [0x81, 0x00, 0x81, 0x00],
    [0x81, 0x81, 0x81, 0x00],
    [0x81, 0x00, 0x81, 0x00],
];
