// SPDX-License-Identifier: MIT OR Apache-2.0
//! Voltage regulator controllers and voltage adjustment DACs on the SMBus.
#![cfg_attr(not(test), no_std)]

pub mod nct3933;
pub mod rt8894;

use fstart_core::services::ServiceError;

/// The result of a transfer with a chip that has answered before: no answer
/// now is a failure of the bus, not an absent chip.
fn present<T>(result: Result<T, ServiceError>) -> Result<T, ServiceError> {
    result.map_err(|error| match error {
        ServiceError::NoDevice => ServiceError::IoError,
        error => error,
    })
}

#[cfg(test)]
mod testing;
