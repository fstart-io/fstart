// SPDX-License-Identifier: MIT OR Apache-2.0
//! Taishan FCH (Zeppelin, FchTaishanPei/Dxe and FchMultiFchPei/Dxe).
mod init;
pub mod multi;
pub mod sata;
pub mod usb;

pub use init::{env_init, late_init, pre_init, reset_init};
pub use multi::{acpimmio_base, xgbe_init};

pub const GPIO_BANK: &crate::fch::gpio::Bank = &crate::fch::gpio::Bank {
    pins: 153,
    reserved: &[],
    gpio_function: |_| None,
    events: crate::fch::gpio::FAMILY17H_EVENTS,
};

/// MMIO bases of the I2C controllers, numbered like the vendor
/// AmdI2CMasterPei instances.
pub const I2C: &[usize] = &[
    0xfedc_2000,
    0xfedc_3000,
    0xfedc_4000,
    0xfedc_5000,
    0xfedc_6000,
    0xfedc_b000,
];

/// The ACPI I/O blocks the FCH decodes (the vendor's PM base 0x800).
pub mod acpi_io {
    pub const BASE: u16 = 0x800;
    pub const PM1_EVT: u16 = BASE;
    pub const PM1_CNT: u16 = BASE + 0x04;
    pub const PM_TMR: u16 = BASE + 0x08;
    pub const CSTATE_CONTROL: u16 = BASE + 0x10;
    pub const GPE0: u16 = BASE + 0x20;
}

pub const ACPI_PORTS: crate::fch::acpimmio::AcpiPorts = crate::fch::acpimmio::AcpiPorts {
    event: acpi_io::PM1_EVT,
    control: acpi_io::PM1_CNT,
    timer: acpi_io::PM_TMR,
    gpe: acpi_io::GPE0,
};

/// Board choices for the FCH devices of a die. Die 0's xHCI is always set
/// up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Devices {
    pub xhci: bool,
    pub sata: bool,
}

tock_registers::register_bitfields![u32,
    /// NBIF function strap: [15:0] device ID, bit 28 enable.
    pub NbifStrap [
        DEVICE_ID OFFSET(0) NUMBITS(16) [],
        ENABLE OFFSET(28) NUMBITS(1) []
    ]
];

#[cfg(test)]
mod tests;
