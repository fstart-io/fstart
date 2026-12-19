// SPDX-License-Identifier: MIT OR Apache-2.0
//! Framework's EC: a ChromeEC derivative on eSPI. Its memory map is at
//! [`MEMMAP`], not at the Chromebooks' [`crate::MEMMAP`], with a second
//! block of Framework's own bytes above it ([`EXTENSION`]), and it has
//! host commands of its own, which the firmware sends at boot and at the
//! OS's ACPI-mode switch.
//!
//! A board states its policy only: which host events raise an SCI and
//! which wake ([`Events`]), and what it makes of the registers it reads.
#[cfg(feature = "acpi")]
pub mod acpi;

use crate::{Error, EventMasks, Host, Io, LegacyMask};
use core::ops::{Deref, DerefMut};
use fstart_core::services::Timer;
use tock_registers::{LocalRegisterCopy, register_bitfields};

/// The memory map's I/O port.
pub const MEMMAP: u16 = 0xE00;
/// Framework's own bytes of the memory map, the 256 after ChromeEC's.
pub const EXTENSION: u16 = MEMMAP + 0x100;

/// The I/O the EC answers, `(base, length)`: its memory map with
/// Framework's bytes, the ACPI EC's data and command ports, the host
/// command ports and the host command packet. A board forwards these to
/// the EC (its eSPI decodes) and keeps them out of what its chipset claims
/// in ACPI.
///
/// The memory map comes first, as Framework's firmware for the Laptop 16
/// orders its eSPI decodes: a board whose resume path restores the decodes
/// has to give them the slots that firmware does.
pub const IO: [(u16, u16); 5] = [
    (MEMMAP, 0x200),
    (0x62, 1),
    (0x66, 1),
    (crate::DATA, 8),
    (crate::PACKET, 0x100),
];

/// The registers below by their offset from [`EXTENSION`].
mod offset {
    pub const GPU_CONTROL: u16 = 0x50;
    pub const MODULE_TYPE: u16 = 0x57;
}

register_bitfields![u8,
    /// Extension +0x50, 8 bits: the expansion bay as the EC found it.
    pub GPU_CONTROL [
        /// A GPU module is fitted.
        GPU_PRESENT OFFSET(3) NUMBITS(1) [],
        /// The PCIe links the fitted module makes of the bay's eight lanes.
        /// The EC leaves it at `X8` for an empty bay.
        PCIE OFFSET(6) NUMBITS(2) [
            X8 = 0,
            X4 = 1,
            DualX4 = 2
        ]
    ],
    /// Extension +0x57, 8 bits: the module in the expansion bay, from the
    /// module's own descriptor.
    pub MODULE_TYPE [
        KIND OFFSET(0) NUMBITS(8) [
            /// Not read yet, or no module.
            Initializing = 0,
            FanOnly = 1,
            AmdGpu = 2,
            Ssd = 3,
            PcieAccessory = 4,
            /// It has a USB-C connector of its own.
            NvidiaGpu = 5
        ]
    ]
];

/// A POST diagnosis code for the EC's diagnostic LEDs.
const DIAGNOSIS: u16 = 0x3E0B;
/// The diagnosis code that says the firmware finished POST.
const POST_COMPLETE: u8 = 0xFF;

/// The mode the system runs the EC in, each a host command without
/// arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Mode {
    /// Before the OS's ACPI enable, and after its ACPI disable. The EC
    /// marks the SoC ready and applies the SoC's power limits only after
    /// it.
    NonAcpi = 0x3E07,
    /// The OS switched to ACPI mode. The EC enables its SCI 250 ms later
    /// and, on the Laptop 16, resets the input modules.
    Acpi = 0x3E10,
}

/// The board's host events ([`crate::HostEvent::mask`]) for the EC's
/// masks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Events {
    /// The events that raise the EC's SCI.
    pub sci: u32,
    /// The events that wake the system.
    pub wake: u32,
}

/// A Framework EC: the ChromeEC it derives from ([`crate::Ec`], which it
/// dereferences to), with Framework's host commands and registers.
pub struct Ec<I>(crate::Ec<I>);

impl<I> Deref for Ec<I> {
    type Target = crate::Ec<I>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<I> DerefMut for Ec<I> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<I: Io> Ec<I> {
    /// [`crate::Ec::discover`] through the memory map at [`MEMMAP`]. `io`
    /// must own the EC's decoded I/O ([`IO`]).
    pub fn discover(io: I) -> Result<Self, Error> {
        crate::Ec::discover_at(io, Host::Framework).map(Self)
    }

    /// Tell the EC the system runs in `mode`.
    pub fn set_mode(&mut self, mode: Mode, timer: &impl Timer) -> Result<(), Error> {
        self.command(mode as u16, 0, &[], &mut [], timer)
            .map(|_| ())
    }

    /// [`Self::set_mode`] from the SMI handler of the OS's ACPI-mode
    /// switch: never waits out an OS command in flight
    /// ([`crate::Ec::short_set_mask`]).
    ///
    /// An EC that has not answered within the command's 1 ms still owes
    /// its response. The handler's `Ec` does not outlive the SMI, so the
    /// response is taken here, for up to 10 ms more: left in the data
    /// port, it would keep the host command channel busy for the next
    /// command. A timeout does not say whether the response came in those
    /// 10 ms.
    pub fn short_set_mode(
        &mut self,
        mode: Mode,
        mut delay_us: impl FnMut(u32),
    ) -> Result<(), Error> {
        let result = self.short_write(mode as u16, &[], &mut delay_us);
        // Nothing to take unless the command was sent and went unanswered.
        let finished = self.finish_owned(delay_us);
        result.and(finished)
    }

    /// What the EC needs at boot, once its I/O decodes: that the system
    /// runs without ACPI, then the board's SCI and wake events.
    pub fn boot(&mut self, events: Events, timer: &impl Timer) -> Result<(), Error> {
        self.set_mode(Mode::NonAcpi, timer)?;
        let masks = EventMasks::detect(&mut self.0, timer)?;
        masks.set(&mut self.0, LegacyMask::Sci, events.sci, timer)?;
        masks.set(&mut self.0, LegacyMask::Wake, events.wake, timer)
    }

    /// Tell the EC the firmware finished POST, right before the payload.
    pub fn post_complete(&mut self, timer: &impl Timer) -> Result<(), Error> {
        self.command(DIAGNOSIS, 0, &[POST_COMPLETE], &mut [], timer)
            .map(|_| ())
    }

    /// The expansion bay as the EC found it. A read needs no host command,
    /// so it works when [`Self::boot`] failed.
    pub fn gpu_control(&mut self) -> LocalRegisterCopy<u8, GPU_CONTROL::Register> {
        LocalRegisterCopy::new(self.extension(offset::GPU_CONTROL))
    }

    /// The module in the expansion bay.
    pub fn module_type(&mut self) -> LocalRegisterCopy<u8, MODULE_TYPE::Register> {
        LocalRegisterCopy::new(self.extension(offset::MODULE_TYPE))
    }

    fn extension(&mut self, offset: u16) -> u8 {
        self.0.io.read8(EXTENSION + offset)
    }
}
