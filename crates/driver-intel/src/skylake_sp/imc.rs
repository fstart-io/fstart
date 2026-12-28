// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the FSP leaves off at the memory controllers: patrol scrubbing, the
//! modules' temperature control and their power meter.
//!
//! Reference: Xeon Scalable datasheet volume 2 (614073), chapter 3. The power
//! control unit's part in it is not public; the board's vendor firmware does
//! it like this.

mod scrub;
mod thermal;

use super::{SOCKETS, Topology, hob, pcu::Pcu};
use crate::xeon_sp::{Error, MemoryRange};
use fstart_pci::ecam::EcamDevice;

/// Which of a socket's memory controllers, as the power control unit counts
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum ControllerId {
    First = 0,
    Second = 1,
}

/// A memory controller, whether or not it has memory.
#[derive(Debug)]
pub(super) struct Controller {
    pub(super) id: ControllerId,
    pub(super) device: EcamDevice,
    /// The mesh's side of it.
    pub(super) mesh: EcamDevice,
    /// The functions with the temperatures of each channel's modules.
    pub(super) channels: [EcamDevice; 3],
}

/// A channel with modules.
struct Channel<'a> {
    index: u8,
    device: &'a EcamDevice,
    slots: hob::Slots,
}

/// A controller with the modules behind it.
struct Populated<'a> {
    controller: &'a Controller,
    modules: hob::Modules,
}

impl Populated<'_> {
    fn channels(&self) -> impl Iterator<Item = Channel<'_>> {
        (0..)
            .zip(&self.controller.channels)
            .zip(self.modules.channels)
            .map(|((index, device), slots)| Channel {
                index,
                device,
                slots,
            })
            .filter(|channel| channel.slots.contains(&true))
    }
}

/// The memory of a socket.
struct SocketMemory<'a> {
    pcu: &'a Pcu,
    controllers: heapless::Vec<Populated<'a>, 2>,
    /// `None` if the scrubber cannot follow them.
    ranges: Option<scrub::Ranges>,
}

/// Start what the FSP left off, right after it returns. This still runs from
/// the cache, and FSP-M is done with memory: a good time to change the mesh's
/// credits, which must not happen under open requests.
pub(super) fn start(topology: &Topology, map: &[u8], ranges: &[MemoryRange]) -> Result<(), Error> {
    let sockets: heapless::Vec<SocketMemory, SOCKETS> = (topology.boot_last())
        .map(|socket| {
            let own = ranges.iter().filter(|range| range.socket == socket.id);
            Ok(SocketMemory {
                pcu: &socket.uncore.pcu,
                controllers: (socket.uncore.memory.iter())
                    .zip(hob::modules(map, socket.id)?)
                    .filter_map(|(controller, modules)| {
                        modules.map(|modules| Populated {
                            controller,
                            modules,
                        })
                    })
                    .collect(),
                ranges: scrub::Ranges::new(own.count()),
            })
        })
        .collect::<Result<_, Error>>()?;
    // Every controller, before the first scrubber adds its own requests.
    (sockets.iter())
        .filter(|socket| socket.ranges.is_some())
        .flat_map(|socket| &socket.controllers)
        .for_each(scrub::leave_room);
    for SocketMemory {
        pcu,
        controllers,
        ranges,
    } in &sockets
    {
        for controller in controllers {
            scrub::start(pcu, controller, *ranges);
        }
        thermal::start(pcu, controllers);
    }
    Ok(())
}

/// Check that every module reports its temperature. The units only pass them on
/// once initialization is complete. A controller with a module that does not
/// refreshes at the hot rate.
pub(super) fn check_sensors(topology: &Topology) {
    for socket in topology.boot_last() {
        thermal::check(&socket.uncore.pcu, &socket.uncore.memory);
    }
}
