// SPDX-License-Identifier: MIT OR Apache-2.0
//! The units of a socket that the firmware programs, bound to the stack and
//! function each one is on.
//!
//! Reference: Xeon Scalable datasheet volume 2 (614073), 1.1.

use super::{
    decoder::AddressDecoder,
    imc::{Controller, ControllerId},
    pcu::Pcu,
    ubox,
};
use crate::xeon_sp::{Error, IioStack, SocketId};
use fstart_pci::ecam::EcamDevice;

#[derive(Debug)]
pub struct Uncore {
    pub(super) ubox: EcamDevice,
    pub(super) decoder: AddressDecoder,
    pub(super) pcu: Pcu,
    pub(super) memory: [Controller; 2],
}

impl Uncore {
    /// The units of `socket`, which has `stacks`; an error if one of the stacks
    /// they are on is missing.
    pub(super) fn locate(socket: SocketId, stacks: &[IioStack]) -> Result<Self, Error> {
        let stack = |index| {
            (stacks.iter())
                .find(|stack| stack.index == index)
                .ok_or(Error::Topology)
        };
        let (first, mesh, memory) = (stack(0)?, stack(1)?, stack(2)?);
        let (device, function) = ubox::FUNCTION;
        Ok(Self {
            ubox: first.function(device, function),
            decoder: AddressDecoder {
                socket,
                device: mesh.function(29, 0),
            },
            pcu: Pcu {
                socket,
                device: mesh.function(30, 0),
            },
            memory: [
                Controller {
                    id: ControllerId::First,
                    // The datasheet lists its scrub registers under function 1
                    // as well as 0; they are in 0.
                    device: memory.function(10, 0),
                    mesh: memory.function(8, 0),
                    channels: [(10, 2), (10, 6), (11, 2)].map(|(d, f)| memory.function(d, f)),
                },
                Controller {
                    id: ControllerId::Second,
                    device: memory.function(12, 0),
                    mesh: memory.function(9, 0),
                    channels: [(12, 2), (12, 6), (13, 2)].map(|(d, f)| memory.function(d, f)),
                },
            ],
        })
    }
}
