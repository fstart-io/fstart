//! NS16550(A) / DesignWare APB / sunxi UART driver (MMIO and x86 PIO).

use core::num::NonZeroU16;

use fstart_core::services::device::DeviceError;
use fstart_core::services::{Console, ServiceError};
use tock_registers::LocalRegisterCopy;
use tock_registers::register_bitfields;

// Register indices (multiply by `1 << reg_shift` for byte offset).
const REG_THR: usize = 0;
const REG_IER: usize = 1;
const REG_FCR: usize = 2;
const REG_LCR: usize = 3;
const REG_MCR: usize = 4;
const REG_LSR: usize = 5;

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

#[derive(Debug, Clone, Copy)]
pub enum AccessMode {
    Mmio {
        base: u64,
        /// 0 = byte stride, 2 = 4-byte stride (DW APB / sunxi).
        reg_shift: u8,
        /// 0 = auto (4 if `reg_shift >= 2`, else 1), 1 = byte, 4 = 32-bit word.
        reg_width: u8,
    },
    /// x86 port I/O (requires the `pio` feature).
    Pio { base: u64 },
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

#[derive(Debug, Clone, Copy)]
pub struct Ns16550Config {
    pub regs: AccessMode,
    /// Input clock frequency in Hz.
    pub clock_freq: u32,
    pub baud_rate: u32,
}

pub struct Ns16550 {
    regs: ResolvedRegs,
    clock_freq: u32,
    baud_rate: u32,
    divisor: NonZeroU16,
}

#[derive(Debug, Clone, Copy)]
enum ResolvedRegs {
    Mmio {
        base: usize,
        shift: u8,
        width: u8,
    },
    #[cfg(feature = "pio")]
    Pio {
        base: u16,
    },
}

// SAFETY: MMIO registers are hardware-fixed addresses; access is safe as long
// as the base address comes from correct board-owned hardware metadata.
unsafe impl Send for Ns16550 {}
unsafe impl Sync for Ns16550 {}

impl Ns16550 {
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

    #[inline(always)]
    fn lsr(&self) -> LocalRegisterCopy<u8, LSR::Register> {
        LocalRegisterCopy::new(self.read_reg(REG_LSR))
    }

    #[inline(always)]
    fn lcr(&self) -> LocalRegisterCopy<u8, LCR::Register> {
        LocalRegisterCopy::new(self.read_reg(REG_LCR))
    }

    fn setbrg(&self) {
        let mut lcr = self.lcr();
        lcr.modify(LCR::DLAB::SET);
        self.write_reg(REG_LCR, lcr.get());

        let [low, high] = self.divisor.get().to_le_bytes();
        self.write_reg(REG_THR, low);
        self.write_reg(REG_IER, high);

        let mut lcr = self.lcr();
        lcr.modify(LCR::DLAB::CLEAR);
        self.write_reg(REG_LCR, lcr.get());
    }
}

impl Ns16550 {
    pub fn new(config: Ns16550Config) -> Result<Self, DeviceError> {
        // DIV_ROUND_CLOSEST(clock, 16 * baud).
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

    pub fn init(&mut self) -> Result<(), DeviceError> {
        // Program the UART directly rather than waiting for TEMT first: a
        // disabled or floating LPC UART can report LSR=0 forever.
        self.write_reg(REG_IER, 0);
        self.write_reg(REG_MCR, (MCR::DTR::SET + MCR::RTS::SET).value);
        // Enable FIFOs without clearing them so buffered bytes are not lost.
        self.write_reg(REG_FCR, FCR::FIFO_EN::SET.value);
        self.write_reg(REG_LCR, LCR::WLS.val(3).value);
        self.setbrg();

        Ok(())
    }

    /// Initialise a PC-compatible SuperIO UART: runs [`Self::init`], clears
    /// both FIFOs, and asserts OUT2 to gate the legacy 16550 interrupt output.
    pub fn init_pc_superio(&mut self) -> Result<(), DeviceError> {
        self.init()?;
        self.write_reg(
            REG_FCR,
            (FCR::FIFO_EN::SET + FCR::RX_RST::SET + FCR::TX_RST::SET).value,
        );
        self.write_reg(
            REG_MCR,
            (MCR::DTR::SET + MCR::RTS::SET + MCR::OUT2::SET).value,
        );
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
}

impl Console for Ns16550 {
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

    fn write_byte(&self, byte: u8) -> Result<(), ServiceError> {
        // Wait for THR empty with a bounded spin so a missing dock/SuperIO
        // cannot wedge the firmware; write the byte even if the timeout expires.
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
        // Bounded spin waiting for TEMT (shift register + holding register empty).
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
