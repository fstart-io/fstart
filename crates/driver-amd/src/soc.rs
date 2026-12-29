// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{fch::gpio::Bank, smu::Mailbox};

pub trait Soc: 'static {
    const MAX_DIES: usize;
    const SMU: Mailbox;
    const GPIO_BANK: &'static Bank;
    /// MMIO bases of the FCH I2C controllers, numbered like the vendor
    /// AmdI2CMasterPei instances ([`crate::fch::i2c`]).
    const I2C: &'static [usize];
    /// Fabric ID of the IOMS (the PCIe root complex) of `die`.
    fn ioms_fabric_id(die: u8) -> u8;
}
