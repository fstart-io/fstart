// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FCH of the Phoenix die (openSIL FCH "Tacoma"). Its ACPI MMIO, GPIO,
//! IOMUX, AOAC, LPC/SPI and SMBus register layer is the common one of
//! [`crate::fch`]. Unlike the Family 17h FCHs it has no PM index at
//! CD6/CD7: the ACPI MMIO decode (PMx04) is on from reset.
pub mod late;
pub mod pinmux;
pub mod reset;
pub mod usb;

/// GPIO bank 0: 81 pads among pins 0-157.
pub const GPIO_BANK: &crate::fch::gpio::Bank = &crate::fch::gpio::Bank {
    pins: 158,
    reserved: pinmux::RESERVED,
    gpio_function: pinmux::gpio_function,
    events: EVENTS,
};

/// The ACPI PM blocks as the FW16 vendor's FACP and coreboot's Phoenix have
/// them (PM 0x60-0x6A).
pub const ACPI_PORTS: crate::fch::acpimmio::AcpiPorts = crate::fch::acpimmio::AcpiPorts {
    event: 0x400,
    control: 0x404,
    timer: 0x408,
    gpe: 0x420,
};

/// MMIO bases of I2C0-I2C3, all masters.
pub const I2C: &[usize] = &[0xfedc_2000, 0xfedc_3000, 0xfedc_4000, 0xfedc_5000];

/// The GEVENTs of Phoenix: (pin, GEVENT). Pins 11, 29 and 32 replace the
/// Family 17h 21, 86 and 129.
pub const EVENTS: &[(u8, u8)] = &[
    (0, 21),
    (1, 19),
    (2, 8),
    (3, 2),
    (4, 4),
    (5, 7),
    (6, 10),
    (7, 11),
    (8, 23),
    (9, 22),
    (11, 5),
    (16, 12),
    (17, 13),
    (18, 14),
    (22, 3),
    (23, 16),
    (24, 15),
    (29, 9),
    (32, 17),
    (40, 20),
    (84, 18),
    (89, 0),
    (90, 1),
    (91, 6),
];

/// An FCH UART: its MMIO, AOAC device and (TX, RX) pads with their IOMUX
/// function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Uart {
    pub base: usize,
    pub aoac: u8,
    pub tx: (u8, u8),
    pub rx: (u8, u8),
}

/// UART0-4.
pub const UARTS: [Uart; 5] = [
    Uart {
        base: 0xfedc_9000,
        aoac: 11,
        tx: (143, 1),
        rx: (141, 1),
    },
    Uart {
        base: 0xfedc_a000,
        aoac: 12,
        tx: (140, 2),
        rx: (142, 2),
    },
    Uart {
        base: 0xfedc_e000,
        aoac: 16,
        tx: (138, 1),
        rx: (136, 1),
    },
    Uart {
        base: 0xfedc_f000,
        aoac: 26,
        tx: (135, 2),
        rx: (137, 2),
    },
    Uart {
        base: 0xfedd_1000,
        aoac: 20,
        tx: (156, 1),
        rx: (155, 1),
    },
];

/// AOAC devices.
pub mod aoac {
    pub const I2C0: u8 = 5;
    pub const I2C1: u8 = 6;
    pub const I2C2: u8 = 7;
    pub const I2C3: u8 = 8;
    pub const AMBA: u8 = 17;
    pub const ESPI: u8 = 27;
}
/// The devices powered before the console: the AMBA bus, the I2C masters
/// and eSPI.
pub const EARLY_AOAC: &[u8] = &[
    aoac::AMBA,
    aoac::I2C0,
    aoac::I2C1,
    aoac::I2C2,
    aoac::I2C3,
    aoac::ESPI,
];

/// The FCH's two PCIe slot resets, AGPIO26 (PCIE_RST0_L) and AGPIO27
/// (PCIE_RST1_L), as openSIL's `SilFchGpioSlotResetControl` releases them
/// after MPIO's PERST phase: `0xC40000`, driven high at drive strength 2
/// ([`crate::fch::songshan::release_perst`]).
pub const PCIE_RESETS: [crate::fch::songshan::Perst; 2] = [
    crate::fch::songshan::Perst {
        pin: crate::fch::gpio::Pin(26),
        drive_strength: 2,
    },
    crate::fch::songshan::Perst {
        pin: crate::fch::gpio::Pin(27),
        drive_strength: 2,
    },
];

/// Only AGPIO27 (`PCIE_RST1_L`), for boards holding AGPIO26 (`PCIE_RST0_L`) low.
pub const PCIE_RST1: [crate::fch::songshan::Perst; 1] = [PCIE_RESETS[1]];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uart_pads_are_pads() {
        for uart in UARTS {
            for (pin, function) in [uart.tx, uart.rx] {
                assert!(!GPIO_BANK.reserved.contains(&pin) && pin < GPIO_BANK.pins);
                // The UART function is never the GPIO one.
                assert_ne!((GPIO_BANK.gpio_function)(pin), Some(function));
            }
        }
    }
}
