// SPDX-License-Identifier: MIT OR Apache-2.0
//! Resets that are a step of the chipset's setup: to leave a stale state, to
//! latch straps, or because the management engine asks for one.
//!
//! A driver prepares such a reset and returns it. The platform executes it,
//! after it noted that the boot goes on. A driver never resets for these on
//! its own, and a failure is not one of them.

use fstart_core::{mmio::MmioWindow, services::ServiceError};

/// A prepared reset. Nothing but [`Self::execute`] may touch the chipset now.
#[derive(Debug, PartialEq, Eq)]
#[must_use = "the chipset waits for this reset"]
pub struct Restart(Trigger);

#[derive(Debug, PartialEq, Eq)]
enum Trigger {
    /// CF9 hard reset.
    System,
    /// CF9 reset through S5.
    PowerCycle,
    /// The register at `offset`, whose `bits` start the reset.
    Register {
        window: MmioWindow,
        offset: u32,
        bits: u32,
    },
}

impl Restart {
    pub const fn system() -> Self {
        Self(Trigger::System)
    }

    pub const fn power_cycle() -> Self {
        Self(Trigger::PowerCycle)
    }

    pub(crate) const fn register(window: MmioWindow, offset: u32, bits: u32) -> Self {
        Self(Trigger::Register {
            window,
            offset,
            bits,
        })
    }

    pub fn execute(self) -> ! {
        fstart_log::flush();
        match self.0 {
            Trigger::System => fstart_arch::x86::boot::system_reset(true),
            Trigger::PowerCycle => fstart_arch::x86::boot::full_reset(),
            Trigger::Register {
                window,
                offset,
                bits,
            } => {
                window.setbits32(offset, bits);
                fstart_arch::x86::boot::halt()
            }
        }
    }
}

/// Why a step of the setup did not complete.
#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    Failed(ServiceError),
    Restart(Restart),
}

impl From<ServiceError> for Stop {
    fn from(error: ServiceError) -> Self {
        Self::Failed(error)
    }
}

impl From<Restart> for Stop {
    fn from(restart: Restart) -> Self {
        Self::Restart(restart)
    }
}

/// How a memory bring-up from SPDs ([`crate::SpdTraining`]) ended.
#[must_use]
pub enum Training {
    /// Memory works. The size of the captured training, if there is one.
    Done(Option<usize>),
    Restart(Restart),
}

impl Training {
    /// Keep the restart out of the errors, for
    /// [`MemoryInit`](fstart_core::services::MemoryInit).
    pub(crate) fn from_result(result: Result<Option<usize>, Stop>) -> Result<Self, ServiceError> {
        match result {
            Ok(captured) => Ok(Self::Done(captured)),
            Err(Stop::Restart(restart)) => Ok(Self::Restart(restart)),
            Err(Stop::Failed(error)) => Err(error),
        }
    }
}

impl From<Training> for Result<Option<usize>, Stop> {
    fn from(training: Training) -> Self {
        match training {
            Training::Done(captured) => Ok(captured),
            Training::Restart(restart) => Err(restart.into()),
        }
    }
}
