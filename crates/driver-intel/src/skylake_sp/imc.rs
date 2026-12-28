// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the FSP leaves off at the memory controllers: patrol scrubbing, the
//! modules' temperature control and their power meter.
//!
//! Reference: Xeon Scalable datasheet volume 2 (614073), chapter 3. The power
//! control unit's part in it is not public; the board's vendor firmware does
//! it like this.

mod scrub;
mod thermal;

use super::{hob, pcu, uds};
use crate::xeon_sp::{Error, IioStack, SYSTEM_MEMORY_MAP};
use fstart_fsp::hob::HobList;
use fstart_pci::ecam::EcamDevice;

/// The controllers are on the first bus of a socket's third stack.
const STACK: u8 = 2;

/// A controller with memory behind it.
struct Controller<'a> {
    unit: &'a pcu::Pcu,
    bus: u8,
    memory: hob::ControllerMemory,
}

impl Controller<'_> {
    /// Its number in the socket.
    fn index(&self) -> u8 {
        self.memory.controller
    }

    /// The function of the controller itself. The datasheet lists its scrub
    /// registers under function 1 as well as 0; they are in 0.
    fn device(&self) -> EcamDevice {
        EcamDevice::new(self.bus, 10 + 2 * self.index(), 0)
    }

    /// The mesh's side of it.
    fn mesh(&self) -> EcamDevice {
        EcamDevice::new(self.bus, 8 + self.index(), 0)
    }
}

/// Start what the FSP left off, right after it returns. This still runs from
/// the cache, and FSP-M is done with memory: a good time to change the mesh's
/// credits, which must not happen under open requests.
pub(super) fn start(hobs: &HobList<'_>) -> Result<(), Error> {
    let stacks = hobs
        .extension(uds::UNIVERSAL_DATA)
        .and_then(uds::stacks)
        .ok_or(Error::Topology)?;
    let map = hobs
        .extension(SYSTEM_MEMORY_MAP)
        .ok_or(Error::NoMemoryMap)?;
    let ranges = hob::parse(map).ok_or(Error::NoMemoryMap)?.ranges;
    let memory = hob::controllers(map).ok_or(Error::NoMemoryMap)?;
    let scrubbed = |unit: &pcu::Pcu| {
        let count = ranges.iter().filter(|range| range.socket == unit.socket);
        scrub::Ranges::new(count.count())
    };
    // Every controller, before the first scrubber adds its own requests.
    for unit in pcu::units(&stacks).filter(|unit| scrubbed(unit).is_some()) {
        controllers(&stacks, &unit, &memory)?.for_each(|controller| scrub::leave_room(&controller));
    }
    for unit in pcu::units(&stacks) {
        for controller in controllers(&stacks, &unit, &memory)? {
            scrub::start(&controller, scrubbed(&unit));
        }
        thermal::start(&unit, || controllers(&stacks, &unit, &memory))?;
    }
    Ok(())
}

/// The controllers of `unit`'s socket that have memory.
fn controllers<'a>(
    stacks: &[IioStack],
    unit: &'a pcu::Pcu,
    memory: &'a [hob::ControllerMemory],
) -> Result<impl Iterator<Item = Controller<'a>>, Error> {
    let bus = memory_bus(stacks, unit).ok_or(Error::Topology)?;
    Ok((memory.iter())
        .filter(|memory| memory.socket == unit.socket && memory.size != 0)
        .map(move |memory| Controller {
            unit,
            bus,
            memory: *memory,
        }))
}

fn memory_bus(stacks: &[IioStack], unit: &pcu::Pcu) -> Option<u8> {
    (stacks.iter())
        .find(|stack| stack.socket == unit.socket && stack.index == STACK)
        .map(|stack| stack.first_bus)
}

/// Check that every module reports its temperature. The units only pass them on
/// once initialization is complete. A controller with a module that does not
/// refreshes at the hot rate.
pub(super) fn check_sensors(stacks: &[IioStack]) {
    for unit in pcu::units(stacks) {
        if let Some(bus) = memory_bus(stacks, &unit) {
            thermal::check(&unit, |controller, channel| {
                thermal_function(bus, controller, channel)
            });
        }
    }
}

/// The function with the temperatures of `channel`'s modules.
fn thermal_function(bus: u8, controller: u8, channel: u8) -> EcamDevice {
    let (device, function) = [(0, 2), (0, 6), (1, 2)][usize::from(channel)];
    EcamDevice::new(bus, 10 + 2 * controller + device, function)
}
