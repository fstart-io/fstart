//! Winbond W83667HG and W83667HG-A.

use crate::{DmaResource, IoResource, IrqResource, SuperIo, SuperIoChip};
use tock_registers::{interfaces::ReadWriteable, interfaces::Writeable, register_bitfields};

register_bitfields![u8,
    /// Multi-function pins (global 0x2a, 8-bit).
    PIN_SELECT_A [
        MOUSE_PINS_GPIO OFFSET(1) NUMBITS(1) []
    ],
    /// Standby power control (LDN A 0xe4, 8-bit).
    ACPI_POWER [
        DRAM_STANDBY_GATE OFFSET(4) NUMBITS(1) []
    ]
];

pub struct W83667hgChip;

impl SuperIoChip for W83667hgChip {
    const ENTER_SEQ: &'static [u8] = &[0x87, 0x87];
    const EXIT_REG: u8 = 0;
    const EXIT_VAL: u8 = 0;
    const EXIT_RAW: Option<u8> = Some(0xaa);
    const CHIP_ID: u16 = 0xa510;
    const CHIP_ID_MASK: u16 = 0xfff0;
    const COM1_LDN: Option<u8> = Some(2);
    const COM2_LDN: Option<u8> = Some(3);
    const KBC_LDN: Option<u8> = Some(5);
    const MOUSE_LDN: Option<u8> = Some(5);
    const MOUSE_IRQ_SECONDARY: bool = true;
    const EC_LDN: Option<u8> = None;
    // The GPIO groups share logical devices, with an activation bit each.
    const GPIO_LDN: Option<u8> = None;
    const CIR_LDN: Option<u8> = None;
    const PARALLEL_LDN: Option<u8> = Some(1);
}

pub type W83667hg = SuperIo<W83667hgChip>;

/// A group of eight GPIOs: its logical device, activation bit, and the first
/// of its direction, data and inversion registers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpioGroup {
    Gpio3,
    Gpio4,
    Gpio5,
    Gpio8,
}

impl GpioGroup {
    const fn location(self) -> (u8, u8, u8) {
        match self {
            Self::Gpio3 => (9, 1, 0xf0),
            Self::Gpio4 => (9, 2, 0xf4),
            Self::Gpio5 => (9, 3, 0xe0),
            Self::Gpio8 => (7, 3, 0xe4),
        }
    }
}

impl W83667hg {
    /// The global pin multiplexers, 0x2a, 0x2c and 0x2d. They depend on what
    /// the board wires to every shared pin.
    pub fn set_pin_functions(&mut self, x2a: u8, x2c: u8, x2d: u8) {
        let session = self.config_mode();
        for (index, value) in [(0x2a, x2a), (0x2c, x2c), (0x2d, x2d)] {
            session.register::<()>(index).set(value);
        }
    }

    /// Use the PS/2 mouse pins for a mouse.
    pub fn select_mouse_pins(&mut self) {
        self.config_mode()
            .register::<PIN_SELECT_A::Register>(0x2a)
            .modify(PIN_SELECT_A::MOUSE_PINS_GPIO::CLEAR);
    }

    pub fn enable_gpio_group(&mut self, group: GpioGroup) {
        let (device, bit, _) = group.location();
        self.config_mode()
            .logical_device(device)
            .set_activation_bit(bit, true);
    }

    /// Set directions (1 is an input) and output levels of a whole group.
    pub fn set_gpio_group(&mut self, group: GpioGroup, inputs: u8, levels: u8) {
        let (device, _, first) = group.location();
        let session = self.config_mode();
        let mut device = session.logical_device(device);
        device.write(first, inputs);
        device.write(first + 1, levels);
    }

    /// Keep the memory powered in S3.
    pub fn enable_dram_standby_gate(&mut self) {
        let session = self.config_mode();
        session.logical_device(10).set_irq(IrqResource::Primary(0));
        session
            .register::<ACPI_POWER::Register>(0xe4)
            .modify(ACPI_POWER::DRAM_STANDBY_GATE::SET);
        session.logical_device(10).set_enabled(true);
    }

    pub fn enable_floppy(&mut self, base: u16, irq: u8, dma: u8) {
        let session = self.config_mode();
        let mut device = session.logical_device(0);
        device.set_enabled(false);
        device.set_io_base(IoResource::Primary(base));
        device.set_irq(IrqResource::Primary(irq));
        device.set_dma(DmaResource::Primary(dma));
        device.set_enabled(true);
    }

    /// The hardware monitor, without its interrupt.
    pub fn enable_hwmon(&mut self, base: u16) {
        let session = self.config_mode();
        let mut device = session.logical_device(11);
        device.set_enabled(false);
        device.set_io_base(IoResource::Primary(base));
        device.set_irq(IrqResource::Primary(0));
        device.set_enabled(true);
    }
}
