//! ICH9-and-later SPI controller register block (RCBA + 0x3800 on ICH9 and
//! the 6/7-series PCH): the software-sequencing opcode menu, the vendor
//! component capabilities and the lockdown (coreboot
//! `southbridge/intel/common/spi.c`). Flash access itself is [`super::spi`].

use fstart_core::mmio::{MmioReadOnly, MmioReadWrite};
use fstart_core::services::ServiceError;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::{register_bitfields, register_structs};

register_bitfields![u16,
    /// SPI `HSFS` (SPIBAR + 0x04, 16 bits): hardware sequencing flash status.
    pub HSFS [
        FDONE OFFSET(0) NUMBITS(1) [],
        FCERR OFFSET(1) NUMBITS(1) [],
        AEL OFFSET(2) NUMBITS(1) [],
        BERASE OFFSET(3) NUMBITS(2) [
            Bytes256 = 0,
            KiB4 = 1,
            KiB8 = 2,
            KiB64 = 3
        ],
        SCIP OFFSET(5) NUMBITS(1) [],
        FDOPSS OFFSET(13) NUMBITS(1) [],
        FDV OFFSET(14) NUMBITS(1) [],
        FLOCKDN OFFSET(15) NUMBITS(1) []
    ],
    /// SPI `HSFC` (SPIBAR + 0x06, 16 bits): hardware sequencing flash control.
    pub HSFC [
        FGO OFFSET(0) NUMBITS(1) [],
        FCYCLE OFFSET(1) NUMBITS(2) [
            Read = 0,
            Write = 2,
            Erase = 3
        ],
        FDBC OFFSET(8) NUMBITS(6) []
    ]
];

register_bitfields![u32,
    /// SPI `FRAP` (SPIBAR + 0x50, 32 bits): flash regions access permissions.
    pub FRAP [
        BRRA OFFSET(0) NUMBITS(8) [],
        BRWA OFFSET(8) NUMBITS(8) [],
        BMRAG OFFSET(16) NUMBITS(8) [],
        BMWAG OFFSET(24) NUMBITS(8) []
    ],
    /// SPI `FREGn` (SPIBAR + 0x54..0x68, 32 bits): flash region base/limit.
    pub FREG [
        BASE OFFSET(0) NUMBITS(13) [],
        LIMIT OFFSET(16) NUMBITS(13) []
    ],
    /// SPI `PRn` (SPIBAR + 0x74..0x88, 32 bits): protected flash range.
    pub PR [
        BASE OFFSET(0) NUMBITS(13) [],
        RPE OFFSET(15) NUMBITS(1) [],
        LIMIT OFFSET(16) NUMBITS(13) [],
        WPE OFFSET(31) NUMBITS(1) []
    ],
    /// SPI `LVSCC`/`UVSCC` (SPIBAR + 0xc4/0xc8, 32 bits): vendor capabilities.
    pub VSCC [
        LOCK OFFSET(23) NUMBITS(1) []
    ]
];

register_structs! {
    /// The SPI controller registers.
    pub SpiRegs {
        (0x00 => pub bfpr: MmioReadOnly<u32>),
        (0x04 => pub hsfs: MmioReadWrite<u16, HSFS::Register>),
        (0x06 => pub hsfc: MmioReadWrite<u16, HSFC::Register>),
        (0x08 => pub faddr: MmioReadWrite<u32>),
        (0x0c => _reserved0),
        (0x10 => pub fdata: [MmioReadWrite<u32>; 16]),
        (0x50 => pub frap: MmioReadWrite<u32, FRAP::Register>),
        (0x54 => pub freg: [MmioReadOnly<u32, FREG::Register>; 5]),
        (0x68 => _reserved1),
        (0x74 => pub pr: [MmioReadWrite<u32, PR::Register>; 5]),
        (0x88 => _reserved2),
        (0x90 => pub ssfs: MmioReadWrite<u8>),
        (0x91 => pub ssfc: [MmioReadWrite<u8>; 3]),
        (0x94 => pub preop: MmioReadWrite<u16>),
        (0x96 => pub optype: MmioReadWrite<u16>),
        (0x98 => pub opmenu: [MmioReadWrite<u8>; 8]),
        (0xa0 => _reserved3),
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

impl SpiRegs {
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
        self.preop
            .set(u16::from(config.prefixes[0]) | u16::from(config.prefixes[1]) << 8);
        let mut optype = 0u16;
        for (i, (opcode, kind)) in config.ops.iter().enumerate() {
            optype |= (*kind as u16) << (2 * i);
            self.opmenu[i].set(*opcode);
        }
        self.optype.set(optype);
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

    /// Set `FLOCKDN`.
    pub fn lock(&self) {
        self.hsfs.modify(HSFS::FLOCKDN::SET);
    }

    /// Encode a `PRn` register value for `[base, base + size)`.
    ///
    /// Both `base` and `size` must be 4 KiB-aligned, `size` non-zero, and the
    /// inclusive 4 KiB limit must fit in 13 bits (32 MiB max).
    pub fn encode_pr(
        base: u32,
        size: u32,
        read_protect: bool,
        write_protect: bool,
    ) -> Result<u32, ServiceError> {
        if size == 0 || !base.is_multiple_of(4096) || !size.is_multiple_of(4096) {
            return Err(ServiceError::InvalidParam);
        }
        let end = base.checked_add(size).ok_or(ServiceError::InvalidParam)?;
        let base_4k = base >> 12;
        let limit_4k = (end - 1) >> 12;
        if base_4k > 0x1fff || limit_4k > 0x1fff || base_4k > limit_4k {
            return Err(ServiceError::InvalidParam);
        }
        let mut reg = PR::BASE.val(base_4k) + PR::LIMIT.val(limit_4k);
        if read_protect {
            reg += PR::RPE::SET;
        }
        if write_protect {
            reg += PR::WPE::SET;
        }
        Ok(reg.value)
    }

    /// Program `PR[index]` and verify the hardware latched the exact value.
    pub fn set_protected_range(
        &self,
        index: usize,
        base: u32,
        size: u32,
        read_protect: bool,
        write_protect: bool,
    ) -> Result<(), ServiceError> {
        let pr = self.pr.get(index).ok_or(ServiceError::InvalidParam)?;
        if self.locked() {
            return Err(ServiceError::NotSupported);
        }
        let encoded = Self::encode_pr(base, size, read_protect, write_protect)?;
        pr.set(encoded);
        if pr.get() != encoded {
            return Err(ServiceError::HardwareError);
        }
        Ok(())
    }

    /// Maximum flash address representable in the 25-bit ICH9+ `FADDR` register (32 MiB).
    pub const MAX_HWSEQ_ADDR: u32 = 1 << 25;

    /// Decode `FREG[region]` as `(base_offset, size)` in bytes when populated (`base <= limit`).
    #[must_use]
    pub fn freg_range(&self, region: usize) -> Option<(u32, u32)> {
        let freg = self.freg.get(region)?.extract();
        let base_4k = freg.read(FREG::BASE);
        let limit_4k = freg.read(FREG::LIMIT);
        if base_4k > limit_4k {
            return None;
        }
        let base = base_4k << 12;
        let size = (limit_4k - base_4k + 1) << 12;
        Some((base, size))
    }

    /// Whether `FRAP.BRWA` grants the BIOS master write access to `region` (0 = IFD, 2 = ME/TXE).
    #[must_use]
    pub fn bios_can_write_region(&self, region: usize) -> bool {
        region < 8 && (self.frap.read(FRAP::BRWA) & (1 << region)) != 0
    }

    /// Wait for any in-flight hardware-sequencing SPI cycle to finish.
    #[inline(never)]
    fn wait_hwseq_idle(&self) -> Result<(), ServiceError> {
        const POLL_LIMIT: u32 = 20_000_000;
        let mut spins = 0u32;
        while self.hsfs.is_set(HSFS::SCIP) {
            spins += 1;
            if spins >= POLL_LIMIT {
                return Err(ServiceError::Timeout);
            }
            core::hint::spin_loop();
        }
        Ok(())
    }

    /// Execute a single hardware-sequencing SPI cycle (up to 64 bytes).
    ///
    /// Kept small and `#[inline(never)]` so XIP callers running with BIOS WP
    /// caching hold the poll loop in L1i (Silvermont NEM forbids CAR code execution).
    #[inline(never)]
    fn hwseq_cycle(
        &self,
        addr: u32,
        cycle: tock_registers::fields::FieldValue<u16, HSFC::Register>,
        byte_len: usize,
        write_buf: Option<&[u8]>,
        read_buf: Option<&mut [u8]>,
    ) -> Result<(), ServiceError> {
        const POLL_LIMIT: u32 = 20_000_000;
        let end = addr
            .checked_add(byte_len as u32)
            .ok_or(ServiceError::InvalidParam)?;
        if addr >= Self::MAX_HWSEQ_ADDR || end > Self::MAX_HWSEQ_ADDR {
            return Err(ServiceError::InvalidParam);
        }
        if !self.hsfs.is_set(HSFS::FDV) {
            return Err(ServiceError::NotSupported);
        }
        self.wait_hwseq_idle()?;
        // Clear RW1C status bits before starting the cycle.
        self.hsfs
            .write(HSFS::FDONE::SET + HSFS::FCERR::SET + HSFS::AEL::SET);
        if let Some(src) = write_buf {
            for (idx, chunk) in src.chunks(4).enumerate() {
                let mut buf = [0u8; 4];
                buf[..chunk.len()].copy_from_slice(chunk);
                self.fdata[idx].set(u32::from_le_bytes(buf));
            }
        }
        self.faddr.set(addr);
        let fdbc = byte_len.saturating_sub(1) as u16;
        self.hsfc
            .write(HSFC::FGO::SET + cycle + HSFC::FDBC.val(fdbc));
        let mut spins = 0u32;
        loop {
            let status = self.hsfs.extract();
            if status.is_set(HSFS::FCERR) || status.is_set(HSFS::AEL) {
                self.hsfs
                    .write(HSFS::FDONE::SET + HSFS::FCERR::SET + HSFS::AEL::SET);
                return Err(ServiceError::HardwareError);
            }
            if status.is_set(HSFS::FDONE) {
                break;
            }
            spins += 1;
            if spins >= POLL_LIMIT {
                return Err(ServiceError::Timeout);
            }
            core::hint::spin_loop();
        }
        if let Some(dst) = read_buf {
            for (idx, chunk) in dst.chunks_mut(4).enumerate() {
                let bytes = self.fdata[idx].get().to_le_bytes();
                chunk.copy_from_slice(&bytes[..chunk.len()]);
            }
        }
        self.hsfs.write(HSFS::FDONE::SET);
        Ok(())
    }

    /// Hardware-sequencing read of `dst.len()` bytes starting at `addr`.
    pub fn hwseq_read(&self, mut addr: u32, mut dst: &mut [u8]) -> Result<(), ServiceError> {
        while !dst.is_empty() {
            let chunk = dst.len().min(64);
            let (head, tail) = dst.split_at_mut(chunk);
            self.hwseq_cycle(addr, HSFC::FCYCLE::Read, chunk, None, Some(head))?;
            addr = addr
                .checked_add(chunk as u32)
                .ok_or(ServiceError::InvalidParam)?;
            dst = tail;
        }
        Ok(())
    }

    /// Hardware-sequencing program of `src` starting at `addr` (respecting 64-byte chunks).
    pub fn hwseq_program(&self, mut addr: u32, mut src: &[u8]) -> Result<(), ServiceError> {
        while !src.is_empty() {
            let page_rem = 256 - (addr as usize & 0xff);
            let chunk = src.len().min(64).min(page_rem);
            let (head, tail) = src.split_at(chunk);
            self.hwseq_cycle(addr, HSFC::FCYCLE::Write, chunk, Some(head), None)?;
            addr = addr
                .checked_add(chunk as u32)
                .ok_or(ServiceError::InvalidParam)?;
            src = tail;
        }
        Ok(())
    }

    /// Hardware-sequencing 4 KiB sector erase at `addr`.
    ///
    /// Loads `FADDR` *before* checking `HSFS.BERASE` because pre-PCH100
    /// controllers report the erase granularity of the partition currently
    /// addressed by `FADDR`.
    pub fn hwseq_erase_4k(&self, addr: u32) -> Result<(), ServiceError> {
        let end = addr.checked_add(4096).ok_or(ServiceError::InvalidParam)?;
        if !addr.is_multiple_of(4096) || end > Self::MAX_HWSEQ_ADDR {
            return Err(ServiceError::InvalidParam);
        }
        if !self.hsfs.is_set(HSFS::FDV) {
            return Err(ServiceError::NotSupported);
        }
        self.wait_hwseq_idle()?;
        self.faddr.set(addr);
        if self.hsfs.read_as_enum(HSFS::BERASE) != Some(HSFS::BERASE::Value::KiB4) {
            return Err(ServiceError::NotSupported);
        }
        self.hwseq_cycle(addr, HSFC::FCYCLE::Erase, 0, None, None)
    }
}

register_bitfields![u16,
    /// PCH100+ SPI `HSFS` (SPIBAR + 0x04, 16 bits): hardware sequencing flash status.
    pub PCH100_HSFS [
        FDONE OFFSET(0) NUMBITS(1) [],
        FCERR OFFSET(1) NUMBITS(1) [],
        AEL OFFSET(2) NUMBITS(1) [],
        SCIP OFFSET(5) NUMBITS(1) [],
        WRSDIS OFFSET(11) NUMBITS(1) [],
        PRR34_LOCKDN OFFSET(12) NUMBITS(1) [],
        FDOPSS OFFSET(13) NUMBITS(1) [],
        FDV OFFSET(14) NUMBITS(1) [],
        FLOCKDN OFFSET(15) NUMBITS(1) []
    ],
    /// PCH100+ SPI `HSFC` (SPIBAR + 0x06, 16 bits): hardware sequencing flash control.
    pub PCH100_HSFC [
        FGO OFFSET(0) NUMBITS(1) [],
        FCYCLE OFFSET(1) NUMBITS(4) [
            Read = 0,
            Write = 2,
            Erase4K = 3,
            Erase64K = 4
        ],
        FDBC OFFSET(8) NUMBITS(6) []
    ]
];

register_bitfields![u32,
    /// PCH100+ SPI `DLOCK` (SPIBAR + 0x0c, 32 bits): discrete lock bits for `PR0..PR4`.
    pub PCH100_DLOCK [
        PR0LOCKDN OFFSET(8) NUMBITS(1) [],
        PR1LOCKDN OFFSET(9) NUMBITS(1) [],
        PR2LOCKDN OFFSET(10) NUMBITS(1) [],
        PR3LOCKDN OFFSET(11) NUMBITS(1) [],
        PR4LOCKDN OFFSET(12) NUMBITS(1) [],
        PR_ALL OFFSET(8) NUMBITS(5) []
    ],
    /// PCH100+ SPI `FREGn` (SPIBAR + 0x54..0x6c, 32 bits): 15-bit 4 KiB base/limit.
    pub PCH100_FREG [
        BASE OFFSET(0) NUMBITS(15) [],
        LIMIT OFFSET(16) NUMBITS(15) []
    ],
    /// PCH100+ SPI `FPRn` (SPIBAR + 0x84..0x98, 32 bits): protected flash range.
    pub PCH100_PR [
        BASE OFFSET(0) NUMBITS(15) [],
        RPE OFFSET(15) NUMBITS(1) [],
        LIMIT OFFSET(16) NUMBITS(15) [],
        WPE OFFSET(31) NUMBITS(1) []
    ]
];

register_structs! {
    /// 100-series (Sunrise Point) and later PCH SPI controller register block
    /// (PCI `00:1f.5` BAR0).
    pub Pch100SpiRegs {
        (0x00 => pub bfpr: MmioReadOnly<u32>),
        (0x04 => pub hsfs: MmioReadWrite<u16, PCH100_HSFS::Register>),
        (0x06 => pub hsfc: MmioReadWrite<u16, PCH100_HSFC::Register>),
        (0x08 => pub faddr: MmioReadWrite<u32>),
        (0x0c => pub dlock: MmioReadWrite<u32, PCH100_DLOCK::Register>),
        (0x10 => pub fdata: [MmioReadWrite<u32>; 16]),
        (0x50 => pub frap: MmioReadWrite<u32, FRAP::Register>),
        (0x54 => pub freg: [MmioReadOnly<u32, PCH100_FREG::Register>; 6]),
        (0x6c => _reserved0),
        (0x84 => pub pr: [MmioReadWrite<u32, PCH100_PR::Register>; 5]),
        (0x98 => _reserved1),
        (0x200 => @END),
    }
}

impl Pch100SpiRegs {
    /// Maximum flash address representable in the 27-bit PCH100+ `FADDR` register (128 MiB).
    pub const MAX_HWSEQ_ADDR: u32 = 1 << 27;

    /// Whether `FLOCKDN` froze the SPI configuration.
    #[must_use]
    pub fn locked(&self) -> bool {
        self.hsfs.is_set(PCH100_HSFS::FLOCKDN)
    }

    /// Whether `FPR[index]` is locked via `DLOCK` or `FLOCKDN`.
    #[must_use]
    pub fn pr_locked(&self, index: usize) -> bool {
        index >= 5 || self.locked() || (self.dlock.read(PCH100_DLOCK::PR_ALL) & (1 << index)) != 0
    }

    /// Latch `DLOCK.PR_ALL` + `HSFS.FLOCKDN` + `HSFS.PRR34_LOCKDN` without
    /// clobbering existing lock bits such as `WRSDIS`.
    pub fn lock(&self) {
        self.dlock.modify(PCH100_DLOCK::PR_ALL.val(0x1f));
        // Clear RW1C status bits before setting lock bits.
        self.hsfs
            .write(PCH100_HSFS::FDONE::SET + PCH100_HSFS::FCERR::SET + PCH100_HSFS::AEL::SET);
        self.hsfs
            .modify(PCH100_HSFS::FLOCKDN::SET + PCH100_HSFS::PRR34_LOCKDN::SET);
    }

    /// Encode a PCH100 `FPRn` register value for `[base, base + size)` (15-bit 4 KiB pages, 128 MiB max).
    pub fn encode_pr(
        base: u32,
        size: u32,
        read_protect: bool,
        write_protect: bool,
    ) -> Result<u32, ServiceError> {
        if size == 0 || !base.is_multiple_of(4096) || !size.is_multiple_of(4096) {
            return Err(ServiceError::InvalidParam);
        }
        let end = base.checked_add(size).ok_or(ServiceError::InvalidParam)?;
        let base_4k = base >> 12;
        let limit_4k = (end - 1) >> 12;
        if base_4k > 0x7fff || limit_4k > 0x7fff || base_4k > limit_4k {
            return Err(ServiceError::InvalidParam);
        }
        let mut reg = PCH100_PR::BASE.val(base_4k) + PCH100_PR::LIMIT.val(limit_4k);
        if read_protect {
            reg += PCH100_PR::RPE::SET;
        }
        if write_protect {
            reg += PCH100_PR::WPE::SET;
        }
        Ok(reg.value)
    }

    /// Program `FPR[index]` and verify hardware readback.
    pub fn set_protected_range(
        &self,
        index: usize,
        base: u32,
        size: u32,
        read_protect: bool,
        write_protect: bool,
    ) -> Result<(), ServiceError> {
        let pr = self.pr.get(index).ok_or(ServiceError::InvalidParam)?;
        if self.pr_locked(index) {
            return Err(ServiceError::NotSupported);
        }
        let encoded = Self::encode_pr(base, size, read_protect, write_protect)?;
        pr.set(encoded);
        if pr.get() != encoded {
            return Err(ServiceError::HardwareError);
        }
        Ok(())
    }

    /// Decode `FREG[region]` as `(base_offset, size)` in bytes when populated (`base <= limit`).
    #[must_use]
    pub fn freg_range(&self, region: usize) -> Option<(u32, u32)> {
        let freg = self.freg.get(region)?.extract();
        let base_4k = freg.read(PCH100_FREG::BASE);
        let limit_4k = freg.read(PCH100_FREG::LIMIT);
        if base_4k > limit_4k {
            return None;
        }
        let base = base_4k << 12;
        let size = (limit_4k - base_4k + 1) << 12;
        Some((base, size))
    }

    /// Whether `FRAP.BRWA` grants the BIOS master write access to `region`.
    #[must_use]
    pub fn bios_can_write_region(&self, region: usize) -> bool {
        region < 8 && (self.frap.read(FRAP::BRWA) & (1 << region)) != 0
    }

    #[inline(never)]
    fn wait_hwseq_idle(&self) -> Result<(), ServiceError> {
        const POLL_LIMIT: u32 = 20_000_000;
        let mut spins = 0u32;
        while self.hsfs.is_set(PCH100_HSFS::SCIP) {
            spins += 1;
            if spins >= POLL_LIMIT {
                return Err(ServiceError::Timeout);
            }
            core::hint::spin_loop();
        }
        Ok(())
    }

    #[inline(never)]
    fn hwseq_cycle(
        &self,
        addr: u32,
        cycle: tock_registers::fields::FieldValue<u16, PCH100_HSFC::Register>,
        byte_len: usize,
        write_buf: Option<&[u8]>,
        read_buf: Option<&mut [u8]>,
    ) -> Result<(), ServiceError> {
        const POLL_LIMIT: u32 = 20_000_000;
        let end = addr
            .checked_add(byte_len as u32)
            .ok_or(ServiceError::InvalidParam)?;
        if addr >= Self::MAX_HWSEQ_ADDR || end > Self::MAX_HWSEQ_ADDR {
            return Err(ServiceError::InvalidParam);
        }
        if !self.hsfs.is_set(PCH100_HSFS::FDV) {
            return Err(ServiceError::NotSupported);
        }
        self.wait_hwseq_idle()?;
        self.hsfs
            .write(PCH100_HSFS::FDONE::SET + PCH100_HSFS::FCERR::SET + PCH100_HSFS::AEL::SET);
        if let Some(src) = write_buf {
            for (idx, chunk) in src.chunks(4).enumerate() {
                let mut buf = [0u8; 4];
                buf[..chunk.len()].copy_from_slice(chunk);
                self.fdata[idx].set(u32::from_le_bytes(buf));
            }
        }
        self.faddr.set(addr);
        let fdbc = byte_len.saturating_sub(1) as u16;
        self.hsfc
            .write(PCH100_HSFC::FGO::SET + cycle + PCH100_HSFC::FDBC.val(fdbc));
        let mut spins = 0u32;
        loop {
            let status = self.hsfs.extract();
            if status.is_set(PCH100_HSFS::FCERR) || status.is_set(PCH100_HSFS::AEL) {
                self.hsfs.write(
                    PCH100_HSFS::FDONE::SET + PCH100_HSFS::FCERR::SET + PCH100_HSFS::AEL::SET,
                );
                return Err(ServiceError::HardwareError);
            }
            if status.is_set(PCH100_HSFS::FDONE) {
                break;
            }
            spins += 1;
            if spins >= POLL_LIMIT {
                return Err(ServiceError::Timeout);
            }
            core::hint::spin_loop();
        }
        if let Some(dst) = read_buf {
            for (idx, chunk) in dst.chunks_mut(4).enumerate() {
                let bytes = self.fdata[idx].get().to_le_bytes();
                chunk.copy_from_slice(&bytes[..chunk.len()]);
            }
        }
        self.hsfs.write(PCH100_HSFS::FDONE::SET);
        Ok(())
    }

    /// Hardware-sequencing read of `dst.len()` bytes starting at `addr`.
    pub fn hwseq_read(&self, mut addr: u32, mut dst: &mut [u8]) -> Result<(), ServiceError> {
        while !dst.is_empty() {
            let chunk = dst.len().min(64);
            let (head, tail) = dst.split_at_mut(chunk);
            self.hwseq_cycle(addr, PCH100_HSFC::FCYCLE::Read, chunk, None, Some(head))?;
            addr = addr
                .checked_add(chunk as u32)
                .ok_or(ServiceError::InvalidParam)?;
            dst = tail;
        }
        Ok(())
    }

    /// Hardware-sequencing program of `src` starting at `addr` (respecting 64-byte chunks and 256-byte pages).
    pub fn hwseq_program(&self, mut addr: u32, mut src: &[u8]) -> Result<(), ServiceError> {
        while !src.is_empty() {
            let page_rem = 256 - (addr as usize & 0xff);
            let chunk = src.len().min(64).min(page_rem);
            let (head, tail) = src.split_at(chunk);
            self.hwseq_cycle(addr, PCH100_HSFC::FCYCLE::Write, chunk, Some(head), None)?;
            addr = addr
                .checked_add(chunk as u32)
                .ok_or(ServiceError::InvalidParam)?;
            src = tail;
        }
        Ok(())
    }

    /// Hardware-sequencing 4 KiB sector erase at `addr`.
    pub fn hwseq_erase_4k(&self, addr: u32) -> Result<(), ServiceError> {
        let end = addr.checked_add(4096).ok_or(ServiceError::InvalidParam)?;
        if !addr.is_multiple_of(4096) || end > Self::MAX_HWSEQ_ADDR {
            return Err(ServiceError::InvalidParam);
        }
        self.hwseq_cycle(addr, PCH100_HSFC::FCYCLE::Erase4K, 0, None, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_pr_validates_alignment_and_encodes_inclusive_4k_limit() {
        let val = SpiRegs::encode_pr(0x0040_0000, 0x0010_0000, false, true).unwrap();
        assert_eq!(val & 0x1fff, 0x400);
        assert_eq!((val >> 16) & 0x1fff, 0x4ff);
        assert_eq!((val >> 31) & 1, 1);
        assert_eq!((val >> 15) & 1, 0);

        assert!(SpiRegs::encode_pr(0x0040_0000, 0, false, true).is_err());
        assert!(SpiRegs::encode_pr(0x0040_0100, 0x1000, false, true).is_err());
        assert!(SpiRegs::encode_pr(0x0040_0000, 0x1800, false, true).is_err());
        assert!(SpiRegs::encode_pr(0x0200_0000, 0x1000, false, true).is_err());
    }

    #[test]
    fn pch100_encode_pr_supports_15bit_pages() {
        let val = Pch100SpiRegs::encode_pr(0x0060_0000, 0x00a0_0000, false, true).unwrap();
        assert_eq!(val & 0x7fff, 0x600);
        assert_eq!((val >> 16) & 0x7fff, 0xfff);
        assert_eq!((val >> 31) & 1, 1);
        assert_eq!((val >> 15) & 1, 0);

        assert!(Pch100SpiRegs::encode_pr(0x0800_0000, 0x1000, false, true).is_err());
    }
}
