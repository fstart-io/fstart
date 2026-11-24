// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intel Bay Trail SPI controller Hardware Sequencing driver (`SBASE = 0xfed0_1000`).
//!
//! Provides a bounded [`FlashRegion`] over BIOS-region flash offsets (translated
//! into physical SPI addresses via `bios_flash_offset`), an XIP-safe
//! single-cache-line cycle-trigger/poll stub (so `ro` running from SPI flash
//! can safely update `SLOT_STATE` while executing out of CAR), and `PR0..PR4`
//! + `FLOCKDN` + `BCR`/`GCS` write-protection lockdown with readback verification.

use fstart_core::services::{FlashRegion, ServiceError};
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

use super::SPI_BASE;
use super::lpc::{self, BCR, GCS, HSFSTS, LVSCC, SCS};

/// Erase granularity enforced by the Bay Trail Hardware Sequencing driver (4 KiB).
pub const SECTOR_SIZE: u32 = 4096;

/// Maximum bytes transferred in a single ICH/Bay Trail HSEQ cycle (`FDATA0..15`).
const MAX_HSEQ_BYTES: usize = 64;

/// Maximum SPI page size we avoid crossing in a single program cycle (256 B).
const SPI_PAGE_SIZE: u32 = 256;

/// Maximum physical SPI address expressible in 13-bit 4 KiB PR/FREG fields (32 MiB).
const MAX_PR_END: u32 = 0x0200_0000;

/// HSFS status bits.
const HSFS_FDONE: u16 = 1 << 0;
const HSFS_FCERR: u16 = 1 << 1;
const HSFS_AEL: u16 = 1 << 2;
const HSFS_SCIP: u16 = 1 << 5;

/// HSFC control bits.
const HSFC_FGO: u16 = 1 << 0;
const HSFC_FCYCLE_READ: u16 = 0 << 1;
const HSFC_FCYCLE_WRITE: u16 = 2 << 1;
const HSFC_FCYCLE_ERASE: u16 = 3 << 1;
const HSFC_FDBC_SHIFT: u32 = 8;

/// PRn Write Protection Enable bit.
const PR_WPE: u32 = 1 << 31;

/// Maximum number of SPI Protected Range registers (`PR0..PR4`).
pub const MAX_PROTECTED_RANGES: usize = 5;

/// One BIOS-relative flash range to write-protect via `PR0..PR4`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtectedRange {
    /// Offset relative to the start of the BIOS region (`FREG1.base`).
    pub bios_offset: u32,
    /// Non-zero 4 KiB-aligned byte length.
    pub size: u32,
}

/// Decode an Intel Flash Descriptor `FREGn` register into `(phys_base, size)`.
/// Returns `None` when the region is unused (`base > limit`).
pub const fn decode_freg(freg: u32) -> Option<(u32, u32)> {
    let base_4k = freg & 0x1fff;
    let limit_4k = (freg >> 16) & 0x1fff;
    if base_4k > limit_4k {
        return None;
    }
    let base = base_4k << 12;
    let size = (limit_4k - base_4k + 1) << 12;
    Some((base, size))
}

/// Encode a physical SPI write-protected range `[phys_base .. phys_base + size)`
/// for `PR0..PR4` (`WPE = 1`, `RPE = 0`).
pub const fn encode_protected_range(phys_base: u32, size: u32) -> Result<u32, ServiceError> {
    if size == 0 || !phys_base.is_multiple_of(SECTOR_SIZE) || !size.is_multiple_of(SECTOR_SIZE) {
        return Err(ServiceError::InvalidParam);
    }
    let Some(end) = phys_base.checked_add(size) else {
        return Err(ServiceError::InvalidParam);
    };
    if end > MAX_PR_END {
        return Err(ServiceError::InvalidParam);
    }
    let prb = (phys_base >> 12) & 0x1fff;
    let prl = ((end - 1) >> 12) & 0x1fff;
    Ok(PR_WPE | (prl << 16) | prb)
}

/// Compute the maximum HSEQ chunk length for a transfer starting at `phys_addr`,
/// never exceeding 64 bytes (`FDATA0..15`) and never crossing a 256-byte SPI
/// page boundary.
pub const fn hseq_chunk_len(phys_addr: u32, remaining: usize) -> usize {
    let page_rem = (SPI_PAGE_SIZE - (phys_addr & (SPI_PAGE_SIZE - 1))) as usize;
    let max_chunk = if page_rem < MAX_HSEQ_BYTES {
        page_rem
    } else {
        MAX_HSEQ_BYTES
    };
    if remaining < max_chunk {
        remaining
    } else {
        max_chunk
    }
}

/// Probe `FREG1` (BIOS region) from the live Bay Trail SPI controller when the
/// Flash Descriptor is valid (`HSFS.FDV == 1`).
pub fn probe_bios_region() -> Option<(u32, u32)> {
    let regs = lpc::spi();
    if !regs.hsfsts.is_set(HSFSTS::FDV) {
        return None;
    }
    decode_freg(regs.freg[1].get())
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
core::arch::global_asm!(
    ".section .text.baytrail_spi_hsfc_go_and_poll,\"ax\",@progbits",
    ".code64",
    ".balign 64",
    ".globl baytrail_spi_hsfc_go_and_poll",
    ".type baytrail_spi_hsfc_go_and_poll,@function",
    "baytrail_spi_hsfc_go_and_poll:",
    // Clear sticky status bits (FDONE | FCERR | AEL = 0x0007) via RW1C at HSFS (+0x04).
    "movw $0x0007, 4(%rdi)",
    // Start hardware-sequenced cycle by writing HSFC (+0x06) with FGO set.
    "movw %si, 6(%rdi)",
    // Bounded poll (~seconds even on fast clocks; W25Q64 4 KiB erase is ~45-400 ms).
    "movl $0x02000000, %ecx",
    "1:",
    "pause",
    "movzwl 4(%rdi), %eax",
    "testl $0x0020, %eax", // SCIP
    "jnz 2f",
    "testl $0x0007, %eax", // FDONE | FCERR | AEL
    "jnz 3f",
    "2:",
    "decl %ecx",
    "jnz 1b",
    "xorl %eax, %eax",
    "3:",
    "ret",
    ".size baytrail_spi_hsfc_go_and_poll, . - baytrail_spi_hsfc_go_and_poll",
    ".previous",
    options(att_syntax),
);

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
unsafe extern "C" {
    /// Trigger an ICH/Bay Trail Hardware Sequencing cycle and poll until
    /// completion without fetching further instructions or data from SPI flash.
    ///
    /// Placed in a 64-byte-aligned `.text` subsection rather than `.ramcode`:
    /// Intel Silvermont NEM Cache-as-RAM does not serve L1I instruction fetches
    /// from dirty CAR lines (producing `#UD`), whereas this 42-byte routine fits
    /// inside a single 64-byte L1I cache line in WP-cached ROM. Fetching its first
    /// instruction pulls the entire poll loop into L1I before `HSFC.FGO` starts
    /// the SPI transaction, and Bay Trail's hardware-sequenced SPI controller also
    /// arbitrates any host flash reads against `SCIP`.
    /// Returns the final `HSFS` value, or `0` on timeout.
    fn baytrail_spi_hsfc_go_and_poll(spi_base: usize, hsfc_val: u16) -> u16;
}

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
unsafe extern "C" fn baytrail_spi_hsfc_go_and_poll(_spi_base: usize, _hsfc_val: u16) -> u16 {
    0
}

/// Bounded Bay Trail Hardware Sequencing SPI flash region.
///
/// All [`FlashRegion`] offsets are BIOS-region-relative (e.g. `0x00_0000` is
/// `SLOT_STATE_0` at physical SPI `bios_flash_offset + 0`). Accesses outside
/// `[allowed_start .. allowed_start + allowed_size)` are rejected before
/// touching the SPI controller.
pub struct BaytrailSpi {
    bios_flash_offset: u32,
    allowed_start: u32,
    allowed_end: u32,
}

impl BaytrailSpi {
    /// Construct a bounded Bay Trail SPI handle over BIOS-relative offsets
    /// `[allowed_start .. allowed_start + allowed_size)`.
    ///
    /// Fails closed if `bios_flash_offset` / `allowed_start` / `allowed_size`
    /// overflow or are misaligned, or if `HSFS.FDV == 1` and `FREG1` disagrees
    /// with `bios_flash_offset` or does not contain the requested window.
    pub fn new(
        bios_flash_offset: u32,
        allowed_start: u32,
        allowed_size: u32,
    ) -> Result<Self, ServiceError> {
        if allowed_size == 0
            || !bios_flash_offset.is_multiple_of(SECTOR_SIZE)
            || !allowed_start.is_multiple_of(SECTOR_SIZE)
            || !allowed_size.is_multiple_of(SECTOR_SIZE)
        {
            return Err(ServiceError::InvalidParam);
        }
        let allowed_end = allowed_start
            .checked_add(allowed_size)
            .ok_or(ServiceError::InvalidParam)?;
        let phys_end = bios_flash_offset
            .checked_add(allowed_end)
            .ok_or(ServiceError::InvalidParam)?;
        if phys_end > MAX_PR_END {
            return Err(ServiceError::InvalidParam);
        }
        if let Some((freg_base, freg_size)) = probe_bios_region() {
            let freg_end = freg_base
                .checked_add(freg_size)
                .ok_or(ServiceError::HardwareError)?;
            if freg_base != bios_flash_offset || phys_end > freg_end {
                return Err(ServiceError::InvalidParam);
            }
        }
        Ok(Self {
            bios_flash_offset,
            allowed_start,
            allowed_end,
        })
    }

    fn translate(&self, offset: u32, len: u32) -> Result<u32, ServiceError> {
        let end = offset.checked_add(len).ok_or(ServiceError::InvalidParam)?;
        if offset < self.allowed_start || end > self.allowed_end {
            return Err(ServiceError::InvalidParam);
        }
        self.bios_flash_offset
            .checked_add(offset)
            .ok_or(ServiceError::InvalidParam)
    }

    fn wait_idle() -> Result<(), ServiceError> {
        let regs = lpc::spi();
        for _ in 0..0x0010_0000u32 {
            if regs.hsfsts.get() & HSFS_SCIP == 0 {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(ServiceError::Timeout)
    }

    fn run_cycle(hsfc_val: u16) -> Result<(), ServiceError> {
        Self::wait_idle()?;
        // SAFETY: `SPI_BASE` is the Bay Trail SPI MMIO block mapped by `lpc::program_bases`.
        let status = unsafe { baytrail_spi_hsfc_go_and_poll(SPI_BASE as usize, hsfc_val) };
        if status == 0 {
            return Err(ServiceError::Timeout);
        }
        if status & (HSFS_FCERR | HSFS_AEL) != 0 {
            // Clear error flags for subsequent calls.
            lpc::spi().hsfsts.set(HSFS_FDONE | HSFS_FCERR | HSFS_AEL);
            return Err(ServiceError::HardwareError);
        }
        if status & HSFS_FDONE == 0 {
            return Err(ServiceError::HardwareError);
        }
        Ok(())
    }

    fn ensure_write_enabled() -> Result<bool, ServiceError> {
        let regs = lpc::spi();
        let was_enabled = regs.bcr.is_set(BCR::WPD);
        if !was_enabled {
            regs.scs.modify(SCS::SMIWPEN::CLEAR);
            regs.bcr.modify(BCR::WPD::SET + BCR::EISS::CLEAR);
            if !regs.bcr.is_set(BCR::WPD) {
                return Err(ServiceError::HardwareError);
            }
        }
        Ok(was_enabled)
    }

    fn restore_write_enable(was_enabled: bool) {
        if !was_enabled {
            lpc::spi().bcr.modify(BCR::WPD::CLEAR);
        }
    }

    fn ensure_4k_erase() -> Result<(), ServiceError> {
        let regs = lpc::spi();
        if regs.hsfsts.matches_all(HSFSTS::BERASE::KiB4) {
            return Ok(());
        }
        // If VSCC is unlocked, configure 4 KiB sector erase (opcode 0x20, 64B write).
        if !regs.lvscc.is_set(LVSCC::VCL) {
            regs.lvscc
                .modify(LVSCC::BES.val(1) + LVSCC::WG_64_BYTE::SET + LVSCC::EO.val(0x20));
            if regs.hsfsts.matches_all(HSFSTS::BERASE::KiB4) {
                return Ok(());
            }
        }
        Err(ServiceError::NotSupported)
    }
}

impl FlashRegion for BaytrailSpi {
    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), ServiceError> {
        let len = u32::try_from(bytes.len()).map_err(|_| ServiceError::InvalidParam)?;
        if len == 0 {
            return Ok(());
        }
        let mut phys = self.translate(offset, len)?;
        let regs = lpc::spi();
        let mut pos = 0usize;
        while pos < bytes.len() {
            let chunk = hseq_chunk_len(phys, bytes.len() - pos);
            Self::wait_idle()?;
            regs.faddr.set(phys & 0x01ff_ffff);
            let hsfc = HSFC_FGO | HSFC_FCYCLE_READ | (((chunk - 1) as u16) << HSFC_FDBC_SHIFT);
            Self::run_cycle(hsfc)?;

            let words = chunk.div_ceil(4);
            for (w, fdata) in regs.fdata.iter().enumerate().take(words) {
                let word = fdata.get().to_le_bytes();
                let start = pos + w * 4;
                let take = (pos + chunk - start).min(4);
                bytes[start..start + take].copy_from_slice(&word[..take]);
            }
            phys += chunk as u32;
            pos += chunk;
        }
        Ok(())
    }

    fn program(&mut self, offset: u32, bytes: &[u8]) -> Result<(), ServiceError> {
        let len = u32::try_from(bytes.len()).map_err(|_| ServiceError::InvalidParam)?;
        if len == 0 {
            return Ok(());
        }
        let mut phys = self.translate(offset, len)?;
        let was_enabled = Self::ensure_write_enabled()?;
        let regs = lpc::spi();
        let mut pos = 0usize;
        let result = (|| {
            while pos < bytes.len() {
                let chunk = hseq_chunk_len(phys, bytes.len() - pos);
                Self::wait_idle()?;
                regs.faddr.set(phys & 0x01ff_ffff);
                let words = chunk.div_ceil(4);
                for (w, fdata) in regs.fdata.iter().enumerate().take(words) {
                    let mut word = [0xffu8; 4];
                    let start = pos + w * 4;
                    let take = (pos + chunk - start).min(4);
                    word[..take].copy_from_slice(&bytes[start..start + take]);
                    fdata.set(u32::from_le_bytes(word));
                }
                let hsfc = HSFC_FGO | HSFC_FCYCLE_WRITE | (((chunk - 1) as u16) << HSFC_FDBC_SHIFT);
                Self::run_cycle(hsfc)?;
                phys += chunk as u32;
                pos += chunk;
            }
            Ok(())
        })();
        Self::restore_write_enable(was_enabled);
        result
    }

    fn erase(&mut self, offset: u32, length: u32) -> Result<(), ServiceError> {
        if length == 0 {
            return Ok(());
        }
        if !offset.is_multiple_of(SECTOR_SIZE) || !length.is_multiple_of(SECTOR_SIZE) {
            return Err(ServiceError::InvalidParam);
        }
        let mut phys = self.translate(offset, length)?;
        Self::ensure_4k_erase()?;
        let was_enabled = Self::ensure_write_enabled()?;
        let regs = lpc::spi();
        let mut remaining = length;
        let result = (|| {
            while remaining > 0 {
                Self::wait_idle()?;
                regs.faddr.set(phys & 0x01ff_ffff);
                Self::run_cycle(HSFC_FGO | HSFC_FCYCLE_ERASE)?;
                phys += SECTOR_SIZE;
                remaining -= SECTOR_SIZE;
            }
            Ok(())
        })();
        Self::restore_write_enable(was_enabled);
        result
    }
}

/// Program `PR0..PR4` with write-protection for the supplied BIOS-relative
/// ranges, before `HSFS.FLOCKDN` is set. Returns the encoded `PR` values
/// (unused entries are `0`).
pub fn program_protected_ranges(
    bios_flash_offset: u32,
    ranges: &[ProtectedRange],
) -> Result<[u32; MAX_PROTECTED_RANGES], ServiceError> {
    if ranges.len() > MAX_PROTECTED_RANGES {
        return Err(ServiceError::InvalidParam);
    }
    let regs = lpc::spi();
    if regs.hsfsts.is_set(HSFSTS::FLOCKDN) {
        return Err(ServiceError::HardwareError);
    }
    let mut encoded = [0u32; MAX_PROTECTED_RANGES];
    for (slot, range) in encoded.iter_mut().zip(ranges.iter()) {
        let phys_base = bios_flash_offset
            .checked_add(range.bios_offset)
            .ok_or(ServiceError::InvalidParam)?;
        *slot = encode_protected_range(phys_base, range.size)?;
    }
    for (idx, &val) in encoded.iter().enumerate() {
        regs.pr[idx].set(val);
    }
    // Clear WPD and arm EISS before chipset finalization sets BCR.LE, which
    // locks EISS on Bay Trail / Intel PCH SPI controllers.
    regs.bcr.modify(BCR::WPD::CLEAR + BCR::EISS::SET);
    Ok(encoded)
}

/// Complete Bay Trail SPI lockdown and verify hardware readback:
/// - `BCR.WPD = 0`, `BCR.LE = 1`, `BCR.EISS = 1`
/// - `HSFS.FLOCKDN = 1`
/// - `RCBA.GCS.BILD = 1`
/// - Every programmed `PR0..PR4` matches `expected_prs`.
pub fn lock_and_verify(expected_prs: &[u32; MAX_PROTECTED_RANGES]) -> Result<(), ServiceError> {
    let regs = lpc::spi();
    regs.bcr
        .modify(BCR::WPD::CLEAR + BCR::LE::SET + BCR::EISS::SET);
    regs.hsfsts.modify(HSFSTS::FLOCKDN::SET);
    lpc::rcba().gcs.modify(GCS::BILD::SET);

    // Readback verification: fail closed if any lock bit did not stick.
    let hsfsts = regs.hsfsts.get();
    let bcr = regs.bcr.get();
    let gcs = lpc::rcba().gcs.get();
    if !regs.hsfsts.is_set(HSFSTS::FLOCKDN)
        || regs.bcr.is_set(BCR::WPD)
        || !regs.bcr.is_set(BCR::LE)
        || !regs.bcr.is_set(BCR::EISS)
        || !lpc::rcba().gcs.is_set(GCS::BILD)
    {
        fstart_log::error!(
            "baytrail spi lock readback mismatch: HSFS={:#x} BCR={:#x} GCS={:#x}",
            hsfsts,
            bcr,
            gcs,
        );
        return Err(ServiceError::HardwareError);
    }
    for (idx, &want) in expected_prs.iter().enumerate() {
        let got = regs.pr[idx].get();
        if got != want {
            fstart_log::error!(
                "baytrail spi PR{} readback mismatch: got={:#x} want={:#x}",
                idx,
                got,
                want,
            );
            return Err(ServiceError::HardwareError);
        }
    }
    fstart_log::info!(
        "baytrail spi locked: HSFS={:#x} BCR={:#x} GCS={:#x} PR=[{:#x}, {:#x}, {:#x}, {:#x}]",
        hsfsts,
        bcr,
        gcs,
        expected_prs[0],
        expected_prs[1],
        expected_prs[2],
        expected_prs[3],
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_freg1_for_minnowmax_4mib_bios() {
        // MinnowMax 8 MiB flash: BIOS region is 0x40_0000..0x7f_ffff -> base=0x400, limit=0x7ff.
        let freg1 = (0x7ff << 16) | 0x400;
        assert_eq!(decode_freg(freg1), Some((0x40_0000, 0x40_0000)));
        // Unused FREG has base > limit (e.g. 0x0000_7fff).
        assert_eq!(decode_freg(0x0000_7fff), None);
    }

    #[test]
    fn encode_pr_matches_minnowmax_ab_partitions() {
        let bios = 0x40_0000;
        // PR0: RO (0x7d_0000..0x80_0000)
        assert_eq!(
            encode_protected_range(bios + 0x3d_0000, 0x03_0000).unwrap(),
            0x87ff_07d0
        );
        // PR1: SLOT_STATE (0x40_0000..0x40_2000)
        assert_eq!(encode_protected_range(bios, 0x2000).unwrap(), 0x8401_0400);
        // PR2: RW_A (0x41_0000..0x5f_0000)
        assert_eq!(
            encode_protected_range(bios + 0x01_0000, 0x1e_0000).unwrap(),
            0x85ef_0410
        );
        // PR3: RW_B (0x5f_0000..0x7d_0000)
        assert_eq!(
            encode_protected_range(bios + 0x1f_0000, 0x1e_0000).unwrap(),
            0x87cf_05f0
        );
        // Reject unaligned, zero, or > 32 MiB ranges.
        assert!(encode_protected_range(bios + 0x100, 0x1000).is_err());
        assert!(encode_protected_range(bios, 0).is_err());
        assert!(encode_protected_range(0x01ff_f000, 0x2000).is_err());
    }

    #[test]
    fn hseq_chunk_never_crosses_256b_page_or_64b_fifo() {
        assert_eq!(hseq_chunk_len(0x40_0000, 128), 64);
        assert_eq!(hseq_chunk_len(0x40_00e0, 64), 32);
        assert_eq!(hseq_chunk_len(0x40_00fc, 16), 4);
        assert_eq!(hseq_chunk_len(0x40_0000, 17), 17);
    }
}
