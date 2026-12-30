//! SiFive GPIO controller (FU540, FU740).

use embedded_hal::digital::{ErrorType, OutputPin};
use fstart_core::mmio::MmioBus;
use tock_registers::{Read, Write, register_map};

pub const FU740_GPIO_BASE: usize = 0x1006_0000;

register_map! {
    #![bus(MmioBus)]
    /// One bit per pin in every register.
    gpio {
        0x00 => _: 4,
        0x04 => input_en: u32 { Read, Write },
        0x08 => output_en: u32 { Read, Write },
        0x0c => output_val: u32 { Read, Write },
    }
}
use gpio::Interface as _;

#[derive(Debug, Clone, Copy)]
pub struct Gpio {
    base: usize,
}

impl Gpio {
    /// # Safety
    /// `base` must be a SiFive GPIO controller's register block.
    #[must_use]
    pub const unsafe fn new(base: usize) -> Self {
        Self { base }
    }

    fn regs(&self) -> gpio::Real {
        // SAFETY: `new` was given the controller's register block.
        unsafe { gpio::Real::new(MmioBus::from_addr(self.base)) }
    }

    /// Drive `pin` as an output, starting from its current output level.
    #[must_use]
    pub fn output(self, pin: u8) -> Pin {
        let mask = 1u32 << pin;
        let regs = self.regs();
        regs.input_en().set(regs.input_en().get() & !mask);
        regs.output_en().set(regs.output_en().get() | mask);
        Pin { gpio: self, mask }
    }
}

#[derive(Debug)]
pub struct Pin {
    gpio: Gpio,
    mask: u32,
}

impl ErrorType for Pin {
    type Error = core::convert::Infallible;
}

impl OutputPin for Pin {
    fn set_high(&mut self) -> Result<(), Self::Error> {
        let regs = self.gpio.regs();
        regs.output_val().set(regs.output_val().get() | self.mask);
        Ok(())
    }

    fn set_low(&mut self) -> Result<(), Self::Error> {
        let regs = self.gpio.regs();
        regs.output_val().set(regs.output_val().get() & !self.mask);
        Ok(())
    }
}
