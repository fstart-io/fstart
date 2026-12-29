//! Lenovo embedded-controller drivers shared by ThinkPad boards.

#![no_std]

pub mod ec;

pub mod eeprom;

pub mod h8;
pub mod hybrid_graphics;
pub mod mec1653;
pub mod options;
pub mod pmh7;
pub mod t6;
pub mod thinkpad;
pub mod wacom;
pub mod x6;

#[cfg(feature = "acpi")]
pub mod h8_acpi;

#[cfg(test)]
mod test_pin {
    pub struct Pin(pub Result<bool, ()>);

    impl embedded_hal::digital::ErrorType for Pin {
        type Error = embedded_hal::digital::ErrorKind;
    }

    impl embedded_hal::digital::InputPin for Pin {
        fn is_high(&mut self) -> Result<bool, Self::Error> {
            self.0.map_err(|()| embedded_hal::digital::ErrorKind::Other)
        }

        fn is_low(&mut self) -> Result<bool, Self::Error> {
            self.is_high().map(|high| !high)
        }
    }
}
