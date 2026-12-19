// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FCH of the Phoenix die, Tacoma. Its ACPI MMIO, GPIO,
//! IOMUX, AOAC, LPC/SPI and SMBus register layer is the common one of
//! [`crate::fch`]. Unlike the Family 17h FCHs it has no PM index at
//! CD6/CD7: the ACPI MMIO decode (PMx04) is on from reset.
pub mod late;
pub mod pinmux;
pub mod reset;
pub mod usb;

use crate::fch::acpimmio::{self, AoacDevice};
use crate::fch::gpio::{Perst, Pin};
use crate::window::Window;
use embedded_hal::delay::DelayNs;

/// GPIO bank 0: 81 pads among pins 0-157.
pub const GPIO_BANK: &crate::fch::gpio::Bank = &crate::fch::gpio::Bank {
    pins: 158,
    reserved: pinmux::RESERVED,
    gpio_function: pinmux::gpio_function,
    events: EVENTS,
};

/// MMIO bases of I2C0-I2C3, all masters.
pub const I2C: &[usize] = &[0xfedc_2000, 0xfedc_3000, 0xfedc_4000, 0xfedc_5000];

/// The GEVENTs of Phoenix: (pin, GEVENT). Pins 11, 29 and 32 replace the
/// Family 17h 21, 86 and 129.
const EVENTS: &[(u8, u8)] = &[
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
    pub aoac: AoacDevice,
    pub tx: (u8, u8),
    pub rx: (u8, u8),
}

/// UART0-4.
pub const UARTS: [Uart; 5] = [
    Uart {
        base: 0xfedc_9000,
        aoac: AoacDevice(11),
        tx: (143, 1),
        rx: (141, 1),
    },
    Uart {
        base: 0xfedc_a000,
        aoac: AoacDevice(12),
        tx: (140, 2),
        rx: (142, 2),
    },
    Uart {
        base: 0xfedc_e000,
        aoac: AoacDevice(16),
        tx: (138, 1),
        rx: (136, 1),
    },
    Uart {
        base: 0xfedc_f000,
        aoac: AoacDevice(26),
        tx: (135, 2),
        rx: (137, 2),
    },
    Uart {
        base: 0xfedd_1000,
        aoac: AoacDevice(20),
        tx: (156, 1),
        rx: (155, 1),
    },
];

/// Each UART pad is a pad of the bank, and its UART function is not the
/// one that makes the pad a GPIO.
const _: () = {
    let mut uart = 0;
    while uart < UARTS.len() {
        let pads = [UARTS[uart].tx, UARTS[uart].rx];
        let mut pad = 0;
        while pad < pads.len() {
            let (pin, function) = pads[pad];
            assert!(matches!(pinmux::gpio_function(pin), Some(gpio) if gpio != function));
            pad += 1;
        }
        uart += 1;
    }
};

/// AOAC devices.
pub mod aoac {
    use crate::fch::{acpimmio::AoacDevice, smbus};

    /// I2C0-3, which have the numbers of the Family 17h FCHs' controllers.
    pub const I2C: [AoacDevice; 4] = [i2c(0), i2c(1), i2c(2), i2c(3)];
    /// I3C0-3, each on the pads of the I2C controller with its number.
    pub const I3C: [AoacDevice; 4] = [
        AoacDevice(21),
        AoacDevice(13),
        AoacDevice(14),
        AoacDevice(15),
    ];
    pub const AMBA: AoacDevice = AoacDevice(17);

    const fn i2c(n: usize) -> AoacDevice {
        AoacDevice(smbus::I2C[n].0)
    }
}

/// Whether `device` is one this FCH powers on: a UART, an I2C or I3C
/// controller of the four shared pad pairs, the AMBA bus or eSPI.
fn powers(device: AoacDevice) -> bool {
    device == aoac::AMBA
        || device == AoacDevice::ESPI
        || aoac::I2C.contains(&device)
        || aoac::I3C.contains(&device)
        || UARTS.iter().any(|uart| uart.aoac == device)
}

/// Power AOAC devices on, as [`acpimmio::power_devices`] does, of the ones
/// this FCH's setup knows ([`powers`]): further I2C controllers, the I3C
/// controllers and UART4 beside those of the Family 17h FCHs.
pub fn power_devices<const N: usize>(
    acpi: &impl Window,
    devices: [AoacDevice; N],
    polls: u32,
    delay: &mut impl DelayNs,
) -> Result<(), acpimmio::Error> {
    if !devices.into_iter().all(powers) {
        return Err(acpimmio::Error::InvalidDevice);
    }
    acpimmio::power_valid(acpi, &devices.map(|device| device.0), polls, delay)
}

/// The FCH's two PCIe slot resets, AGPIO26 (PCIE_RST0_L) and AGPIO27
/// (PCIE_RST1_L), as they are released after MPIO's PERST phase:
/// `0xC40000`, driven high at drive strength 2
/// ([`crate::fch::gpio::release_perst`]).
pub const PCIE_RESETS: [Perst; 2] = [
    Perst {
        pin: Pin(26),
        drive_strength: 2,
    },
    Perst {
        pin: Pin(27),
        drive_strength: 2,
    },
];
