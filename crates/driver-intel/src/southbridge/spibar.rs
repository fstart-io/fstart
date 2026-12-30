//! ICH9-and-later SPI controller register block (RCBA + 0x3800 on ICH9 and

use fstart_core::mmio::{MmioBus, RegisterArrayExt as _};
use tock_registers::{Read, Write, register_bitfields, register_map};

register_bitfields![u16,
    pub HSFS [
        FDONE OFFSET(0) NUMBITS(1) [],
        FCERR OFFSET(1) NUMBITS(1) [],
        AEL OFFSET(2) NUMBITS(1) [],
        SCIP OFFSET(5) NUMBITS(1) [],
        FDOPSS OFFSET(13) NUMBITS(1) [],
        FDV OFFSET(14) NUMBITS(1) [],
        FLOCKDN OFFSET(15) NUMBITS(1) []
    ]
];

register_bitfields![u32,
    pub FREG [
        BASE OFFSET(0) NUMBITS(13) [],
        LIMIT OFFSET(16) NUMBITS(13) []
    ],
    pub VSCC [
        LOCK OFFSET(23) NUMBITS(1) []
    ]
];

register_map! {
    #![bus(MmioBus)]
    pub spi_regs {
        0x00 => bfpr: u32 { Read },
        0x04 => hsfs: HSFS::Register { Read, Write },
        0x06 => hsfc: u16 { Read, Write },
        0x08 => faddr: u32 { Read, Write },
        0x0c => _,
        0x10 => fdata: [u32; 16] { Read, Write },
        0x50 => frap: u32 { Read, Write },
        0x54 => freg: [FREG::Register; 5] { Read },
        0x68 => _,
        0x74 => pr: [u32; 5] { Read, Write },
        0x88 => _,
        0x90 => ssfs: u8 { Read, Write },
        0x91 => ssfc: [u8; 3] { Read, Write },
        0x94 => preop: u16 { Read, Write },
        0x96 => optype: u16 { Read, Write },
        0x98 => opmenu: [u8; 8] { Read, Write },
        0xa0 => _,
        0xb0 => fdoc: u32 { Read, Write },
        0xb4 => fdod: u32 { Read },
        0xb8 => _,
        0xc0 => afc: u32 { Read, Write },
        0xc4 => lvscc: VSCC::Register { Read, Write },
        0xc8 => uvscc: VSCC::Register { Read, Write },
        0xcc => _,
        0xf0 => soft_reset_lock: u32 { Read, Write },
        0xf4 => soft_reset_ctrl: u32 { Read, Write },
        0xf8 => soft_reset_data: u32 { Read, Write },
        0xfc => _: 0x104,
    }
}
use spi_regs::Interface as _;

/// Software-sequencing opcode types (`OPTYPE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum OpType {
    ReadNoAddr = 0,
    WriteNoAddr = 1,
    ReadWithAddr = 2,
    WriteWithAddr = 3,
}

/// The software-sequencing configuration (coreboot `intel_swseq_spi_config`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwseqConfig {
    pub prefixes: [u8; 2],
    pub ops: [(u8, OpType); 8],
}

impl SwseqConfig {
    /// coreboot `spi_finalize_ops` defaults.
    pub const DEFAULT: Self = Self {
        prefixes: [0x06, 0x50],
        ops: [
            (0x01, OpType::WriteNoAddr),
            (0x02, OpType::WriteWithAddr),
            (0x03, OpType::ReadWithAddr),
            (0x05, OpType::ReadNoAddr),
            (0x20, OpType::WriteWithAddr),
            (0x9f, OpType::ReadNoAddr),
            (0xd8, OpType::WriteWithAddr),
            (0x0b, OpType::ReadWithAddr),
        ],
    };
}

/// Whether `FLOCKDN` froze the configuration.
#[must_use]
pub fn locked(spi: spi_regs::Real) -> bool {
    spi.hsfs().is_set(HSFS::FLOCKDN)
}

/// coreboot `spi_finalize_ops`: program the software-sequencing opcode
/// menu the OS may use once the controller is locked.
pub fn finalize_ops(spi: spi_regs::Real, config: &SwseqConfig) {
    if locked(spi) {
        return;
    }
    spi.preop()
        .set(u16::from(config.prefixes[0]) | u16::from(config.prefixes[1]) << 8);
    let mut optype = 0u16;
    for (i, (opcode, kind)) in config.ops.iter().enumerate() {
        optype |= (*kind as u16) << (2 * i);
        spi.opmenu().at(i).set(*opcode);
    }
    spi.optype().set(optype);
}

/// Program the vendor component capabilities and lock them.
pub fn set_vscc(spi: spi_regs::Real, upper: u32, lower: u32) {
    if upper != 0 {
        spi.uvscc().set(upper);
    }
    if lower != 0 {
        spi.lvscc().set(lower);
    }
    if upper != 0 || lower != 0 {
        spi.lvscc().modify(VSCC::LOCK::SET);
    }
}

/// Set `FLOCKDN`. The other writable bits of HSFS are write-1-to-clear.
pub fn lock(spi: spi_regs::Real) {
    spi.hsfs().write(HSFS::FLOCKDN::SET);
}
