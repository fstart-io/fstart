//! Common SPIBAR registers for ICH8 and later Intel southbridges.

use core::ops::Range;
use fstart_core::mmio::{MmioReadOnly, MmioReadWrite};
use fstart_core::services::ServiceError::{self, HardwareError, InvalidParam};
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::{register_bitfields, register_structs};

register_bitfields![u8,
    /// SPIBAR + 0x90, Fast SPI + 0xa0 (8 bits): software sequencer status.
    pub SSFS [
        SCIP OFFSET(0) NUMBITS(1) []
    ]
];

register_bitfields![u16,
    /// SPIBAR + 0x04 (16 bits): hardware sequencer status.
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
    /// SPIBAR + 0x50 (32 bits): BIOS master access to descriptor region 1.
    pub FRAP [
        BIOS_READ OFFSET(1) NUMBITS(1) [],
        BIOS_WRITE OFFSET(9) NUMBITS(1) []
    ],
    /// SPIBAR + 0x54..0x64 (32 bits): descriptor region bounds.
    pub FREG [
        BASE OFFSET(0) NUMBITS(13) [],
        LIMIT OFFSET(16) NUMBITS(13) []
    ],
    /// SPIBAR + 0x74..0x84, Fast SPI + 0x84..0x98 (32 bits): inclusive
    /// 4 KiB pages. The upper two page bits are reserved before Fast SPI.
    pub PR [
        BASE OFFSET(0) NUMBITS(15) [],
        RPE OFFSET(15) NUMBITS(1) [],
        LIMIT OFFSET(16) NUMBITS(15) [],
        WPE OFFSET(31) NUMBITS(1) []
    ],
    /// SPIBAR + 0xa0 (32 bits): lowest software sequencing address.
    pub BBAR [
        BASE OFFSET(8) NUMBITS(16) []
    ],
    /// SPIBAR + 0xc4 and 0xc8 (32 bits): component capabilities.
    pub VSCC [
        LOCK OFFSET(23) NUMBITS(1) []
    ]
];

register_structs! {
    pub SpiRegs {
        (0x00 => pub bfpr: MmioReadOnly<u32>),
        (0x04 => pub hsfs: MmioReadWrite<u16, HSFS::Register>),
        (0x06 => pub hsfc: MmioReadWrite<u16>),
        (0x08 => pub faddr: MmioReadWrite<u32>),
        (0x0c => _reserved0),
        (0x10 => pub fdata: [MmioReadWrite<u32>; 16]),
        (0x50 => pub frap: MmioReadOnly<u32, FRAP::Register>),
        (0x54 => pub freg: [MmioReadOnly<u32, FREG::Register>; 5]),
        (0x68 => _reserved1),
        (0x74 => pub pr: [MmioReadWrite<u32, PR::Register>; 5]),
        (0x88 => _reserved2),
        (0x90 => pub ssfs: MmioReadWrite<u8, SSFS::Register>),
        (0x91 => pub ssfc: [MmioReadWrite<u8>; 3]),
        (0x94 => pub preop: MmioReadWrite<u16>),
        (0x96 => pub optype: MmioReadWrite<u16>),
        (0x98 => pub opmenu: [MmioReadWrite<u8>; 8]),
        (0xa0 => pub bbar: MmioReadOnly<u32, BBAR::Register>),
        (0xa4 => _reserved3),
        (0xb0 => pub fdoc: MmioReadWrite<u32>),
        (0xb4 => pub fdod: MmioReadOnly<u32>),
        (0xb8 => _reserved4),
        (0xc0 => pub afc: MmioReadWrite<u32>),
        (0xc4 => pub lvscc: MmioReadWrite<u32, VSCC::Register>),
        (0xc8 => pub uvscc: MmioReadWrite<u32, VSCC::Register>),
        (0xcc => _reserved5),
        (0xf0 => pub soft_reset_lock: MmioReadWrite<u32>),
        (0xf4 => pub soft_reset_ctrl: MmioReadWrite<u32>),
        (0xf8 => pub soft_reset_data: MmioReadWrite<u32>),
        (0xfc => _reserved6),
        (0x200 => @END),
    }
}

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
    fn optype(&self) -> u16 {
        self.ops
            .iter()
            .enumerate()
            .fold(0, |types, (i, (_, kind))| {
                types | ((*kind as u16) << (2 * i))
            })
    }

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

/// Only the trusted stage may program the controller. A later stage must
/// observe the lock that the trusted stage left in place.
#[derive(Clone, Copy)]
pub(crate) enum ProtectionAction {
    Install,
    Verify,
}

/// The exact range that must read back after controller lockdown.
pub(crate) struct ProtectedRange<'a> {
    register: &'a MmioReadWrite<u32, PR::Register>,
    value: u32,
}

/// The controller checks the command address, not the footprint of a 64 KiB
/// block erase. Never let a permitted erase straddle the protected boundary.
fn protection_word(bios: &Range<u32>, ro: &Range<u32>) -> Result<u32, ServiceError> {
    if ro.is_empty()
        || ro == bios
        || bios.start == 0
        || !bios.start.is_multiple_of(4096)
        || !bios.end.is_multiple_of(4096)
        || bios.end > 0x1000000
        || ro.start < bios.start
        || ro.end > bios.end
        || !ro.start.is_multiple_of(0x10000)
        || !ro.end.is_multiple_of(0x10000)
    {
        return Err(InvalidParam);
    }
    Ok((PR::BASE.val(ro.start >> 12) + PR::LIMIT.val((ro.end - 1) >> 12) + PR::WPE::SET).value)
}

impl<'a> ProtectedRange<'a> {
    /// Preserve existing protection outside the BIOS region. Within it, only
    /// an exact write-only lock is compatible with the requested split.
    pub(crate) fn prepare(
        action: ProtectionAction,
        bios: Range<u32>,
        ro: Range<u32>,
        descriptor: u32,
        access: &MmioReadOnly<u32, FRAP::Register>,
        ranges: &'a [MmioReadWrite<u32, PR::Register>],
        locked: bool,
    ) -> Result<Self, ServiceError> {
        let value = protection_word(&bios, &ro)?;
        let expected = FREG::BASE.val(bios.start >> 12) + FREG::LIMIT.val((bios.end - 1) >> 12);
        if matches!(action, ProtectionAction::Verify) && !locked
            || descriptor != expected.value
            || access.get() == u32::MAX
            || !access.matches_all(FRAP::BIOS_READ::SET + FRAP::BIOS_WRITE::SET)
        {
            return Err(HardwareError);
        }
        for range in ranges {
            let pr = range.extract();
            if pr.get() == value || !pr.any_matching_bits_set(PR::WPE::SET + PR::RPE::SET) {
                continue;
            }
            let first = pr.read(PR::BASE) << 12;
            let end = (pr.read(PR::LIMIT) + 1) << 12;
            if pr.get() == u32::MAX || first >= end || (first < bios.end && end > bios.start) {
                return Err(HardwareError);
            }
        }
        // PR0..2 are always covered by FLOCKDN. Do not rely on the optional
        // PR3/4 lock or allocate the separate GbE register on Fast SPI.
        let candidates = &ranges[..3];
        let register = if let Some(active) = candidates.iter().find(|r| r.get() == value) {
            active
        } else {
            if locked {
                return Err(HardwareError);
            }
            let free = candidates
                .iter()
                .find(|r| r.get() == 0)
                .ok_or(HardwareError)?;
            free.set(value);
            free
        };
        let protection = Self { register, value };
        protection.verify()?;
        Ok(protection)
    }

    pub(crate) fn verify(&self) -> Result<(), ServiceError> {
        if self.register.get() != self.value {
            return Err(HardwareError);
        }
        Ok(())
    }
}

impl SpiRegs {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    pub(super) fn protect_ro(
        &self,
        action: ProtectionAction,
        bios: Range<u32>,
        ro: Range<u32>,
        chipset: rflasher_internal::chipset::IchChipset,
    ) -> Result<(), ServiceError> {
        use rflasher_internal::chipset::IchChipset;
        if !self.hsfs.matches_all(HSFS::FDV::SET + HSFS::SCIP::CLEAR)
            || self.ssfs.is_set(SSFS::SCIP)
            || (!matches!(chipset, IchChipset::Ich8 | IchChipset::BayTrail)
                && (self.bbar.read(BBAR::BASE) << 8) > bios.start)
        {
            return Err(HardwareError);
        }
        let locked = self.locked();
        let range = ProtectedRange::prepare(
            action,
            bios,
            ro,
            self.freg[1].get(),
            &self.frap,
            &self.pr,
            locked,
        )?;
        // FLOCKDN also freezes the menu. Leave the address-bearing program and
        // erase commands available outside RO, never a whole-chip erase.
        let menu = &SwseqConfig::DEFAULT;
        if !locked {
            self.finalize_ops(menu);
            self.lock();
        }
        if !self
            .hsfs
            .matches_all(HSFS::FDV::SET + HSFS::SCIP::CLEAR + HSFS::FLOCKDN::SET)
            || self.preop.get() != u16::from_le_bytes(menu.prefixes)
            || self.optype.get() != menu.optype()
            || self
                .opmenu
                .iter()
                .zip(menu.ops)
                .any(|(reg, (opcode, _))| reg.get() != opcode)
        {
            return Err(HardwareError);
        }
        range.verify()
    }

    /// Whether `FLOCKDN` froze the configuration.
    #[must_use]
    pub fn locked(&self) -> bool {
        self.hsfs.is_set(HSFS::FLOCKDN)
    }

    /// coreboot `spi_finalize_ops`: program the software-sequencing opcode
    /// menu the OS may use once the controller is locked.
    pub fn finalize_ops(&self, config: &SwseqConfig) {
        if self.locked() {
            return;
        }
        self.preop.set(u16::from_le_bytes(config.prefixes));
        for (reg, (opcode, _)) in self.opmenu.iter().zip(config.ops) {
            reg.set(opcode);
        }
        self.optype.set(config.optype());
    }

    /// Program the vendor component capabilities and lock them.
    pub fn set_vscc(&self, upper: u32, lower: u32) {
        if upper != 0 {
            self.uvscc.set(upper);
        }
        if lower != 0 {
            self.lvscc.set(lower);
        }
        if upper != 0 || lower != 0 {
            self.lvscc.modify(VSCC::LOCK::SET);
        }
    }

    /// Set `FLOCKDN`. The other writable bits of HSFS are write-1-to-clear.
    pub fn lock(&self) {
        self.hsfs.write(HSFS::FLOCKDN::SET);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protects_physical_pages_without_sharing_an_erase_block_with_slots() {
        // MinnowBoard MAX maps the upper 4 MiB of an 8 MiB part as BIOS.
        let bios = 0x400000..0x800000;
        let ro = 0x780000..bios.end;
        let word = protection_word(&bios, &ro).unwrap();
        assert_eq!(word, 0x87ff_0780);
        for invalid in [
            bios.clone(),
            ro.start..ro.start,
            0x380000..0x400000,
            ro.start..0x810000,
            ro.start + 4096..ro.end,
            ro.start..ro.end - 4096,
        ] {
            assert_eq!(protection_word(&bios, &invalid), Err(InvalidParam));
        }
    }
}
