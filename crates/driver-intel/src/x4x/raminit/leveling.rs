//! DDR3 write leveling: line DQS up with the clock at each chip.

use super::super::regs::{Channel, LaneSample};
use super::controller::Controller;
use super::dll::{ChannelDelays, set_dq, set_dqs};
use super::jedec::{Command, DDR3_DRIVE_34_OHM, rank_address, write_memory};
use super::speed::Speed;
use fstart_core::mmio::{BarReg, MmioWindow};
use fstart_core::services::ServiceError;
use tock_registers::interfaces::Readable;

const OUTPUT_OFF: u32 = 1 << 12;
const LEVELING: u32 = 1 << 7;

impl Controller<'_> {
    pub(super) fn level_writes(&self, delays: &mut [ChannelDelays; 2]) -> Result<(), ServiceError> {
        let mch = self.mch;
        let speed = self.setup.point.speed();
        for (channel, ch) in self.channels() {
            let delays = &mut delays[channel.index()];
            self.level_channel(channel, ch, &mut delays.dqs)
                .inspect_err(|_| {
                    fstart_log::error!("x4x: write leveling of channel {} failed", channel as u32);
                })?;
        }
        mch.setbits8(0x5dc, 1 << 7);

        // DQ follows DQS by about a quarter clock, which write training refines.
        let steps = match speed {
            Speed::Ddr3_1067 => 32,
            Speed::Ddr3_1333 => 42,
            _ => 39,
        };
        for (channel, ch) in self.channels() {
            let delays = &mut delays[channel.index()];
            delays.dq = delays.dqs;
            for (lane, dq) in delays.dq.iter_mut().enumerate() {
                for _ in 0..steps {
                    dq.step_up(speed)?;
                }
                set_dq(ch, lane, *dq);
            }
        }
        Ok(())
    }

    fn level_channel(
        &self,
        channel: Channel,
        ch: MmioWindow,
        dqs: &mut [super::speed::Delay; 8],
    ) -> Result<(), ServiceError> {
        let mch = self.mch;
        let topology = &self.setup.topology;
        let ranks = || topology.ranks(channel);
        let target = ranks().next().ok_or(ServiceError::NoDevice)?;
        // The other module terminates with its first rank.
        let other = ranks().find(|rank| rank / 2 != target / 2);

        ch.clrbits8(0x5d8, 0x0e);
        ch.clrsetbits16(0x5c4, 0x3fff, 0x3fff);
        ch.clrbits8(0x265, 0x1f);
        for rank in ranks() {
            // 0x91 is what the reference code programs on the other module.
            // JEDEC does not define this termination value.
            let (termination, mode) = match rank {
                rank if rank == target => (0x11, LEVELING),
                rank if Some(rank) == other => (0x91, OUTPUT_OFF),
                _ => (0, OUTPUT_OFF),
            };
            let value = termination << 2 | mode | DDR3_DRIVE_34_OHM;
            self.send(channel, rank, Command::ModeRegister1, value);
        }
        let terminating = [Some(target), other]
            .into_iter()
            .flatten()
            .fold(0, |mask, rank| mask | 1 << rank);
        ch.clrsetbits8(0x29a, 0x0f, terminating);
        ch.clrsetbits8(0x271, 0x7e, 0x4e);
        ch.setbits8(0x5d9, 1 << 2);
        mch.clrsetbits32(0x1a0, 0x07ff_ffff, 0x0001_4000);

        self.find_clock_edge(ch, rank_address(channel, target), dqs)?;

        ch.clrbits8(0x29a, 0x0f);
        ch.clrsetbits8(0x271, 0x7e, 0x0e);
        ch.clrbits8(0x5d9, 1 << 2);
        mch.clrsetbits32(0x1a0, 0x07ff_ffff, 0x0055_5801);

        let normal = |rank| self.ddr3_mode1(channel, rank);
        self.send(channel, target, Command::ModeRegister1, normal(target));
        self.send(channel, target, Command::Normal, 1 << 12);
        ch.setbits8(0x5d8, 0x0e);
        ch.clrsetbits16(0x5c4, 0x3fff, 0x1807);
        ch.clrbits8(0x265, 0x1f);
        for rank in ranks() {
            self.send(channel, rank, Command::ModeRegister1, normal(rank));
        }
        Ok(())
    }

    /// Move the DQS of every lane to where its chip samples the clock low, and
    /// then to where it samples it high.
    fn find_clock_edge(
        &self,
        ch: MmioWindow,
        address: u32,
        dqs: &mut [super::speed::Delay; 8],
    ) -> Result<(), ServiceError> {
        const SAMPLES: u32 = 5;
        let speed = self.setup.point.speed();
        let saved = ch.read8(0x24d);
        for (lane, delay) in dqs.iter().enumerate() {
            set_dqs(ch, lane, *delay);
        }
        for high in [false, true] {
            let mut pending = [true; 8];
            while pending.contains(&true) {
                let highs = sample_lanes(ch, address, SAMPLES);
                for (lane, pending) in pending.iter_mut().enumerate().filter(|(_, p)| **p) {
                    let delay = &mut dqs[lane];
                    if highs[lane] == if high { SAMPLES } else { 0 } {
                        *pending = false;
                    } else if high {
                        delay.step_up(speed)?;
                    } else {
                        delay.step_down(speed)?;
                    }
                    set_dqs(ch, lane, *delay);
                }
            }
        }
        ch.write8(0x24d, saved);
        Ok(())
    }
}

/// How often out of `samples` each lane's chip saw the clock high.
fn sample_lanes(ch: MmioWindow, address: u32, samples: u32) -> [u32; 8] {
    let mut highs = [0; 8];
    for _ in 0..samples {
        write_memory(address, 0x1234_1234);
        write_memory(address + 4, 0x1234_1234);
        fstart_arch::udelay(5);
        for (lane, highs) in (0u32..).zip(&mut highs) {
            let sample: BarReg<u8, LaneSample::Register> = BarReg::new(0x561 + lane * 4);
            *highs += u32::from(ch.reg(sample).is_set(LaneSample::DQ_HIGH));
        }
    }
    highs
}
