//! SMBus (System Management Bus) service.
//!
//! Subset of I2C at the protocol level but with distinct command
//! primitives (quick, byte, word, block). Exposed separately from
//! [`crate::i2c`] because the x86 southbridge SMBus controllers
//! (ICH/PCH) implement a dedicated SMBus transaction engine rather
//! than a generic I2C master.
//!
//! Callers pass the device's 7-bit address to each transaction.

use super::ServiceError;

/// Provider for SMBus transactions.
///
/// Mirrors the coreboot SMBus protocol stack: quick, byte, word, and block.
pub trait SmBus: Send + Sync {
    /// Read a single byte from `addr` at `cmd`.
    fn read_byte(&mut self, addr: u8, cmd: u8) -> Result<u8, ServiceError>;
    /// Write a single byte to `addr` at `cmd`.
    fn write_byte(&mut self, addr: u8, cmd: u8, value: u8) -> Result<(), ServiceError>;
    /// Read a 16-bit word from `addr` at `cmd` (low byte first).
    fn read_word(&mut self, addr: u8, cmd: u8) -> Result<u16, ServiceError> {
        let _ = (addr, cmd);
        Err(ServiceError::HardwareError)
    }
    /// Write a 16-bit word to `addr` at `cmd` (low byte first).
    fn write_word(&mut self, addr: u8, cmd: u8, value: u16) -> Result<(), ServiceError> {
        let _ = (addr, cmd, value);
        Err(ServiceError::HardwareError)
    }
    /// Block read: read up to `buf.len()` bytes. Returns bytes read.
    fn block_read(&mut self, addr: u8, cmd: u8, buf: &mut [u8]) -> Result<usize, ServiceError> {
        let _ = (addr, cmd, buf);
        Err(ServiceError::HardwareError)
    }
    /// Block write: write `data` bytes to `addr` at `cmd`.
    fn block_write(&mut self, addr: u8, cmd: u8, data: &[u8]) -> Result<(), ServiceError> {
        let _ = (addr, cmd, data);
        Err(ServiceError::HardwareError)
    }
    /// Fill `buf` from an I2C EEPROM (such as an SPD) starting at `offset`.
    ///
    /// Controllers with an I2C block read override this with one sequential
    /// read; the default falls back to one byte-data read per byte. A device
    /// that does not answer reports [`ServiceError::NoDevice`].
    fn i2c_eeprom_read(
        &mut self,
        addr: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ServiceError> {
        if usize::from(offset) + buf.len() > 256 {
            return Err(ServiceError::InvalidParam);
        }
        buf.iter_mut()
            .zip(offset..=u8::MAX)
            .try_for_each(|(byte, cmd)| {
                *byte = self.read_byte(addr, cmd)?;
                Ok(())
            })
    }
}

/// A bus the chipset may not have brought up: without one, every transfer
/// fails with [`ServiceError::NotInitialized`].
impl<B: SmBus + ?Sized> SmBus for Option<&mut B> {
    fn read_byte(&mut self, addr: u8, cmd: u8) -> Result<u8, ServiceError> {
        present(self)?.read_byte(addr, cmd)
    }
    fn write_byte(&mut self, addr: u8, cmd: u8, value: u8) -> Result<(), ServiceError> {
        present(self)?.write_byte(addr, cmd, value)
    }
    fn read_word(&mut self, addr: u8, cmd: u8) -> Result<u16, ServiceError> {
        present(self)?.read_word(addr, cmd)
    }
    fn write_word(&mut self, addr: u8, cmd: u8, value: u16) -> Result<(), ServiceError> {
        present(self)?.write_word(addr, cmd, value)
    }
    fn block_read(&mut self, addr: u8, cmd: u8, buf: &mut [u8]) -> Result<usize, ServiceError> {
        present(self)?.block_read(addr, cmd, buf)
    }
    fn block_write(&mut self, addr: u8, cmd: u8, data: &[u8]) -> Result<(), ServiceError> {
        present(self)?.block_write(addr, cmd, data)
    }
    fn i2c_eeprom_read(
        &mut self,
        addr: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ServiceError> {
        present(self)?.i2c_eeprom_read(addr, offset, buf)
    }
}

fn present<'a, B: ?Sized>(bus: &'a mut Option<&mut B>) -> Result<&'a mut B, ServiceError> {
    bus.as_deref_mut().ok_or(ServiceError::NotInitialized)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers every protocol with its own error, so a call that falls back
    /// to a trait default shows.
    struct Bus;

    const READ_BYTE: ServiceError = ServiceError::Timeout;
    const WRITE_BYTE: ServiceError = ServiceError::IoError;
    const READ_WORD: ServiceError = ServiceError::InvalidParam;
    const WRITE_WORD: ServiceError = ServiceError::NotSupported;
    const BLOCK_READ: ServiceError = ServiceError::NoDevice;

    impl SmBus for Bus {
        fn read_byte(&mut self, _: u8, _: u8) -> Result<u8, ServiceError> {
            Err(READ_BYTE)
        }
        fn write_byte(&mut self, _: u8, _: u8, _: u8) -> Result<(), ServiceError> {
            Err(WRITE_BYTE)
        }
        fn read_word(&mut self, _: u8, _: u8) -> Result<u16, ServiceError> {
            Err(READ_WORD)
        }
        fn write_word(&mut self, _: u8, _: u8, _: u16) -> Result<(), ServiceError> {
            Err(WRITE_WORD)
        }
        fn block_read(&mut self, _: u8, _: u8, _: &mut [u8]) -> Result<usize, ServiceError> {
            Err(BLOCK_READ)
        }
        fn block_write(&mut self, _: u8, _: u8, _: &[u8]) -> Result<(), ServiceError> {
            Ok(())
        }
        fn i2c_eeprom_read(&mut self, _: u8, _: u8, _: &mut [u8]) -> Result<(), ServiceError> {
            Ok(())
        }
    }

    #[test]
    fn an_optional_bus_forwards_every_protocol() {
        let mut bus = Bus;
        let mut bus = Some(&mut bus);
        assert_eq!(bus.read_byte(0, 0), Err(READ_BYTE));
        assert_eq!(bus.write_byte(0, 0, 0), Err(WRITE_BYTE));
        assert_eq!(bus.read_word(0, 0), Err(READ_WORD));
        assert_eq!(bus.write_word(0, 0, 0), Err(WRITE_WORD));
        assert_eq!(bus.block_read(0, 0, &mut [0]), Err(BLOCK_READ));
        assert_eq!(bus.block_write(0, 0, &[0]), Ok(()));
        assert_eq!(bus.i2c_eeprom_read(0, 0, &mut [0]), Ok(()));
    }

    #[test]
    fn a_missing_bus_fails_every_transfer() {
        const MISSING: ServiceError = ServiceError::NotInitialized;
        let mut bus: Option<&mut Bus> = None;
        assert_eq!(bus.read_byte(0, 0), Err(MISSING));
        assert_eq!(bus.write_byte(0, 0, 0), Err(MISSING));
        assert_eq!(bus.read_word(0, 0), Err(MISSING));
        assert_eq!(bus.write_word(0, 0, 0), Err(MISSING));
        assert_eq!(bus.block_read(0, 0, &mut [0]), Err(MISSING));
        assert_eq!(bus.block_write(0, 0, &[0]), Err(MISSING));
        assert_eq!(bus.i2c_eeprom_read(0, 0, &mut [0]), Err(MISSING));
    }
}
