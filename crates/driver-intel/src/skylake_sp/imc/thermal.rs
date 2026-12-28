// SPDX-License-Identifier: MIT OR Apache-2.0
//! The modules' temperatures and power. The power control unit reads the
//! sensors on the modules and the regulators that feed them, and hands the
//! temperatures to the controllers, which refresh hot modules twice as often
//! and slow them down before they overheat. As the FSP leaves it, the
//! controllers get a constant 85 degrees instead.
//!
//! Reference: Xeon Scalable datasheet volume 2 (614073), 3.3.

use super::Controller;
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

/// Memory controllers of a socket.
const CONTROLLERS: u8 = 2;
/// Temperature control as a whole; the vendor's firmware always sends both bits.
const CONTROL: u32 = 0b11;
/// What the controllers start with.
const INITIAL: u32 = 85;
/// How long to wait for a reading.
const READING_US: u32 = 5_000_000;

/// Set the limits of the memory of `unit`'s socket, describe it to the unit, and
/// turn on temperature control and the power meter. Without control the
/// controllers keep the 85 degrees they start with, and refresh as if hot.
pub(super) fn start<'a, I: Iterator<Item = Controller<'a>>>(
    unit: &Pcu,
    controllers: impl Fn() -> Result<I, Error>,
) -> Result<(), Error> {
    // What stays 0 has no sensors to check later.
    let forget_sensors = || {
        for controller in 0..CONTROLLERS {
            sensors(unit, controller).modify(Sensors::PRESENT.val(0));
        }
    };
    forget_sensors();
    let present = controllers()?.fold(0, |mask, controller| mask | 1 << controller.index());
    if present == 0 {
        return Ok(());
    }
    for controller in controllers()? {
        for (channel, slots) in controller.memory.populated() {
            limit(
                super::thermal_function(controller.bus, controller.index(), channel),
                slots,
            );
        }
    }
    // The unit takes the modules only once it knows their regulators.
    let control = regulators(unit, controllers()?)
        .and_then(|()| controllers()?.try_for_each(|controller| describe(&controller)))
        .and_then(|()| {
            enable(
                unit,
                Command::EnableDramThermal,
                Command::DramThermalStatus,
                CONTROL,
            )
        });
    if control.is_err() {
        fstart_log::error!("socket {}: no memory temperature control", unit.socket);
        forget_sensors();
        return Ok(());
    }
    let meter = enable(
        unit,
        Command::EnableDramPower,
        Command::DramPowerStatus,
        present,
    );
    if meter.is_err() {
        fstart_log::warn!("socket {}: no memory power meter", unit.socket);
    }
    Ok(())
}

/// Turn on the parts in the mask `parts` of `what`, and see that they are.
fn enable(unit: &Pcu, what: Command, status: Command, parts: u32) -> Result<(), Error> {
    unit.mailbox(what, parts)?;
    if unit.mailbox(status, 0)? & parts != parts {
        return Err(Error::PowerControl);
    }
    Ok(())
}

/// Tell the unit which regulator feeds each controller's modules, by its
/// address on the processor's power bus.
fn regulators<'a>(
    unit: &Pcu,
    mut controllers: impl Iterator<Item = Controller<'a>>,
) -> Result<(), Error> {
    const FIRST: u32 = 0x10;
    const SECOND: u32 = 0x12;
    // One bit for each that answers.
    let regulators = match unit.mailbox(Command::DramRegulators, 0)? & 0xf {
        0b01 => [FIRST, FIRST],
        0b10 => [SECOND, SECOND],
        0b11 => [FIRST, SECOND],
        _ => return Err(Error::PowerControl),
    };
    controllers.try_for_each(|controller| {
        let index = controller.index();
        let regulator = regulators[usize::from(index)];
        unit.mailbox(Command::DramRegulator, regulator << 8 | u32::from(index))
            .map(drop)
    })
}

/// Tell the unit which modules `controller` has, and have it read their sensors.
fn describe(controller: &Controller<'_>) -> Result<(), Error> {
    let (unit, index) = (controller.unit, controller.index());
    let mut present = 0;
    for (channel, slots) in controller.memory.populated() {
        let mask = (0u32..)
            .zip(slots)
            .fold(0, |mask, (slot, there)| mask | u32::from(there) << slot);
        present |= mask << (2 * channel);
        unit.mailbox(
            Command::DramChannel,
            mask << 16 | u32::from(channel) << 8 | u32::from(index),
        )?;
    }
    let sensors = sensors(unit, index);
    sensors.modify(Sensors::PRESENT.val(present));
    if sensors.read(Sensors::PRESENT) != present {
        return Err(Error::PowerControl);
    }
    bus(unit, index).modify(SensorBus::MODE::Sensors + SensorBus::POLL::SET);
    Ok(())
}

fn sensors(unit: &Pcu, controller: u8) -> MmioRegister<u32, Sensors::Register> {
    unit.register(5, 0x94 + 4 * u16::from(controller))
}

fn bus(unit: &Pcu, controller: u8) -> MmioRegister<u32, SensorBus::Register> {
    unit.register(5, 0x9c + 4 * u16::from(controller))
}

/// Set what the channel of `device` does as the modules in `slots` get hot.
fn limit(device: EcamDevice, slots: [bool; 2]) {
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
        for (slot, _) in (0u16..).zip(slots).filter(|(_, there)| *there) {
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

/// Wait for the temperature of every module `unit` has a sensor for. `device` is
/// the function of a controller's channel. This finds sensors that never
/// worked, not one that fails later, and misses a dead sensor on a boot whose
/// first readings arrive late.
pub(super) fn check(unit: &Pcu, device: impl Fn(u8, u8) -> EcamDevice) {
    let present: [u32; CONTROLLERS as usize] =
        core::array::from_fn(|controller| sensors(unit, controller as u8).read(Sensors::PRESENT));
    let celsius = |controller: u8, sensor: u8| {
        let device = device(controller, sensor / 2);
        // SAFETY: a read of the channel's own registers.
        unsafe { device.register::<u32, Status::Register>(0x150 + 4 * u16::from(sensor % 2)) }
            .read(Status::CELSIUS)
    };
    // From a dead sensor, or an absent function.
    let silent = |reading: u32| matches!(reading, 0 | 0xff);
    let modules = |controller: u8| {
        let mask = present[usize::from(controller)];
        (0..6u8).filter(move |sensor| mask >> sensor & 1 != 0)
    };
    let read = |controller: u8| {
        modules(controller).all(|sensor| {
            let reading = celsius(controller, sensor);
            reading != INITIAL && !silent(reading)
        })
    };
    if wait_us(READING_US, || (0..CONTROLLERS).all(read)) {
        return;
    }
    for controller in 0..CONTROLLERS {
        // After a warm reset the unit can take half a minute (seen on a Tioga
        // Pass). Until then the controller has a temperature above its low
        // limit, and refreshes as if hot by itself.
        if modules(controller).any(|sensor| celsius(controller, sensor) == INITIAL) {
            fstart_log::info!(
                "socket {} memory controller {}: temperatures are not read yet",
                unit.socket,
                controller
            );
        }
        for channel in 0..3 {
            let Some(sensor) = modules(controller)
                .find(|sensor| sensor / 2 == channel && silent(celsius(controller, *sensor)))
            else {
                continue;
            };
            match double_refresh(&device(controller, channel)) {
                Ok(()) => fstart_log::warn!(
                    "socket {} memory controller {} channel {} slot {}: no valid temperature, refreshed as if hot",
                    unit.socket,
                    controller,
                    channel,
                    sensor % 2
                ),
                Err(()) => fstart_log::error!(
                    "socket {} memory controller {} channel {} slot {}: no valid temperature, failed to double refresh",
                    unit.socket,
                    controller,
                    channel,
                    sensor % 2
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
