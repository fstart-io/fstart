//! ARM PL011 UART driver.
//!
//! Used by QEMU virt (AArch64).
//! Register access uses barrier-aware MMIO types from `fstart-mmio`.

use core::num::NonZeroU16;

use fstart_core::mmio::{MmioReadOnly, MmioReadWrite};
use tock_registers::interfaces::{Readable, Writeable};
use tock_registers::register_bitfields;
use tock_registers::register_structs;

use fstart_core::services::{Console, ServiceError};

register_bitfields! [u32,
    /// Flag Register
    FR [
        /// Transmit FIFO full
        TXFF OFFSET(5) NUMBITS(1) [],
        /// Receive FIFO empty
        RXFE OFFSET(4) NUMBITS(1) []
    ],
    /// Integer Baud Rate Register (offset 0x24, 32-bit).
    IBRD [
        /// Integer baud rate divisor.
        DIVINT OFFSET(0) NUMBITS(16) []
    ],
    /// Fractional Baud Rate Register (offset 0x28, 32-bit).
    FBRD [
        /// Fractional baud rate divisor.
        DIVFRAC OFFSET(0) NUMBITS(6) []
    ],
    /// Line Control Register
    LCR_H [
        /// Word length (bits 5:6)
        WLEN OFFSET(5) NUMBITS(2) [
            Bits5 = 0b00,
            Bits6 = 0b01,
            Bits7 = 0b10,
            Bits8 = 0b11
        ],
        /// FIFO enable
        FEN OFFSET(4) NUMBITS(1) []
    ],
    /// Control Register
    CR [
        /// UART enable
        UARTEN OFFSET(0) NUMBITS(1) [],
        /// Transmit enable
        TXE OFFSET(8) NUMBITS(1) [],
        /// Receive enable
        RXE OFFSET(9) NUMBITS(1) []
    ]
];

register_structs! {
    /// PL011 register block (32-bit word-addressable registers).
    Pl011Regs {
        /// Data Register
        (0x000 => pub dr: MmioReadWrite<u32>),
        /// Reserved
        (0x004 => _reserved0),
        /// Flag Register
        (0x018 => pub fr: MmioReadOnly<u32, FR::Register>),
        /// Reserved
        (0x01C => _reserved1),
        /// Integer Baud Rate Divisor
        (0x024 => pub ibrd: MmioReadWrite<u32, IBRD::Register>),
        /// Fractional Baud Rate Divisor
        (0x028 => pub fbrd: MmioReadWrite<u32, FBRD::Register>),
        /// Line Control Register
        (0x02C => pub lcr_h: MmioReadWrite<u32, LCR_H::Register>),
        /// Control Register
        (0x030 => pub cr: MmioReadWrite<u32, CR::Register>),
        (0x034 => @END),
    }
}

/// Typed configuration for the PL011 driver.
///
/// Contains exactly the fields this driver needs — no optional grab-bag.
/// Serializable for build-time validation and runtime config from FFS.
#[derive(Debug, Clone)]
pub struct Pl011Config {
    /// MMIO base address of the register block.
    pub base_addr: u64,
    /// Input clock frequency in Hz.
    pub clock_freq: u32,
    /// Desired baud rate.
    pub baud_rate: u32,
}

/// PL011 UART driver.
pub struct Pl011 {
    /// Base address stored as a raw integer rather than a `&'static`
    /// reference.  This avoids the AArch64 debug-mode hang where LLVM
    /// copies the 16-byte struct through a stack scratch location,
    /// causing `init()` to program a stale copy's registers.  With
    /// `usize` the pointer is reconstructed fresh on every access.
    base: usize,
    /// Integer baud divisor, validated during construction.
    ibrd: NonZeroU16,
    /// Fractional baud divisor in six bits, validated during construction.
    fbrd: u8,
}

// SAFETY: MMIO registers are hardware-fixed addresses; access is safe
// as long as the base address is correct (which comes from the board metadata).
unsafe impl Send for Pl011 {}
unsafe impl Sync for Pl011 {}

impl Pl011 {
    /// Reconstruct the register pointer from the stored base address.
    ///
    /// # Safety
    ///
    /// The base address must point to a valid PL011 register block.
    /// This is guaranteed by the board metadata (validated during board construction).
    #[inline(always)]
    fn regs(&self) -> &Pl011Regs {
        // SAFETY: `self.base` was set from the board config's
        // `base_addr` in `new()`.  The address is hardware-fixed.
        unsafe { &*(self.base as *const Pl011Regs) }
    }
}

impl Pl011 {
    /// Construct a PL011 from board-owned MMIO policy without touching hardware.
    pub fn new(config: Pl011Config) -> Result<Self, ServiceError> {
        let clk = u64::from(config.clock_freq);
        let baud = u64::from(config.baud_rate);
        if clk == 0 || baud == 0 {
            return Err(ServiceError::InvalidParam);
        }
        // BRD = UARTCLK / (16 * baud), in 64ths. Round once so a fractional
        // carry increments IBRD instead of overflowing the six-bit FBRD field.
        let scaled = (clk * 4 + baud / 2) / baud;
        let integer = u16::try_from(scaled >> 6).map_err(|_| ServiceError::InvalidParam)?;
        let ibrd = NonZeroU16::new(integer).ok_or(ServiceError::InvalidParam)?;
        let fbrd = u8::try_from(scaled & 0x3f).map_err(|_| ServiceError::InvalidParam)?;
        if ibrd.get() == u16::MAX && fbrd != 0 {
            return Err(ServiceError::InvalidParam);
        }
        Ok(Self {
            base: config.base_addr as usize,
            ibrd,
            fbrd,
        })
    }

    /// Initialise the UART hardware.
    pub fn init(&mut self) -> Result<(), ServiceError> {
        let regs = self.regs();

        // Disable UART
        regs.cr.set(0);

        // Set the validated baud divisor computed during construction.
        regs.ibrd
            .write(IBRD::DIVINT.val(u32::from(self.ibrd.get())));
        regs.fbrd.write(FBRD::DIVFRAC.val(u32::from(self.fbrd)));

        // 8N1, FIFO enabled
        regs.lcr_h.write(LCR_H::WLEN::Bits8 + LCR_H::FEN::SET);

        // Enable UART, TX, RX
        regs.cr.write(CR::UARTEN::SET + CR::TXE::SET + CR::RXE::SET);

        Ok(())
    }
}

impl fstart_core::services::ConsoleDevice for Pl011 {
    type Config = Pl011Config;

    const NAME: &'static str = "pl011";

    fn new(config: Self::Config) -> Result<Self, ServiceError> {
        Self::new(config)
    }

    fn init(&mut self) -> Result<(), ServiceError> {
        Self::init(self)
    }
}

impl Console for Pl011 {
    fn write_byte(&self, byte: u8) -> Result<(), ServiceError> {
        let regs = self.regs();
        // Wait for TX FIFO not full
        while regs.fr.is_set(FR::TXFF) {
            core::hint::spin_loop();
        }
        regs.dr.set(byte as u32);
        Ok(())
    }

    fn read_byte(&self) -> Result<Option<u8>, ServiceError> {
        let regs = self.regs();
        if !regs.fr.is_set(FR::RXFE) {
            Ok(Some(regs.dr.get() as u8))
        } else {
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(clock_freq: u32, baud_rate: u32) -> Pl011Config {
        Pl011Config {
            base_addr: 0,
            clock_freq,
            baud_rate,
        }
    }

    #[test]
    fn zero_clock_and_baud_are_rejected() {
        for (clock_freq, baud_rate) in [(0, 115_200), (1_843_200, 0)] {
            assert!(Pl011::new(config(clock_freq, baud_rate)).is_err());
        }
    }

    #[test]
    fn fractional_divisor_matches_the_reference() {
        let uart = Pl011::new(config(1_843_200, 100_000)).unwrap();
        assert_eq!(uart.ibrd.get(), 1);
        assert_eq!(uart.fbrd, 10);
    }

    #[test]
    fn divisor_limits_are_enforced() {
        for (clock_freq, baud_rate) in [
            (1_843_200, 230_400),
            (100_000_000, 95),
            (1_048_560_250, 1_000),
        ] {
            assert!(
                Pl011::new(config(clock_freq, baud_rate)).is_err(),
                "clock={clock_freq}, baud={baud_rate}"
            );
        }

        let uart = Pl011::new(config(1_048_560_000, 1_000)).unwrap();
        assert_eq!(uart.ibrd.get(), u16::MAX);
        assert_eq!(uart.fbrd, 0);
    }
}
