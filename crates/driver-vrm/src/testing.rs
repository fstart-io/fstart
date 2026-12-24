// SPDX-License-Identifier: MIT OR Apache-2.0
//! A chip that is nothing but its registers.
use fstart_core::services::{ServiceError, smbus::SmBus};
use std::{collections::BTreeMap, vec::Vec};

pub struct Chip {
    address: u8,
    pub registers: BTreeMap<u8, u8>,
    pub writes: Vec<(u8, u8)>,
    /// The write that isn't acknowledged: register, value, and how many of
    /// the same are before it.
    pub stops_at: Option<(u8, u8, usize)>,
}

impl Chip {
    pub fn new(address: u8, registers: &[(u8, u8)]) -> Self {
        Self {
            address,
            registers: registers.iter().copied().collect(),
            writes: Vec::new(),
            stops_at: None,
        }
    }
}

impl SmBus for Chip {
    fn read_byte(&mut self, address: u8, register: u8) -> Result<u8, ServiceError> {
        if address != self.address {
            return Err(ServiceError::NoDevice);
        }
        let value = self.registers.get(&register);
        value.copied().ok_or(ServiceError::IoError)
    }

    fn write_byte(&mut self, address: u8, register: u8, value: u8) -> Result<(), ServiceError> {
        if address != self.address {
            return Err(ServiceError::NoDevice);
        }
        let before = self.writes.iter().filter(|&&w| w == (register, value));
        if self.stops_at == Some((register, value, before.count())) {
            return Err(ServiceError::NoDevice);
        }
        self.writes.push((register, value));
        self.registers.insert(register, value);
        Ok(())
    }
}
