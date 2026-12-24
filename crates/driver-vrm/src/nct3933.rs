// SPDX-License-Identifier: MIT OR Apache-2.0
//! Nuvoton NCT3933: three current DACs, each on the feedback of a voltage
//! regulator. Code 0 leaves the regulator at its own voltage.
//!
//! Registers from MSI's NCT3933PEI c09757a3-5fcd-411f-84be-27b300b8d119
//! (table 0x09eeca78, write 0x09eec936).
use crate::present;
use fstart_core::services::{ServiceError, smbus::SmBus};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Output {
    Out1 = 1,
    Out2 = 2,
    Out3 = 3,
}

/// Put `output` of the chip at `address` back to code 0. A DAC that is
/// there already isn't written.
pub fn clear(bus: &mut dyn SmBus, address: u8, output: Output) -> Result<(), ServiceError> {
    let register = output as u8;
    let code = bus.read_byte(address, register)?;
    if code == 0 {
        return Ok(());
    }
    fstart_log::info!(
        "nct3933 {:#x}: output {} {:#x} -> 0",
        address,
        register,
        code
    );
    present(bus.write_byte(address, register, 0))?;
    match present(bus.read_byte(address, register))? {
        0 => Ok(()),
        _ => Err(ServiceError::HardwareError),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Chip;

    #[test]
    fn only_an_adjusted_output_is_written() {
        let mut chip = Chip::new(0x13, &[(1, 0), (3, 0x85)]);
        clear(&mut chip, 0x13, Output::Out1).unwrap();
        assert!(chip.writes.is_empty());
        clear(&mut chip, 0x13, Output::Out3).unwrap();
        assert_eq!(chip.writes, [(3, 0)]);
        assert_eq!(
            clear(&mut chip, 0x15, Output::Out1),
            Err(ServiceError::NoDevice)
        );
    }
}
