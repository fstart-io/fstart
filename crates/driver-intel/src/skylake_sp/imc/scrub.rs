// SPDX-License-Identifier: MIT OR Apache-2.0
//! Patrol scrubbing: the memory controllers read all of memory once a day and
//! correct single-bit errors before a second one joins them.
//!
//! Reference: Xeon Scalable datasheet volume 2 (614073), 3.1.18 to 3.1.20.

use super::Controller;
use crate::skylake_sp::pcu::Command;
use tock_registers::{
    interfaces::{ReadWriteable, Writeable},
    register_bitfields,
};

register_bitfields![u32,
    /// `scrubaddresshi`, offset 0x910 (32-bit). The datasheet leaves out both
    /// fields; the board's vendor firmware sets them like this.
    ScrubAddressHigh [
        /// Address ranges of the socket, less one.
        RANGES OFFSET(28) NUMBITS(3) [],
        /// Follow system addresses.
        SYSTEM OFFSET(31) NUMBITS(1) []
    ],
    /// `scrubctl`, offset 0x914 (32-bit).
    ScrubControl [
        INTERVAL OFFSET(0) NUMBITS(24) [],
        ENABLE OFFSET(31) NUMBITS(1) []
    ],
    /// Offset 0xa0 (32-bit) of the mesh's side of a controller, which no public
    /// document describes: how many requests the mesh may have open.
    MeshCredits [
        COUNT OFFSET(0) NUMBITS(8) [],
        KIND OFFSET(10) NUMBITS(4) [
            Requests = 1
        ],
        CHANNEL OFFSET(14) NUMBITS(2) [],
        /// The count takes effect when this goes from 0 to 1.
        LOAD OFFSET(18) NUMBITS(1) []
    ]
];

/// Requests a channel takes from the mesh, of 40. The vendor's firmware also
/// gives away one less with the scrubber on, which needs room for its own: with
/// 40, requests of the processors time out under load.
const REQUESTS: u32 = 39;

/// The pace for a pass a day, with `memory` (in units of 64 MiB) behind the
/// controller. The datasheet has the interval in clocks and no less than 1500,
/// but the vendor's firmware writes this scale to both the power control unit
/// and the register. Both controllers of a socket step through all its
/// addresses: with 32 GiB each (251) that is 12400 lines a second for 64 GiB.
/// Little memory is passed more often.
fn interval(memory: u32) -> Option<u8> {
    const SECONDS: u32 = 24 * 60 * 60;
    let interval = (SECONDS * 149).checked_div(memory * 100)?;
    Some(interval.clamp(1, 255) as u8)
}

/// How many address ranges a socket has.
#[derive(Clone, Copy)]
pub(super) struct Ranges(u32);

impl Ranges {
    /// `None` if the scrubber cannot follow `count`.
    pub(super) fn new(count: usize) -> Option<Self> {
        (1..=8u32)
            .find(|ranges| usize::try_from(*ranges) == Ok(count))
            .map(Self)
    }
}

/// Start scrubbing on `controller`, whose socket has `ranges`. Memory works
/// without.
pub(super) fn start(controller: &Controller<'_>, ranges: Option<Ranges>) {
    let scrubs = ranges
        .zip(interval(controller.memory.size))
        .is_some_and(|(ranges, interval)| run(controller, ranges, interval));
    if !scrubs {
        fstart_log::warn!(
            "socket {} memory controller {}: memory is not scrubbed",
            controller.unit.socket,
            controller.index()
        );
    }
}

/// Start the scrubber, and return whether the power control unit paces it.
fn run(controller: &Controller<'_>, Ranges(ranges): Ranges, interval: u8) -> bool {
    let device = controller.device();
    // SAFETY: the socket's memory controller, which only the BSP programs.
    let (address, control) = unsafe {
        (
            device.register::<u32, ScrubAddressHigh::Register>(0x910),
            device.register::<u32, ScrubControl::Register>(0x914),
        )
    };
    // Neither may change while it runs.
    control.set(0);
    address.modify(ScrubAddressHigh::RANGES.val(ranges - 1) + ScrubAddressHigh::SYSTEM::SET);
    let pace = u32::from(interval) << 8 | u32::from(controller.index());
    if (controller.unit.mailbox(Command::ScrubInterval, pace)).is_err() {
        return false;
    }
    control.write(ScrubControl::INTERVAL.val(interval.into()) + ScrubControl::ENABLE::SET);
    true
}

/// Let the mesh have only [`REQUESTS`] open on each populated channel.
pub(super) fn leave_room(controller: &Controller<'_>) {
    let mesh = controller.mesh();
    // SAFETY: the mesh's side of a memory controller, which only the BSP
    // programs.
    let credits = unsafe { mesh.register::<u32, MeshCredits::Register>(0xa0) };
    for (channel, _) in controller.memory.populated() {
        credits.modify(
            MeshCredits::COUNT.val(REQUESTS)
                + MeshCredits::KIND::Requests
                + MeshCredits::CHANNEL.val(channel.into())
                + MeshCredits::LOAD::CLEAR,
        );
        credits.modify(MeshCredits::LOAD::SET);
        credits.modify(MeshCredits::LOAD::CLEAR);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_vendor() {
        // What the vendor firmware of a Tioga Pass sets for 32 GiB.
        assert_eq!(interval(32 * 16), Some(0xfb));
        assert_eq!(interval(16), Some(255));
        // Six modules of 128 GiB.
        assert_eq!(interval(768 * 16), Some(10));
        assert_eq!(interval(0), None);
    }
}
