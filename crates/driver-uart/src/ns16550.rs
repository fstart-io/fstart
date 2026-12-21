//! NS16550(A) UART driver — unified, supports byte-stride, word-stride,
//! and word-width register layouts.
//!
//! Covers classic NS16550A (byte-stride, reg-shift=0), Synopsys
//! DesignWare APB UART (`snps,dw-apb-uart`, word-stride, reg-shift=2),
//! and Allwinner sunxi UARTs (NS16550-compatible, word-stride).
//!
//! ## Register access width (`reg_width`)
//!
//! The `reg_width` config controls the **bus transaction width**:
//!
//! - `1` (default): Byte access (`sb`/`lb` on RISC-V, `strb`/`ldrb` on
//!   ARM).  Classic NS16550A and most PC-style UARTs.
//! - `4`: 32-bit word access (`sw`/`lw` on RISC-V, `str`/`ldr` on ARM).
//!   Required by some APB-connected UARTs (e.g., Allwinner D1's DW APB
//!   UART).  Matches U-Boot's `reg-io-width = <4>` / `writel()`/`readl()`.
//!
//! When `reg_width = 4`, only the low 8 bits of the 32-bit value are
//! significant (NS16550 is inherently 8-bit), matching U-Boot's behavior.
//!
//! ## Register spacing (`reg_shift`)
//!
//! The `reg_shift` config controls the address stride between registers:
//! - `0` -> byte-packed (offset = reg_index), classic NS16550A
//! - `2` -> 4-byte spacing (offset = reg_index << 2), DW APB / sunxi
//!
//! ## Typed register access
//!
//! Register bitfields are defined via `tock-registers` `register_bitfields!`.
//! Width-aware MMIO is handled by `read_reg`/`write_reg`, and typed access
//! is provided through `LocalRegisterCopy` wrappers that work with any bus
//! width.
//!
//! Init sequence is an exact match of U-Boot `ns16550_init()` +
//! `ns16550_setbrg()` (drivers/serial/ns16550.c).
//!
//! ## Register access mode (`access_mode`)
//!
//! The `access_mode` config selects between memory-mapped and port I/O access:
//!   - `Mmio` (default): Memory-mapped I/O via `fstart_core::mmio`.
//!     Used by all non-x86 platforms and MMIO-mapped x86 UARTs.
//!   - `Pio`: x86 port I/O via `in`/`out` instructions.  Used by legacy
//!     PC UARTs (COM1 at 0x3F8, COM2 at 0x2F8, etc.).  Requires the `pio`
//!     feature on this crate.
//!
//! Compatible: `"ns16550a"`, `"ns16550"`, `"snps,dw-apb-uart"`,
//!             `"allwinner,sun7i-a20-uart"`.

use core::num::NonZeroU16;

use fstart_core::services::device::DeviceError;
use fstart_core::services::{Console, ServiceError};
use tock_registers::LocalRegisterCopy;
use tock_registers::register_bitfields;

// ---------------------------------------------------------------------------
// Register indices (not byte offsets — multiply by `1 << reg_shift` for
// the actual MMIO address offset).
// ---------------------------------------------------------------------------

/// Transmit Holding Register / Receive Buffer Register / Divisor Latch Low.
const REG_THR: usize = 0;
/// Interrupt Enable Register / Divisor Latch High.
const REG_IER: usize = 1;
/// FIFO Control Register (write-only).
const REG_FCR: usize = 2;
/// Line Control Register.
const REG_LCR: usize = 3;
/// Modem Control Register.
const REG_MCR: usize = 4;
/// Line Status Register (read-only).
const REG_LSR: usize = 5;

// ---------------------------------------------------------------------------
// Typed bitfield definitions for u8 registers
// ---------------------------------------------------------------------------

register_bitfields! [u8,
    /// Line Control Register (LCR).
    LCR [
        /// Word Length Select: 00=5, 01=6, 10=7, 11=8 bits.
        WLS OFFSET(0) NUMBITS(2) [],
        /// Number of Stop Bits: 0=1, 1=1.5/2.
        STB OFFSET(2) NUMBITS(1) [],
        /// Parity Enable.
        PEN OFFSET(3) NUMBITS(1) [],
        /// Divisor Latch Access Bit.
        DLAB OFFSET(7) NUMBITS(1) []
    ],
    /// Line Status Register (LSR).
    LSR [
        /// Data Ready — receiver has data.
        DR OFFSET(0) NUMBITS(1) [],
        /// Transmitter Holding Register Empty.
        THRE OFFSET(5) NUMBITS(1) [],
        /// Transmitter Empty (shift register + THR both empty).
        TEMT OFFSET(6) NUMBITS(1) []
    ],
    /// FIFO Control Register (FCR) — write-only.
    FCR [
        /// FIFO Enable.
        FIFO_EN OFFSET(0) NUMBITS(1) [],
        /// RX FIFO Reset.
        RX_RST OFFSET(1) NUMBITS(1) [],
        /// TX FIFO Reset.
        TX_RST OFFSET(2) NUMBITS(1) []
    ],
    /// Modem Control Register (MCR).
    MCR [
        /// Data Terminal Ready.
        DTR OFFSET(0) NUMBITS(1) [],
        /// Request To Send.
        RTS OFFSET(1) NUMBITS(1) [],
        /// OUT2. On PC-compatible UARTs this gates the UART interrupt output.
        OUT2 OFFSET(3) NUMBITS(1) []
    ]
];

// ---------------------------------------------------------------------------
// Config & driver
// ---------------------------------------------------------------------------

/// Register access mechanism — encodes the base address and bus
/// transaction parameters as a single discriminated union.
///
/// PIO mode is byte-stride, byte-width by definition (x86 legacy UART).
/// MMIO mode carries register shift and width to support both classic
/// NS16550A (byte-stride) and DesignWare APB UARTs (4-byte stride,
/// 32-bit width).
#[derive(Debug, Clone, Copy)]
pub enum AccessMode {
    /// Memory-mapped I/O with configurable register layout.
    ///
    /// `reg_shift` controls address stride: `0` = byte-packed,
    /// `2` = 4-byte spacing (DW APB / sunxi).
    ///
    /// `reg_width` controls bus transaction width: `1` = byte,
    /// `4` = 32-bit word. `0` = auto (word if shift >= 2, else byte).
    Mmio {
        /// Base address of the register block.
        base: u64,
        /// Register index shift (0 = byte stride, 2 = 4-byte stride).
        reg_shift: u8,
        /// Bus transaction width (0 = auto, 1 = byte, 4 = word).
        reg_width: u8,
    },
    /// x86 port I/O with base I/O port address.
    /// Requires the `pio` feature on this crate.
    Pio {
        /// Base I/O port address (e.g., 0x3F8 for COM1).
        base: u64,
    },
}

impl Default for AccessMode {
    fn default() -> Self {
        Self::Mmio {
            base: 0,
            reg_shift: 0,
            reg_width: 0,
        }
    }
}

/// Typed configuration for the NS16550 driver.
///
/// The `regs` field selects the register access mechanism:
///   - `Mmio { base, reg_shift, reg_width }` — memory-mapped I/O
///   - `Pio { base }` — x86 port I/O (always byte-stride, byte-width)
///
/// The `regs` field defaults to `Mmio { base: 0, reg_shift: 0, reg_width: 0 }`
/// for board crates that use `Default` during incremental construction.
#[derive(Debug, Clone, Copy)]
pub struct Ns16550Config {
    /// Register access mechanism (MMIO or PIO) with base address.
    pub regs: AccessMode,
    /// Input clock frequency in Hz.
    pub clock_freq: u32,
    /// Desired baud rate.
    pub baud_rate: u32,
}

/// NS16550 UART driver — covers NS16550A, DW APB UART, sunxi UART,
/// and x86 legacy port-I/O UARTs.
///
/// Register access uses width-aware MMIO or port I/O (`read_reg`/`write_reg`)
/// with tock-registers `LocalRegisterCopy` for typed bitfield operations.
pub struct Ns16550 {
    /// Register access mechanism (resolved from config).
    regs: ResolvedRegs,
    clock_freq: u32,
    baud_rate: u32,
    /// Validated divisor latch value.
    divisor: NonZeroU16,
}

/// Internal resolved register access parameters.
#[derive(Debug, Clone, Copy)]
enum ResolvedRegs {
    /// MMIO: base address, shift, effective width (1 or 4).
    Mmio { base: usize, shift: u8, width: u8 },
    /// PIO: base I/O port.
    #[cfg(feature = "pio")]
    Pio { base: u16 },
}

// SAFETY: MMIO registers are hardware-fixed addresses; access is safe as long
// as the base address comes from correct board-owned hardware metadata.
unsafe impl Send for Ns16550 {}
unsafe impl Sync for Ns16550 {}

impl Ns16550 {
    /// Read a register (respecting resolved register access mode).
    ///
    /// - PIO mode: byte-width `in` from I/O port.
    /// - MMIO mode, `width == 4`: 32-bit read, returns low byte.
    /// - MMIO mode, `width == 1`: byte read.
    #[inline(always)]
    fn read_reg(&self, index: usize) -> u8 {
        match self.regs {
            #[cfg(feature = "pio")]
            ResolvedRegs::Pio { base } => {
                // SAFETY: I/O port address provided by board config.
                unsafe { fstart_core::pio::inb(base + index as u16) }
            }
            ResolvedRegs::Mmio { base, shift, width } => {
                let addr = base + (index << shift);
                if width == 4 {
                    // SAFETY: base + offset is a valid MMIO register address
                    // provided by the board config. When width == 4, alignment is
                    // guaranteed by reg_shift >= 2 (validated in new()).
                    (unsafe { fstart_core::mmio::read32(addr as *const u32) }) as u8
                } else {
                    // SAFETY: base + offset is a valid MMIO register address
                    // provided by the board config. Byte access has no alignment
                    // requirement.
                    unsafe { fstart_core::mmio::read8(addr as *const u8) }
                }
            }
        }
    }

    /// Write a register (respecting resolved register access mode).
    ///
    /// - PIO mode: byte-width `out` to I/O port.
    /// - MMIO mode, `width == 4`: zero-extends to 32-bit, word write.
    /// - MMIO mode, `width == 1`: byte write.
    #[inline(always)]
    fn write_reg(&self, index: usize, val: u8) {
        match self.regs {
            #[cfg(feature = "pio")]
            ResolvedRegs::Pio { base } => {
                // SAFETY: I/O port address provided by board config.
                unsafe { fstart_core::pio::outb(base + index as u16, val) }
            }
            ResolvedRegs::Mmio { base, shift, width } => {
                let addr = base + (index << shift);
                if width == 4 {
                    // SAFETY: base + offset is a valid MMIO register address
                    // provided by the board config. When width == 4, alignment is
                    // guaranteed by reg_shift >= 2 (validated in new()).
                    unsafe { fstart_core::mmio::write32(addr as *mut u32, val as u32) }
                } else {
                    // SAFETY: base + offset is a valid MMIO register address
                    // provided by the board config. Byte access has no alignment
                    // requirement.
                    unsafe { fstart_core::mmio::write8(addr as *mut u8, val) }
                }
            }
        }
    }

    // -- Typed register accessors --

    /// Read LSR into a typed `LocalRegisterCopy`.
    #[inline(always)]
    fn lsr(&self) -> LocalRegisterCopy<u8, LSR::Register> {
        LocalRegisterCopy::new(self.read_reg(REG_LSR))
    }

    /// Read LCR into a typed `LocalRegisterCopy`.
    #[inline(always)]
    fn lcr(&self) -> LocalRegisterCopy<u8, LCR::Register> {
        LocalRegisterCopy::new(self.read_reg(REG_LCR))
    }

    /// Set the validated baud divisor, using read-modify-write on LCR to
    /// set and clear DLAB as U-Boot `ns16550_setbrg()` does.
    fn setbrg(&self) {
        // Read-modify-write LCR to set DLAB
        let mut lcr = self.lcr();
        lcr.modify(LCR::DLAB::SET);
        self.write_reg(REG_LCR, lcr.get());

        // Write divisor latch: DLL (low byte), DLH (high byte)
        let [low, high] = self.divisor.get().to_le_bytes();
        self.write_reg(REG_THR, low);
        self.write_reg(REG_IER, high);

        // Clear DLAB
        let mut lcr = self.lcr();
        lcr.modify(LCR::DLAB::CLEAR);
        self.write_reg(REG_LCR, lcr.get());
    }
}

impl Ns16550 {
    /// Construct from typed config. Does NOT touch hardware.
    pub fn new(config: Ns16550Config) -> Result<Self, DeviceError> {
        // DIV_ROUND_CLOSEST(clock, 16 * baud), as U-Boot ns16550_setbrg().
        let divisor = (u64::from(config.clock_freq) + u64::from(config.baud_rate) * 8)
            .checked_div(u64::from(config.baud_rate) * 16)
            .and_then(|divisor| u16::try_from(divisor).ok())
            .and_then(NonZeroU16::new)
            .ok_or(DeviceError::ConfigError)?;

        let regs = match config.regs {
            #[cfg(feature = "pio")]
            AccessMode::Pio { base } => ResolvedRegs::Pio { base: base as u16 },
            #[cfg(not(feature = "pio"))]
            AccessMode::Pio { .. } => return Err(DeviceError::ConfigError),
            AccessMode::Mmio {
                base,
                reg_shift,
                reg_width,
            } => {
                // Resolve effective I/O width.
                // 0 = auto (word if reg_shift >= 2).
                let width = match reg_width {
                    0 => {
                        if reg_shift >= 2 {
                            4
                        } else {
                            1
                        }
                    }
                    1 | 4 => reg_width,
                    _ => return Err(DeviceError::ConfigError),
                };

                // 32-bit accesses require 4-byte alignment: reg_shift >= 2
                // guarantees offsets are multiples of 4.
                if width == 4 && reg_shift < 2 {
                    return Err(DeviceError::ConfigError);
                }

                ResolvedRegs::Mmio {
                    base: base as usize,
                    shift: reg_shift,
                    width,
                }
            }
        };

        Ok(Self {
            regs,
            clock_freq: config.clock_freq,
            baud_rate: config.baud_rate,
            divisor,
        })
    }

    /// Initialise the UART hardware.
    pub fn init(&mut self) -> Result<(), DeviceError> {
        // Match coreboot's 8250 init path: program the UART directly rather
        // than waiting for TEMT first.  A disabled or floating LPC UART can
        // report LSR=0 forever, which would otherwise hang before the first
        // diagnostic byte can be printed.

        // 1. IER = 0 — disable all interrupts
        self.write_reg(REG_IER, 0);

        // 2. MCR = DTR + RTS. Match coreboot's 8250 init path.
        self.write_reg(REG_MCR, (MCR::DTR::SET + MCR::RTS::SET).value);

        // 3. FCR = FIFO enable. Match coreboot: do not clear FIFOs here.
        self.write_reg(REG_FCR, FCR::FIFO_EN::SET.value);

        // 4. LCR = 8N1 (clears DLAB)
        self.write_reg(REG_LCR, LCR::WLS.val(3).value);

        // 5. Set baud rate via DLAB
        self.setbrg();

        Ok(())
    }
}

impl fstart_core::services::ConsoleDevice for Ns16550 {
    type Config = Ns16550Config;

    const NAME: &'static str = "ns16550";

    fn new(config: Self::Config) -> Result<Self, ServiceError> {
        Self::new(config).map_err(Into::into)
    }

    fn init(&mut self) -> Result<(), ServiceError> {
        Self::init(self).map_err(Into::into)
    }

    fn uart_port(&self) -> Option<fstart_core::services::UartPort> {
        let (base, io_port, reg_stride) = match self.regs {
            #[cfg(feature = "pio")]
            ResolvedRegs::Pio { base } => (u64::from(base), true, 1),
            ResolvedRegs::Mmio { base, shift, .. } => (base as u64, false, 1 << shift),
        };
        Some(fstart_core::services::UartPort {
            base,
            io_port,
            reg_stride,
            baud: self.baud_rate,
            clock_hz: self.clock_freq,
        })
    }
}

impl Console for Ns16550 {
    fn write_byte(&self, byte: u8) -> Result<(), ServiceError> {
        // Wait for THR empty, but keep this bounded like coreboot's 8250
        // driver so a missing dock/SuperIO cannot wedge the firmware.
        // coreboot's I/O-port path uses SINGLE_CHAR_TIMEOUT = 50_000 and then
        // writes the byte even if the timeout expires.
        let mut timeout = 50_000u32;
        while timeout != 0 && !self.lsr().is_set(LSR::THRE) {
            timeout -= 1;
            core::hint::spin_loop();
        }
        self.write_reg(REG_THR, byte);
        Ok(())
    }

    fn read_byte(&self) -> Result<Option<u8>, ServiceError> {
        let status = self.lsr();
        // An undecoded UART (e.g. an undocked ThinkPad) can read as all ones.
        // Check LSR, not the receive byte: 0xff is valid data on a real UART.
        if status.get() == u8::MAX || !status.is_set(LSR::DR) {
            return Ok(None);
        }
        Ok(Some(self.read_reg(REG_THR)))
    }

    fn flush(&self) -> Result<(), ServiceError> {
        // Match coreboot's FIFO_TIMEOUT = 16 * SINGLE_CHAR_TIMEOUT and wait
        // for TEMT (shift register + holding register empty).
        let mut timeout = 16 * 50_000u32;
        while timeout != 0 && !self.lsr().is_set(LSR::TEMT) {
            timeout -= 1;
            core::hint::spin_loop();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receive_ignores_an_undecoded_port_but_accepts_ff_as_data() {
        for (status, expected) in [
            (u8::MAX, None),
            (LSR::THRE::SET.value, None),
            ((LSR::THRE::SET + LSR::DR::SET).value, Some(u8::MAX)),
        ] {
            let mut regs = [0u8; 8];
            regs[REG_THR] = u8::MAX;
            regs[REG_LSR] = status;
            let uart = Ns16550::new(Ns16550Config {
                regs: AccessMode::Mmio {
                    base: regs.as_mut_ptr() as u64,
                    reg_shift: 0,
                    reg_width: 1,
                },
                clock_freq: 1_843_200,
                baud_rate: 115_200,
            })
            .unwrap();
            assert_eq!(uart.read_byte().unwrap(), expected, "LSR={status:#04x}");
        }
    }

    #[test]
    fn invalid_baud_configs_are_rejected() {
        for (clock_freq, baud_rate) in [(0, 115_200), (1_843_200, 0), (1_843_200, 1)] {
            let config = Ns16550Config {
                regs: AccessMode::Mmio {
                    base: 0,
                    reg_shift: 0,
                    reg_width: 1,
                },
                clock_freq,
                baud_rate,
            };
            assert_eq!(
                Ns16550::new(config).err(),
                Some(DeviceError::ConfigError),
                "clock={clock_freq}, baud={baud_rate}"
            );
        }
    }
}
