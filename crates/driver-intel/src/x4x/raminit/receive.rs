//! Receive enable calibration: when to start listening for a read's DQS.

use super::super::regs::{Channel, LaneSample, RECEIVE_COARSE, ReceiveCoarse, ReceiveFine};
use super::controller::Controller;
use super::jedec::{rank_address, read_memory};
use fstart_core::mmio::{BarReg, MmioWindow};
use fstart_core::services::ServiceError;
use tock_registers::interfaces::{ReadWriteable, Readable};

const TAPS: u16 = 15;
const MEDIUMS: u16 = 4;
/// A quarter clock, in taps.
const MEDIUM: u16 = TAPS;
/// A clock, in taps.
const COARSE: u16 = MEDIUMS * MEDIUM;
const LIMIT: u16 = 16 * COARSE;

/// A receive enable delay, counted in DLL taps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Position(u16);

impl Position {
    fn later(self, taps: u16) -> Result<Self, ServiceError> {
        match self.0 + taps {
            taps if taps < LIMIT => Ok(Self(taps)),
            _ => Err(ServiceError::HardwareError),
        }
    }

    fn earlier(self, taps: u16) -> Result<Self, ServiceError> {
        self.0
            .checked_sub(taps)
            .map(Self)
            .ok_or(ServiceError::HardwareError)
    }

    const fn coarse(self) -> u16 {
        self.0 / COARSE
    }

    const fn medium(self) -> u16 {
        self.0 % COARSE / MEDIUM
    }

    const fn tap(self) -> u16 {
        self.0 % TAPS
    }
}

/// One lane under calibration.
struct Lane<'a> {
    controller: &'a Controller<'a>,
    channel: MmioWindow,
    lane: usize,
    /// A populated rank of the channel.
    address: u32,
    position: Position,
    /// Phase interpolator, finer than a tap.
    pi: u8,
}

impl Lane<'_> {
    fn move_to(&mut self, position: Position) {
        self.position = position;
        let ch = self.channel;
        ch.reg(RECEIVE_COARSE)
            .modify(ReceiveCoarse::COARSE.val(position.coarse().into()));
        let shift = self.lane * 2;
        ch.clrsetbits16(0x58c, 3 << shift, position.medium() << shift);
        let fine: BarReg<u8, ReceiveFine::Register> = BarReg::new(0x560 + self.lane as u32 * 4);
        ch.reg(fine)
            .modify(ReceiveFine::TAP.val(position.tap() as u8) + ReceiveFine::PI.val(self.pi));
    }

    fn later(&mut self, taps: u16) -> Result<(), ServiceError> {
        self.position.later(taps).map(|to| self.move_to(to))
    }

    fn earlier(&mut self, taps: u16) -> Result<(), ServiceError> {
        self.position.earlier(taps).map(|to| self.move_to(to))
    }

    /// Whether DQS is high at this position of a read.
    fn strobe_is_high(&self) -> bool {
        for channel in Channel::ALL {
            let ch = channel.window(self.controller.mch);
            ch.clrbits8(0x5d8, 1 << 1);
            fstart_arch::udelay(1);
            ch.setbits8(0x5d8, 1 << 1);
            fstart_arch::udelay(1);
        }
        read_memory(self.address);
        let sample: BarReg<u8, LaneSample::Register> = BarReg::new(0x561 + self.lane as u32 * 4);
        self.channel.reg(sample).is_set(LaneSample::DQS_HIGH)
    }

    /// Settle on the tap before the next rising edge.
    fn find_rising_edge(&mut self) -> Result<(), ServiceError> {
        while !self.strobe_is_high() {
            self.later(MEDIUM)?;
        }
        self.earlier(MEDIUM)?;
        // The strobe may read high here already. It does so by hysteresis, so
        // always take a step first.
        loop {
            self.later(1)?;
            if self.strobe_is_high() {
                return Ok(());
            }
        }
    }

    fn calibrate(&mut self) -> Result<(), ServiceError> {
        let shift = self.lane * 2;
        self.move_to(self.position);
        self.channel.clrsetbits16(0x588, 3 << shift, 1 << shift);

        while self.strobe_is_high() {
            self.later(MEDIUM)?;
        }
        self.later(MEDIUM)?;
        self.find_rising_edge()?;
        self.pi = 3;
        self.earlier(1)?;

        // Go back by whole clocks into the preamble, which is low.
        self.later(MEDIUM)?;
        if !self.strobe_is_high() {
            return Err(ServiceError::HardwareError);
        }
        while self.strobe_is_high() {
            self.earlier(COARSE)?;
        }
        self.find_rising_edge()?;
        self.pi = 7;
        self.earlier(1)?;

        self.channel.clrbits16(0x588, 3 << shift);
        Ok(())
    }
}

impl Controller<'_> {
    pub(super) fn calibrate_receive_enable(&self) -> Result<(), ServiceError> {
        let mch = self.mch;
        mch.clrbits8(0x5d8, 3 << 2);
        mch.clrbits8(0x9d8, 3 << 2);
        mch.clrbits8(0x5dc, 1 << 7);
        for (channel, ch) in self.channels() {
            self.calibrate_channel(channel, ch).inspect_err(|_| {
                fstart_log::error!(
                    "x4x: receive enable calibration of channel {} failed",
                    channel as u32
                );
            })?;
        }
        for channel in Channel::ALL {
            let ch = channel.window(mch);
            ch.clrbits8(0x5d8, 7 << 1);
            ch.setbits8(0x5d8, 1 << 1);
            ch.setbits8(0x5d8, 1 << 2);
            ch.setbits8(0x5d8, 1 << 3);
        }
        mch.setbits8(0x5dc, 1 << 7);
        mch.clrbits8(0x5dc, 1 << 7);
        mch.setbits8(0x5dc, 1 << 7);
        Ok(())
    }

    fn calibrate_channel(&self, channel: Channel, ch: MmioWindow) -> Result<(), ServiceError> {
        let rank = (self.setup.topology.ranks(channel).next()).ok_or(ServiceError::NoDevice)?;
        let mut positions = [Position(0); 8];
        for (lane, position) in positions.iter_mut().enumerate() {
            // Lanes further away answer later.
            let start = (self.setup.point.cas() as u16 + 1) * COARSE + lane as u16 / 2 * MEDIUM;
            let mut calibration = Lane {
                controller: self,
                channel: ch,
                lane,
                address: rank_address(channel, rank),
                position: Position(start),
                pi: 0,
            };
            calibration.calibrate()?;
            *position = calibration.position;
        }
        // The lanes share the coarse delay, plus up to three clocks each.
        let common = positions
            .map(Position::coarse)
            .into_iter()
            .min()
            .unwrap_or(0);
        for (lane, position) in positions.into_iter().enumerate() {
            let offset = position.coarse() - common;
            if offset > 3 {
                return Err(ServiceError::HardwareError);
            }
            ch.clrsetbits16(0x5fa, 3 << (lane * 2), offset << (lane * 2));
            fstart_log::debug!(
                "x4x: ch{} lane {} receive enable {}+{} medium {} tap {}",
                channel as u32,
                lane as u32,
                common,
                offset,
                position.medium(),
                position.tap()
            );
        }
        ch.reg(RECEIVE_COARSE)
            .modify(ReceiveCoarse::COARSE.val(common.into()));
        Ok(())
    }
}
