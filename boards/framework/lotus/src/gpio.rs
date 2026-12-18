// SPDX-License-Identifier: MIT OR Apache-2.0
//! The GPIO table of the vendor firmware: BIOS 4.05 AmdCpmOemInitPeim's
//! effective $A10 (Framework's copy over the AMD reference table), raw CPM
//! settings. The $A02 interrupt and wake bits come with the SCI setup.
use fstart_driver_amd::fch::gpio::{Pad, Pin, Pull};

pub const SSD_RESET: Pin = Pin(78);

pub static GPIOS: [Pad; 80] = [
    Pad::from_cpm(Pin(0), 0x08a8),    // PWR_BTN_L
    Pad::from_cpm(Pin(1), 0x08a8),    // SYS_RESET_L
    Pad::from_cpm(Pin(2), 0x0888),    // WAKE_L
    Pad::from_cpm(Pin(3), 0x0888),    // GPIOxx
    Pad::from_cpm(Pin(4), 0x08c2),    // GPIOxx
    Pad::from_cpm(Pin(5), 0x08a8),    // GPIOxx
    Pad::from_cpm(Pin(6), 0x08a2),    // GPIOxx
    Pad::from_cpm(Pin(7), 0x08a2),    // GPIOxx
    Pad::input(8, Pull::Up),          // I2C_INT#_TP_1 (touchpad, ACPI GpioInt)
    Pad::from_cpm(Pin(9), 0x08c0),    // GPIOxx
    Pad::from_cpm(Pin(10), 0x08c1),   // GPIOxx
    Pad::from_cpm(Pin(11), 0x08a2),   // GPIOxx
    Pad::from_cpm(Pin(12), 0x0988),   // GPIOxx
    Pad::from_cpm(Pin(16), 0x08a8),   // USB_OC0_L
    Pad::from_cpm(Pin(17), 0x08a8),   // USB_OC1_L
    Pad::from_cpm(Pin(18), 0x08a8),   // USB_OC2_L
    Pad::from_cpm(Pin(19), 0x0988),   // I2C3_SCL
    Pad::from_cpm(Pin(20), 0x0988),   // I2C3_SDA
    Pad::from_cpm(Pin(21), 0x0888),   // ESPI_RESET_L
    Pad::native(22, 0, Pull::None),   // ESPI_ALERT_D1
    Pad::from_cpm(Pin(23), 0x08a8),   // AC_PRES
    Pad::from_cpm(Pin(24), 0x08a8),   // USB_OC3_L
    Pad::output(26, false),           // DGPU_PEX_RST# held low until MPIO PERST#
    Pad::from_cpm(Pin(27), 0x09c8),   // PCIE_RST1_L
    Pad::from_cpm(Pin(29), 0x0988),   // GPIOxx
    Pad::from_cpm(Pin(30), 0x09a8),   // ESPI_CS_L
    Pad::from_cpm(Pin(31), 0x0aa2),   // ?
    Pad::from_cpm(Pin(32), 0x0888),   // GPIOxx
    Pad::from_cpm(Pin(38), 0x0988),   // GPIOxx
    Pad::from_cpm(Pin(39), 0x08a8),   // CLK_REQ6_L
    Pad::from_cpm(Pin(40), 0x08c0),   // GPIOxx
    Pad::from_cpm(Pin(42), 0x0888),   // GPIOxx
    Pad::from_cpm(Pin(67), 0x0988),   // GPIOxx
    Pad::from_cpm(Pin(68), 0x08a8),   // SPI1_DAT2
    Pad::from_cpm(Pin(69), 0x08a8),   // SPI1_DAT3
    Pad::from_cpm(Pin(70), 0x0988),   // GPIOxx
    Pad::from_cpm(Pin(74), 0x0988),   // GPIOxx
    Pad::from_cpm(Pin(75), 0x0988),   // GPIOxx
    Pad::from_cpm(Pin(76), 0x0988),   // GPIOxx
    Pad::from_cpm(Pin(77), 0x0888),   // SPI1_CLK
    Pad::from_cpm(SSD_RESET, 0x09a1), // Primary NVMe PERST#
    Pad::from_cpm(Pin(79), 0x09a1),   // GPIOxx
    Pad::from_cpm(Pin(80), 0x0888),   // SPI1_DAT1
    Pad::from_cpm(Pin(81), 0x0888),   // SPI1_DAT0
    Pad::from_cpm(Pin(84), 0x09a2),   // GPIOxx
    Pad::from_cpm(Pin(85), 0x0988),   // GPIOxx
    Pad::from_cpm(Pin(89), 0x09a2),   // PSP_INTR0
    Pad::from_cpm(Pin(90), 0x0a88),   // GPIOxx
    Pad::from_cpm(Pin(91), 0x0988),   // GPIOxx
    Pad::from_cpm(Pin(92), 0x08a8),   // CLK_REQ0_L
    Pad::from_cpm(Pin(104), 0x0988),  // GPIOxx
    Pad::from_cpm(Pin(105), 0x0988),  // GPIOxx
    Pad::from_cpm(Pin(106), 0x0988),  // GPIOxx
    Pad::from_cpm(Pin(107), 0x0988),  // GPIOxx
    Pad::from_cpm(Pin(113), 0x0888),  // SMBUS0_SCL
    Pad::from_cpm(Pin(114), 0x0888),  // SMBUS0_SDA
    Pad::from_cpm(Pin(115), 0x08a8),  // CLK_REQ1_L
    Pad::from_cpm(Pin(116), 0x08a8),  // CLK_REQ2_L
    Pad::from_cpm(Pin(130), 0x0888),  // GPIOxx
    Pad::from_cpm(Pin(131), 0x0988),  // GPIOxx
    Pad::from_cpm(Pin(132), 0x08a8),  // CLK_REQ4_L
    Pad::from_cpm(Pin(135), 0x08c0),  // GPIOxx
    Pad::from_cpm(Pin(136), 0x08a2),  // GPIOxx
    Pad::from_cpm(Pin(137), 0x08c0),  // GPIOxx
    Pad::output(138, false),          // EXT_SSD1_RST# held low until MPIO PERST#
    Pad::from_cpm(Pin(139), 0x0888),  // GPIOxx
    Pad::from_cpm(Pin(140), 0x0988),  // UART0_CTS_L
    Pad::from_cpm(Pin(141), 0x09a8),  // UART0_RXD
    Pad::from_cpm(Pin(142), 0x0988),  // UART0_RTS_L
    Pad::from_cpm(Pin(143), 0x0988),  // UART0_TXD
    Pad::from_cpm(Pin(144), 0x0888),  // GPIOxx
    Pad::from_cpm(Pin(145), 0x0888),  // I2C0_SCL
    Pad::from_cpm(Pin(146), 0x0888),  // I2C0_SDA
    Pad::from_cpm(Pin(147), 0x0a88),  // GPIOxx
    Pad::from_cpm(Pin(148), 0x0a88),  // GPIOxx
    Pad::from_cpm(Pin(153), 0x0888),  // GPIOxx
    Pad::input(154, Pull::None),      // DGPU_PWROK_Q (no pull; avoids false high)
    Pad::from_cpm(Pin(155), 0x08a1),  // GPIOxx
    Pad::output(156, false),          // EXT_SSD2_RST# held low until MPIO PERST#
    Pad::from_cpm(Pin(157), 0x0888),  // GPIOxx
];
