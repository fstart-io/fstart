// SPDX-License-Identifier: MIT OR Apache-2.0
//! The modules' temperatures and power. The power control unit reads the
//! sensors on the modules and the regulators that feed them, and hands the
//! temperatures to the controllers, which refresh hot modules twice as often
//! and slow them down before they overheat. As the FSP leaves it, the
//! controllers get a constant 85 degrees instead.
//!
//! Reference: Xeon Scalable datasheet volume 2 (614073), 3.3.

use super::{Channel, Controller, ControllerId, Populated};
use crate::{
    skylake_sp::pcu::{Command, Pcu},
    xeon_sp::Error,
};
use fstart_arch::x86::wait_us;
use fstart_core::mmio::MmioRegister;
use fstart_pci::ecam::EcamDevice;
use tock_registers::{
    interfaces::{ReadWriteable, Readable},
    register_bitfields,
};

register_bitfields![u32,
    /// `chn_temp_cfg`, offset 0x108 (32-bit).
    ChannelConfig [
        /// The window a throttled module's transfers are counted in, in units
        /// of 8 clocks.
        WINDOW OFFSET(0) NUMBITS(11) [],
        /// Transfers in a window while the board signals heat.
        EXTERNAL OFFSET(16) NUMBITS(8) [],
        /// Throttle at all.
        ENABLE OFFSET(27) NUMBITS(1) [],
        SOURCE OFFSET(29) NUMBITS(1) [
            PowerControlUnit = 0
        ]
    ],
    /// `dimm_temp_th`, offset 0x120 (32-bit) and 4 more for each slot, in
    /// degrees Celsius.
    Thresholds [
        LOW OFFSET(0) NUMBITS(8) [],
        MIDDLE OFFSET(8) NUMBITS(8) [],
        /// The processor asserts `THERMTRIP#`.
        HIGH OFFSET(16) NUMBITS(8) []
    ],
    /// `dimm_temp_thrt_lmt`, offset 0x130 (32-bit) and 4 more for each slot:
    /// transfers in a window.
    Throttle [
        /// `THRT_HI`: above the middle threshold.
        ABOVE_MIDDLE OFFSET(8) NUMBITS(8) []
    ],
    /// `dimm_temp_ev_ofst`, offset 0x140 (32-bit) and 4 more for each slot.
    Events [
        /// Refresh twice as often above the low threshold.
        DOUBLE_REFRESH OFFSET(13) NUMBITS(1) []
    ],
    /// `dimmtempstat`, offset 0x150 (32-bit) and 4 more for each slot.
    Status [ CELSIUS OFFSET(0) NUMBITS(8) [] ],
    /// Offset 0x214 (32-bit): when a channel refreshes. Not public. It is close
    /// to `TC_RFTP` of Haswell's client processors, but bit 15 belongs to the
    /// next field: only so do the FSP's values for DDR4-2666 come to 7.8 us
    /// between refreshes and 350 ns for one.
    Refresh [
        /// In clocks.
        TREFI OFFSET(0) NUMBITS(15) [],
        /// 8.9 times that, in units of 1024 clocks.
        TREFIX9 OFFSET(25) NUMBITS(7) []
    ],
    /// The sensors that are there, function 5 of the power control unit, offset
    /// 0x94 (32-bit) and 4 more for the second controller. This and the next
    /// are not public; the vendor's firmware uses them like this.
    Sensors [
        /// Bit 2 * channel + slot.
        PRESENT OFFSET(0) NUMBITS(8) []
    ],
    /// Control of the bus to them, offset 0x9c (32-bit) and 4 more for the
    /// second controller.
    SensorBus [
        MODE OFFSET(11) NUMBITS(4) [
            Sensors = 3
        ],
        POLL OFFSET(20) NUMBITS(1) []
    ]
];

/// The vendor's limits. DDR4 needs twice the refresh rate above 85 degrees and
/// is specified up to 95.
const LOW: u32 = 84;
const MIDDLE: u32 = 93;
const HIGH: u32 = 100;

/// Temperature control as a whole; the vendor's firmware always sends both bits.
const CONTROL: u32 = 0b11;
/// What the controllers start with.
const INITIAL: u32 = 85;
/// How long to wait for a reading.
const READING_US: u32 = 5_000_000;

/// Set the limits of a socket's memory behind `controllers`, describe it to its
/// unit, and turn on
/// temperature control and the power meter. Without control the controllers
/// keep the 85 degrees they start with, and refresh as if hot.
pub(super) fn start(pcu: &Pcu, controllers: &[Populated<'_>]) {
    // What stays 0 has no sensors to check later.
    let forget_sensors = || {
        for controller in [ControllerId::First, ControllerId::Second] {
            sensors(pcu, controller).modify(Sensors::PRESENT.val(0));
        }
    };
    forget_sensors();
    if controllers.is_empty() {
        return;
    }
    (controllers.iter().flat_map(Populated::channels)).for_each(|channel| limit(&channel));
    // The unit takes the modules only once it knows their regulators.
    let control = regulators(pcu, controllers)
        .and_then(|()| (controllers.iter()).try_for_each(|controller| describe(pcu, controller)))
        .and_then(|()| {
            enable(
                pcu,
                Command::EnableDramThermal,
                Command::DramThermalStatus,
                CONTROL,
            )
        });
    if control.is_err() {
        fstart_log::error!("socket {}: no memory temperature control", pcu.socket);
        forget_sensors();
        return;
    }
    let present = (controllers.iter()).fold(0, |mask, populated| {
        mask | 1 << populated.controller.id as u32
    });
    let meter = enable(
        pcu,
        Command::EnableDramPower,
        Command::DramPowerStatus,
        present,
    );
    if meter.is_err() {
        fstart_log::warn!("socket {}: no memory power meter", pcu.socket);
    }
}

/// Turn on the parts in the mask `parts` of `what`, and see that they are.
fn enable(pcu: &Pcu, what: Command, status: Command, parts: u32) -> Result<(), Error> {
    pcu.mailbox(what, parts)?;
    if pcu.mailbox(status, 0)? & parts != parts {
        return Err(Error::PowerControl);
    }
    Ok(())
}

/// Tell the unit which regulator feeds each controller's modules, by its
/// address on the processor's power bus.
fn regulators(pcu: &Pcu, controllers: &[Populated<'_>]) -> Result<(), Error> {
    const FIRST: u32 = 0x10;
    const SECOND: u32 = 0x12;
    // One bit for each that answers.
    let regulators = match pcu.mailbox(Command::DramRegulators, 0)? & 0xf {
        0b01 => [FIRST, FIRST],
        0b10 => [SECOND, SECOND],
        0b11 => [FIRST, SECOND],
        _ => return Err(Error::PowerControl),
    };
    controllers.iter().try_for_each(|populated| {
        let controller = populated.controller.id;
        let regulator = regulators[controller as usize];
        pcu.mailbox(Command::DramRegulator, regulator << 8 | controller as u32)
            .map(drop)
    })
}

/// Tell the unit which modules `memory` has, and have it read their sensors.
fn describe(pcu: &Pcu, memory: &Populated<'_>) -> Result<(), Error> {
    let controller = memory.controller.id;
    let mut present = 0;
    for channel in memory.channels() {
        let mask = (0u32..)
            .zip(channel.slots)
            .fold(0, |mask, (slot, there)| mask | u32::from(there) << slot);
        present |= mask << (2 * channel.index);
        pcu.mailbox(
            Command::DramChannel,
            mask << 16 | u32::from(channel.index) << 8 | controller as u32,
        )?;
    }
    let sensors = sensors(pcu, controller);
    sensors.modify(Sensors::PRESENT.val(present));
    if sensors.read(Sensors::PRESENT) != present {
        return Err(Error::PowerControl);
    }
    pcu.register::<SensorBus::Register>(5, 0x9c + 4 * controller as u16)
        .modify(SensorBus::MODE::Sensors + SensorBus::POLL::SET);
    Ok(())
}

fn sensors(pcu: &Pcu, controller: ControllerId) -> MmioRegister<u32, Sensors::Register> {
    pcu.register(5, 0x94 + 4 * controller as u16)
}

/// Set what `channel` does as its modules get hot.
fn limit(Channel { device, slots, .. }: &Channel<'_>) {
    // SAFETY: the channel's own registers, which only the BSP programs.
    unsafe {
        device
            .register::<u32, ChannelConfig::Register>(0x108)
            .modify(
                ChannelConfig::WINDOW.val(500)
                    + ChannelConfig::EXTERNAL.val(6)
                    + ChannelConfig::ENABLE::SET
                    + ChannelConfig::SOURCE::PowerControlUnit,
            );
        for (slot, _) in (0u16..).zip(*slots).filter(|(_, there)| *there) {
            device
                .register::<u32, Thresholds::Register>(0x120 + 4 * slot)
                .modify(
                    Thresholds::LOW.val(LOW)
                        + Thresholds::MIDDLE.val(MIDDLE)
                        + Thresholds::HIGH.val(HIGH),
                );
            device
                .register::<u32, Throttle::Register>(0x130 + 4 * slot)
                .modify(Throttle::ABOVE_MIDDLE.val(6));
            device
                .register::<u32, Events::Register>(0x140 + 4 * slot)
                .modify(Events::DOUBLE_REFRESH::SET);
        }
    }
}

/// The slots of the channel of `device` with a sensor, by the mask `present`, and
/// their temperatures.
fn readings(device: EcamDevice, present: u32) -> impl Iterator<Item = (u8, u32)> {
    (0u8..2)
        .filter(move |slot| present >> slot & 1 != 0)
        .map(move |slot| {
            // SAFETY: a read of the channel's own registers.
            let status =
                unsafe { device.register::<u32, Status::Register>(0x150 + 4 * u16::from(slot)) };
            (slot, status.read(Status::CELSIUS))
        })
}

/// Wait for the temperature of every module of `controllers` that their unit has
/// a sensor for. This finds sensors that never worked, not one that fails later.
pub(super) fn check(pcu: &Pcu, controllers: &[Controller; 2]) {
    let controllers = (controllers.each_ref()).map(|controller| {
        (
            controller,
            sensors(pcu, controller.id).read(Sensors::PRESENT),
        )
    });
    let all = |(controller, present): (&Controller, u32)| {
        (0u8..)
            .zip(controller.channels)
            .flat_map(move |(channel, device)| readings(device, present >> (2 * channel)))
            .map(|(_, celsius)| celsius)
    };
    // From a dead sensor, or an absent function.
    let silent = |celsius: u32| matches!(celsius, 0 | 0xff);
    // One deadline for all of them.
    if wait_us(READING_US, || {
        (controllers.into_iter().flat_map(all))
            .all(|celsius| celsius != INITIAL && !silent(celsius))
    }) {
        return;
    }
    for (controller, present) in controllers {
        // After a warm reset the unit can take half a minute (seen on a Tioga
        // Pass). Until then the controller has a temperature above its low
        // limit, and refreshes as if hot by itself.
        if all((controller, present)).any(|celsius| celsius == INITIAL) {
            fstart_log::info!(
                "socket {} memory controller {}: temperatures are not read yet",
                pcu.socket,
                controller.id as u8
            );
        }
        for (channel, device) in (0u8..).zip(&controller.channels) {
            let dead =
                readings(*device, present >> (2 * channel)).find(|(_, celsius)| silent(*celsius));
            let Some((slot, _)) = dead else {
                continue;
            };
            match double_refresh(device) {
                Ok(()) => fstart_log::warn!(
                    "socket {} memory controller {} channel {} slot {}: no valid temperature, refreshed as if hot",
                    pcu.socket,
                    controller.id as u8,
                    channel,
                    slot
                ),
                Err(()) => fstart_log::error!(
                    "socket {} memory controller {} channel {} slot {}: no valid temperature, failed to double refresh",
                    pcu.socket,
                    controller.id as u8,
                    channel,
                    slot
                ),
            }
        }
    }
}

/// Refresh the channel of `device` twice as often, whatever its temperature.
fn double_refresh(device: &EcamDevice) -> Result<(), ()> {
    // SAFETY: the channel's own register, which only the BSP programs.
    let refresh = unsafe { device.register::<u32, Refresh::Register>(0x214) };
    let interval = refresh.read(Refresh::TREFI) / 2;
    if interval == 0 {
        return Err(());
    }
    let halved =
        Refresh::TREFI.val(interval) + Refresh::TREFIX9.val(refresh.read(Refresh::TREFIX9) / 2);
    refresh.modify(halved);
    refresh.matches_all(halved).then_some(()).ok_or(())
}
