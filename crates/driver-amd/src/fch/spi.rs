// SPDX-License-Identifier: MIT OR Apache-2.0
//! The SPI ROM controller (FCH::ITF::SPI at [`super::SPI_BASE`]) of every
//! FCH, the LPC ROM protect ranges, and a reserved flash region through its
//! command engine ([`flash`]).
//!
//! [`reset`] is PEI task af43, identical on all three SP3 generations at
//! the donor defaults (FCH_SP3 §3.1); speed and read mode are policy (§8,
//! Rome PCD 0xDB/0xDC/0xDD).
use super::{FchHw, HFP_SPI_BASE, SPI_BASE, lpc};
use crate::fch::Sp3;
use crate::window::{At, Window, update};
#[cfg(any(feature = "spi-flash", feature = "smm"))]
mod bus;
#[cfg(feature = "spi-flash")]
pub mod flash;
#[cfg(feature = "smm")]
pub mod smm;

use tock_registers::fields::FieldValue;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::register_bitfields;

/// The 4 KiB sector erase (opcode 0x20).
pub const ERASE_SIZE: u32 = 0x1000;
/// SPI100's 71-byte FIFO holds the opcode, four address bytes and a 64-byte chunk.
pub const PROGRAM_CHUNK: usize = 64;
pub const PAGE_SIZE: usize = 256;
const LIMIT_3BYTE: u32 = 16 << 20;

/// Legacy opcode addressing established by comparing SPI reads with the ROM window.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpiMode {
    Addr3Byte = 1,
    Addr4Byte = 2,
}

/// Absolute flash offsets shared by the stage and the SMM handler.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    pub offset: u32,
    pub size: u32,
}

impl Extent {
    /// A complete, addressable set of erase sectors. Never truncate an
    /// upper-page address when a second region uses the same probed mode.
    pub fn writable_in(self, mode: SpiMode) -> bool {
        let Some(end) = self.offset.checked_add(self.size) else {
            return false;
        };
        self.size != 0
            && self.offset.is_multiple_of(ERASE_SIZE)
            && self.size.is_multiple_of(ERASE_SIZE)
            && match mode {
                SpiMode::Addr3Byte => end <= LIMIT_3BYTE,
                SpiMode::Addr4Byte => true,
            }
    }

    /// The absolute address of `len` bytes at region offset `offset`.
    pub fn address(
        self,
        offset: u32,
        len: usize,
    ) -> Result<u32, fstart_core::services::ServiceError> {
        use fstart_core::services::ServiceError::InvalidParam;
        let len = u32::try_from(len).map_err(|_| InvalidParam)?;
        if offset.checked_add(len).is_none_or(|end| end > self.size)
            || self.offset.checked_add(self.size).is_none()
        {
            return Err(InvalidParam);
        }
        self.offset.checked_add(offset).ok_or(InvalidParam)
    }
}

register_bitfields![u32,
    /// SPIx00 FCH::ITF::SPI::SPICntrl0.
    pub Cntrl0 [
        BIT16 OFFSET(16) NUMBITS(1) [],
        READ_MODE_LOW OFFSET(18) NUMBITS(1) [],
        BIT19 OFFSET(19) NUMBITS(1) [],
        /// The engine refuses the staged command.
        ILLEGAL_ACCESS OFFSET(21) NUMBITS(1) [],
        /// Clear: the engine refuses the restricted opcodes, and reads from
        /// 512 KiB up. For that it takes the first three address bytes of a
        /// legacy read as its address, also in 4-byte mode. Only SMM or a
        /// full reset sets it again (measured on Rome, as below).
        ACCESS_ROM_EN OFFSET(22) NUMBITS(1) [],
        /// Clear: the engine refuses every read, program and erase; the ROM
        /// windows still read. Only SMM or a full reset sets it again.
        HOST_ACCESS_ROM_EN OFFSET(23) NUMBITS(1) [],
        ARB_WAIT_COUNT OFFSET(24) NUMBITS(3) [],
        READ_MODE_HIGH OFFSET(29) NUMBITS(2) [],
        BUSY OFFSET(31) NUMBITS(1) []
    ],
    /// SPIx08 FCH::ITF::SPI::SPIRestrictedCmd2.
    pub RestrictedCmd2 [
        CMD4 OFFSET(0) NUMBITS(8) [],
        /// The opcodes refused whatever follows them.
        NO_ADDR0 OFFSET(8) NUMBITS(8) [],
        NO_ADDR1 OFFSET(16) NUMBITS(8) [],
        NO_ADDR2 OFFSET(24) NUMBITS(8) []
    ],
    /// SPIx0C FCH::ITF::SPI::SPICntrl1.
    pub Cntrl1 [
        WAIT_COUNT OFFSET(16) NUMBITS(6) []
    ],
    /// SPIx4C: the controller status Picasso's vendor code polls.
    pub Status [
        BUSY OFFSET(31) NUMBITS(1) []
    ],
    /// D14F3x50..5C FCH::ITF::LPC::RomProtect.
    pub RomProtect [
        RANGE OFFSET(0) NUMBITS(8) [],
        UNIT_64K OFFSET(8) NUMBITS(1) [],
        READ_PROTECT OFFSET(9) NUMBITS(1) [],
        WRITE_PROTECT OFFSET(10) NUMBITS(1) [],
        BASE OFFSET(12) NUMBITS(20) []
    ]
];
register_bitfields![u8,
    /// SPIx1D FCH::ITF::SPI::AltSPICS.
    pub AltSpiCs [
        /// Alternate SPI chip-select.
        ALT_SPI_CS_EN OFFSET(0) NUMBITS(2) [
            /// CS1, the BIOS ROM.
            BiosRom = 0,
            Disconnected = 2
        ],
        WRITE_BUFFER_EN OFFSET(2) NUMBITS(1) [],
        PROTECT_EN0 OFFSET(3) NUMBITS(1) [],
        PROTECT_EN1 OFFSET(4) NUMBITS(1) [],
        PROTECT_LOCK OFFSET(5) NUMBITS(1) []
    ],
    /// SPIx20: SPI100 enable.
    pub Spi100EnableByte [
        ENABLE OFFSET(0) NUMBITS(1) []
    ]
];
register_bitfields![u16,
    /// SPIx20: SPI100 enable.
    pub Spi100Enable [
        ENABLE OFFSET(0) NUMBITS(1) []
    ],
    /// SPIx22 FCH::ITF::SPI::SPI100SpeedCfg, one [`Speed`] per class.
    pub Spi100Speed [
        TPM OFFSET(0) NUMBITS(4) [],
        ALTERNATE OFFSET(4) NUMBITS(4) [],
        FAST OFFSET(8) NUMBITS(4) [],
        NORMAL OFFSET(12) NUMBITS(4) [Mhz33 = 1]
    ],
    /// SPIx2C FCH::ITF::SPI::SPI100HostPrefetchCfg.
    pub Spi100HostPrefetch [
        HOST_BURST_EN OFFSET(14) NUMBITS(1) [],
        RD4DW_EN_HOST OFFSET(15) NUMBITS(1) []
    ],
    /// SPIxFC `SPI_MISC_CNTRL` (16 bits): SPI100 ownership semaphores.
    pub MiscCntrl [
        /// Ring 0 BIOS lock semaphore.
        BIOS_LOCKED OFFSET(3) NUMBITS(1) [],
        /// Host BIOS owns SPI mutex.
        HBIOS_OWNS OFFSET(5) NUMBITS(1) [],
        /// Host fingerprint/coprocessor owns SPI mutex.
        HFP_OWNS OFFSET(9) NUMBITS(1) [],
        /// PSP owns SPI mutex.
        PSP_OWNS OFFSET(10) NUMBITS(1) []
    ]
];

/// Who else uses the SPI100 command engine while the stage does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sharing {
    /// Nobody: the SMM handler answers no flash request of the PSP's.
    Exclusive,
    /// The SMM handler and other controllers: every user claims the engine
    /// in `SPI_MISC_CNTRL`. For an FCH known to have these semaphores.
    Claimed,
}

/// Where a flash part shows that a counter command is still running.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpmcBusy {
    /// Bit 0 of the extended status OP2 reads.
    ExtendedStatus,
    /// The write-in-progress bit of the status register.
    StatusRegister,
}

/// The replay-protected monotonic counters (RPMC) of a flash part, from the
/// RPMC table of its SFDP (JEDEC JESD260).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rpmc {
    /// The opcode that sends a counter command.
    pub op1: u8,
    /// The opcode that reads the extended status and a command's result.
    pub op2: u8,
    /// How many 32-bit counters it has.
    pub counters: u8,
    pub busy: RpmcBusy,
}

pub const CNTRL0: At<u32, Cntrl0::Register> = At::new(SPI_BASE);
pub const RESTRICTED_CMD2: At<u32, RestrictedCmd2::Register> = At::new(SPI_BASE + 0x08);
pub const CNTRL1: At<u32, Cntrl1::Register> = At::new(SPI_BASE + 0x0c);
pub const ALT_SPI_CS: At<u8, AltSpiCs::Register> = At::new(SPI_BASE + 0x1d);
/// HFP SPI controller `SPICntrl0` (`0xFEC1_1000`, `SMN 0x02DC_7000`).
const HFP_CNTRL0: At<u32, Cntrl0::Register> = At::new(HFP_SPI_BASE);
/// HFP SPI controller `AltSPICS` (`0xFEC1_101D`, `SMN 0x02DC_701D`).
const HFP_ALT_SPI_CS: At<u8, AltSpiCs::Register> = At::new(HFP_SPI_BASE + 0x1d);
pub const SPI100_ENABLE: At<u16, Spi100Enable::Register> = At::new(SPI_BASE + 0x20);
/// The byte of [`SPI100_ENABLE`] the Zeppelin vendor code writes.
pub const SPI100_ENABLE_BYTE: At<u8, Spi100EnableByte::Register> = At::new(SPI_BASE + 0x20);
pub const SPI100_SPEED: At<u16, Spi100Speed::Register> = At::new(SPI_BASE + 0x22);
pub const SPI100_HOST_PREFETCH: At<u16, Spi100HostPrefetch::Register> = At::new(SPI_BASE + 0x2c);
pub const STATUS: At<u32, Status::Register> = At::new(SPI_BASE + 0x4c);
/// D14F3x50 + 4n: ROM protect range n.
const fn rom_protect(index: u8) -> At<u32, RomProtect::Register> {
    At::new(0x50 + 4 * index as u32)
}

/// SPI read modes (SPIx00 ReadMode\[2:0\]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ReadMode {
    Normal33 = 0,
    Dual112 = 2,
    Quad114 = 3,
    Dual122 = 4,
    Quad144 = 5,
    Normal66 = 6,
    FastRead = 7,
}

/// SPI100 speed codes (SPIx22 nibbles).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Speed {
    Mhz66 = 0,
    Mhz33 = 1,
    Mhz22 = 2,
    Mhz16 = 3,
    Mhz100 = 4,
    Khz800 = 5,
}
impl Speed {
    pub(crate) const fn rank(self) -> u8 {
        match self {
            Self::Khz800 => 0,
            Self::Mhz16 => 1,
            Self::Mhz22 => 2,
            Self::Mhz33 => 3,
            Self::Mhz66 => 4,
            Self::Mhz100 => 5,
        }
    }
    /// The slower of the two.
    pub const fn slower(self, other: Self) -> Self {
        if self.rank() <= other.rank() {
            self
        } else {
            other
        }
    }
}

/// SPI policy; `Default` is the donor default on all three generations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpiPolicy {
    pub read_mode: ReadMode,
    pub normal_speed: Speed,
    pub fast_speed: Speed,
}

impl Default for SpiPolicy {
    fn default() -> Self {
        Self {
            read_mode: ReadMode::FastRead,
            normal_speed: Speed::Mhz22,
            fast_speed: Speed::Mhz22,
        }
    }
}

/// PEI reset task af43: SPI BAR, SPI100, speeds, prefetch, read mode.
pub fn reset<H: FchHw>(hw: &H, version: Sp3, policy: &SpiPolicy) {
    // SP3 clears bit 16 when setting arbitration; the client preserves it.
    let arbitration = Cntrl0::BUSY::CLEAR
        + Cntrl0::BIT16::CLEAR
        + Cntrl0::ARB_WAIT_COUNT.val(7)
        + Cntrl0::BIT19::SET;
    prepare_reset(hw, 0x013e_ffe0, arbitration);
    let spi = hw.mmio();
    spi.at(SPI100_ENABLE_BYTE)
        .modify(Spi100EnableByte::ENABLE::SET);
    spi.at(SPI100_SPEED).modify(
        Spi100Speed::NORMAL.val(policy.normal_speed as u16)
            + Spi100Speed::FAST.val(policy.fast_speed as u16),
    );
    spi.at(ALT_SPI_CS).modify(AltSpiCs::WRITE_BUFFER_EN::CLEAR);
    spi.at(SPI100_HOST_PREFETCH)
        .modify(Spi100HostPrefetch::HOST_BURST_EN::SET + Spi100HostPrefetch::RD4DW_EN_HOST::CLEAR);
    let mode = policy.read_mode as u32;
    spi.at(CNTRL0).modify(
        arbitration + Cntrl0::READ_MODE_HIGH.val(mode >> 1) + Cntrl0::READ_MODE_LOW.val(mode & 1),
    );
    // D14F3xBA: ZP sets bit 7 only; the SP3 Huashan second write also
    // ORs bit 8, whereas client Huashan touches only bit 7 on that write.
    match version {
        Sp3::Zp => rom_dma_prefetch(hw, &[lpc::RomDmaControl::BIT7::SET]),
        Sp3::Huashan(_) => rom_dma_prefetch(
            hw,
            &[
                lpc::RomDmaControl::BIT8::SET,
                lpc::RomDmaControl::BIT8::SET + lpc::RomDmaControl::BIT7::SET,
            ],
        ),
    }
}

pub(crate) fn prepare_reset(
    hw: &impl FchHw,
    bar_clear: u32,
    arbitration: FieldValue<u32, Cntrl0::Register>,
) {
    update::<u32, _>(&hw.lpc(), lpc::SPI_BASE_ADDRESS.offset, bar_clear, SPI_BASE);
    hw.mmio().at(CNTRL0).modify(arbitration);
    hw.mmio().at(CNTRL1).modify(Cntrl1::WAIT_COUNT.val(0));
}

pub(crate) fn rom_dma_prefetch(
    hw: &impl FchHw,
    writes: &[FieldValue<u16, lpc::RomDmaControl::Register>],
) {
    let lpc = hw.lpc();
    for &field in writes {
        lpc.at(lpc::ROM_DMA_CONTROL).modify(field);
    }
}

/// One LPC ROM protect range (write-once).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtectRange {
    /// Base, 4 KiB aligned.
    pub base: u32,
    /// Size in 64 KiB units (1..=256).
    pub size_64k: u16,
    pub read: bool,
    pub write: bool,
}

/// Program ROM protect register `index` (0..4) and enable the ranges.
/// They cover the ROM windows only: the command engine still writes a
/// protected range (measured on Rome). `flash::Flash::lock` stops both.
/// Not on the donor default path (AmdSpiLockSmm runs at SmmReadyToLock and
/// was not modelled, FCH_SP3 §10); the integrator decides.
pub fn protect<H: FchHw>(hw: &H, index: u8, range: &ProtectRange) {
    assert!(index < 4 && (1..=256).contains(&range.size_64k));
    hw.lpc().at(rom_protect(index)).write(
        RomProtect::BASE.val(range.base >> 12)
            + RomProtect::UNIT_64K::SET
            + RomProtect::RANGE.val(u32::from(range.size_64k - 1))
            + RomProtect::READ_PROTECT.val(range.read.into())
            + RomProtect::WRITE_PROTECT.val(range.write.into()),
    );
    hw.mmio().at(ALT_SPI_CS).modify(AltSpiCs::PROTECT_EN0::SET);
}

/// Lock the protection enables (AltSPICS\[SpiProtectLock\]).
pub fn lock<H: FchHw>(hw: &H) {
    hw.mmio().at(ALT_SPI_CS).modify(AltSpiCs::PROTECT_LOCK::SET);
}

/// Refuse what enables a write of the flash part (WREN, EWSR) and WRSR,
/// until a full reset or SMM lifts it. A CPU-only reset does not.
///
/// The engine cannot refuse by address, so this covers the whole part. A
/// write through a ROM window needs the write enable too, so
/// [`flash::Flash::lock`] first clears one from before. Normal mode can
/// still read a part in 4-byte mode: see [`Cntrl0::ACCESS_ROM_EN`].
#[cfg(feature = "spi-flash")]
fn lock_writes<H: FchHw>(hw: &H) {
    use rflasher_core::spi::opcodes;
    let spi = hw.mmio();
    spi.at(RESTRICTED_CMD2).write(
        RestrictedCmd2::NO_ADDR0.val(opcodes::WREN.into())
            + RestrictedCmd2::NO_ADDR1.val(opcodes::EWSR.into())
            + RestrictedCmd2::NO_ADDR2.val(opcodes::WRSR.into()),
    );
    spi.at(CNTRL0)
        .modify(Cntrl0::BUSY::CLEAR + Cntrl0::BIT16::CLEAR + Cntrl0::ACCESS_ROM_EN::CLEAR);
}

/// Whether `flash::Flash::lock` is in effect.
pub fn writes_locked<H: FchHw>(hw: &H) -> bool {
    !hw.mmio().at(CNTRL0).is_set(Cntrl0::ACCESS_ROM_EN)
}

/// Whether the engine refuses to read the part. Normal mode can bring that
/// about, but not end it: `smm::SmmFlash::in_any_mode` does.
pub fn reads_locked<H: FchHw>(hw: &H) -> bool {
    !hw.mmio().at(CNTRL0).is_set(Cntrl0::HOST_ACCESS_ROM_EN)
}

/// Lock the Host Fingerprint (HFP) SPI controller (`0xFEC1_1000`, SMN
/// `0x02DC_7000`) off the BIOS ROM chip select.
///
/// Switches `AltSPICS[1:0]` away from the BIOS ROM and clears the
/// write-0-once `SPICntrl0[23:22]` ROM access bits. The PSP of the die
/// that has this controller checks both at BootDone (C2P `0x06`) and
/// halts with post code `8072` if either still allows BIOS ROM access.
pub fn lock_hfp_rom_access<H: FchHw>(hw: &H) {
    let mmio = hw.mmio();
    mmio.at(HFP_ALT_SPI_CS)
        .modify(AltSpiCs::ALT_SPI_CS_EN::Disconnected);
    mmio.at(HFP_CNTRL0)
        .modify(Cntrl0::ACCESS_ROM_EN::CLEAR + Cntrl0::HOST_ACCESS_ROM_EN::CLEAR);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fch::model::fch;

    #[test]
    fn reset_matches_the_donor_defaults() {
        const BASE: u32 = SPI_BASE;
        let hw = fch();
        let spi = &hw.mmio;
        spi.put(BASE, 4, 0x8001_0000);
        spi.put(BASE + 0x0c, 4, 0x0022_0000);
        spi.put(BASE + 0x22, 2, 0xd1d3);
        spi.put(BASE + 0x2c, 2, 0x8000);
        reset(
            &hw,
            Sp3::Huashan(crate::fch::Huashan::Ssp),
            &SpiPolicy::default(),
        );
        // FCH_SP3 §3.1 af43: SPIx00 |= 670C0000 (BUSY not written back).
        assert_eq!(spi.get(BASE, 4), 0x670c_0000);
        assert_eq!(spi.get(BASE + 0x0c, 4), 0);
        assert_eq!(spi.get(BASE + 0x20, 1), 1);
        assert_eq!(spi.get(BASE + 0x22, 2), 0x22d3);
        assert_eq!(spi.get(BASE + 0x2c, 2), 0x4000);
        let ba = hw.pci.0.borrow().config[&(0, 0x14, 3, 0xb8)] >> 16;
        assert_eq!(ba & 0x180, 0x180);
    }

    /// The payload still reads its settings through the engine.
    #[test]
    fn the_lock_refuses_the_write_enables_and_no_reads() {
        let hw = fch();
        // SPIx00 on Rome before the lock.
        hw.mmio.put(SPI_BASE, 4, 0x6fcc_0000);
        assert!(!writes_locked(&hw));
        lock_writes(&hw);
        assert!(writes_locked(&hw) && !reads_locked(&hw));
        assert_eq!(hw.mmio.get(SPI_BASE, 4), 0x6f8c_0000);
        // WRSR, EWSR, WREN.
        assert_eq!(hw.mmio.get(SPI_BASE + 0x08, 4), 0x0150_0600);
    }
}
