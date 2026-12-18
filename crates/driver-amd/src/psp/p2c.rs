// SPDX-License-Identifier: MIT OR Apache-2.0
//! The P2C (PSP to CPU) mailbox an SMM handler answers once SmmInfo
//! registered its buffer ([`super::command::SmmInfo::p2c_buffer`],
//! PSP_APOB §3.4). The PSP raises its SMI for each request (SmmInfo's
//! `trigger`: SmiTrig0\[25\]); the handler answers it and drops that
//! trigger again, or the source stays asserted and the FCH raises SMIs
//! forever.
//!
//! The buffer: dword 0 the PSP's command, dword 1 flags, then the command
//! buffer `{size, status, data}`. Layout and answers are AGESA's
//! (AmdPspP2CmboxV2Ssp `0x720`, Rome a9724bd1, instruction-checked); the
//! RS donors register the same 2000h-byte buffer with the same header
//! (sp5 `reports/PSP_SMM_ABI.md` §2). SPI NV (`0x83..=0x86`) and RPMC
//! (`0x88..=0x89`) are dispatched through [`SpiNv`] when provided to
//! [`answer_with`]; ARS (`0x8a`) and calls via [`answer`] return
//! [`UNSUPPORTED`].

use fstart_core::mmio::{read8, read32, write32};

/// Dword indices of the buffer.
pub const COMMAND: usize = 0;
pub const FLAGS: usize = 1;
pub const SIZE: usize = 2;
pub const STATUS: usize = 3;
/// x86 is ready for the next request. Every donor sets it with COMMAND = 0
/// before SmmInfo (Naples d8a42c95 `0xbef`, Rome a9724bd1 `0xcef`, the RS
/// donors' registration), clears it while it works and sets it again when
/// done.
pub const READY: u32 = 1 << 31;
/// The PSP asks for a byte-sum checksum in FLAGS\[7:0\].
pub const CHECKSUM: u32 = 1 << 8;
/// Largest command buffer that stays inside the P2C buffer (the donor
/// accepts 0x2000, 8 bytes more than it has).
pub const MAX_SIZE: u32 = super::command::P2C_BUFFER_SIZE as u32 - 8;
/// Statuses the donor writes: done, invalid request, CRC error, process error
/// / unsupported (AGESA uses `4` for both `MBOX_STATUS_PROCESS_ERROR` and
/// `MBOX_STATUS_UNSUPPORTED`), SPI unsupported, and SPI busy (PSP retries).
pub const OK: u32 = 0;
pub const INVALID: u32 = 1;
pub const CRC_ERROR: u32 = 2;
pub const PROCESS_ERROR: u32 = 4;
pub const UNSUPPORTED: u32 = 4;
pub const SPI_UNSUPPORTED: u32 = 8;
pub const SPI_BUSY: u32 = 0x0b;

/// P2C SPI NV command IDs.
pub const CMD_SPI_INFO: u32 = 0x83;
pub const CMD_SPI_READ: u32 = 0x84;
pub const CMD_SPI_WRITE: u32 = 0x85;
pub const CMD_SPI_ERASE: u32 = 0x86;
pub const CMD_SPI_RPMC_INC_MC: u32 = 0x88;
pub const CMD_SPI_RPMC_REQ_MC: u32 = 0x89;

/// Target NV store IDs in Gen2 P2C SPI requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpiTarget {
    Nvram,
    VmGuard,
    RpmcNvram,
}

impl SpiTarget {
    fn from_raw(raw: u64) -> Option<Self> {
        match raw {
            0 => Some(Self::Nvram),
            2 => Some(Self::VmGuard),
            5 => Some(Self::RpmcNvram),
            _ => None,
        }
    }
}

/// SPI NV operations serviced by SMM for PSP P2C commands `0x83..=0x86`.
pub trait SpiNv {
    /// Returns `(block_size, num_blocks)` for `target`, or a P2C error status.
    fn info(&mut self, target: SpiTarget) -> Result<(u64, u64), u32>;
    /// Reads `buf.len()` bytes at byte `offset` within `target`.
    fn read(&mut self, target: SpiTarget, offset: u64, buf: &mut [u8]) -> Result<(), u32>;
    /// Writes `data` at byte `offset` within `target`.
    fn write(&mut self, target: SpiTarget, offset: u64, data: &[u8]) -> Result<(), u32>;
    /// Erases `num_blocks` blocks starting at `lba` within `target`.
    fn erase(&mut self, target: SpiTarget, lba: u64, num_blocks: u64) -> Result<(), u32>;
    /// Increments an RPMC monotonic counter (`0x88`).
    fn rpmc_inc(
        &mut self,
        _counter_addr: u32,
        _counter_data: &[u8; 4],
        _signature: &[u8; 32],
    ) -> Result<(), u32> {
        Err(SPI_UNSUPPORTED)
    }
    /// Requests an RPMC monotonic counter value and signature (`0x89`).
    fn rpmc_req(
        &mut self,
        _counter_addr: u32,
        _tag: &[u8; 12],
        _signature: &[u8; 32],
        _out_counter: &mut [u8; 4],
        _out_signature: &mut [u8; 32],
    ) -> Result<(), u32> {
        Err(SPI_UNSUPPORTED)
    }
}

/// Idle and ready, before SmmInfo registers the buffer.
///
/// # Safety
/// `buffer` is the [`super::command::P2C_BUFFER_SIZE`]-byte P2C buffer in
/// SMRAM, owned by the caller.
#[inline(always)]
pub unsafe fn ready(buffer: *mut u32) {
    // SAFETY: the caller's contract.
    unsafe {
        write32(buffer.add(COMMAND), 0);
        write32(buffer.add(FLAGS), READY);
    }
}

/// Zero-sized no-op [`SpiNv`] used by [`answer`].
struct NoSpiNv;

impl SpiNv for NoSpiNv {
    fn info(&mut self, _: SpiTarget) -> Result<(u64, u64), u32> {
        Err(UNSUPPORTED)
    }
    fn read(&mut self, _: SpiTarget, _: u64, _: &mut [u8]) -> Result<(), u32> {
        Err(UNSUPPORTED)
    }
    fn write(&mut self, _: SpiTarget, _: u64, _: &[u8]) -> Result<(), u32> {
        Err(UNSUPPORTED)
    }
    fn erase(&mut self, _: SpiTarget, _: u64, _: u64) -> Result<(), u32> {
        Err(UNSUPPORTED)
    }
}

/// Answer the PSP's request without SPI NV support: 0x81/0x82 need nothing from
/// x86; SPI NV (`0x83..=0x86`), RPMC (`0x88..=0x89`) and ARS (`0x8a`) get
/// [`UNSUPPORTED`], anything else [`INVALID`].
///
/// The order is the protocol's: the PSP sends its next request, and sets
/// its trigger (SmiTrig0\[25\]) again, once it sees READY with command 0.
/// Every host write to SmiTrig0 must come before that: the acknowledgement
/// that drops the trigger, and the end of the SMI, a read-modify-write of
/// the same register (`fch::smi::eos`), which would write back a trigger
/// the PSP set between its read and its write as 0, and the next
/// request's SMI would never come. The buffer stays busy: the caller ends
/// the SMI, then [`release`]s it.
///
/// `writeback` makes the answer visible to the PSP, which reads DRAM
/// (`fstart_arch::x86::writeback_invalidate_caches` in SMM).
///
/// # Safety
/// As [`ready`]; the PSP only writes the buffer while READY is set;
/// `writeback` is safe to call here.
#[inline(always)]
pub unsafe fn answer(buffer: *mut u32, writeback: unsafe fn(), acknowledge: impl FnOnce()) -> u32 {
    // SAFETY: forwarded to `answer_with`.
    unsafe { answer_with::<NoSpiNv>(buffer, writeback, acknowledge, None) }
}

/// Read an unaligned little-endian `u64` from `base + offset` bytes.
///
/// # Safety
/// `base..base + offset + 8` must be readable.
unsafe fn read_u64_at(base: *const u8, offset: usize) -> u64 {
    let mut b = [0u8; 8];
    for (i, slot) in b.iter_mut().enumerate() {
        // SAFETY: caller bounds check.
        *slot = unsafe { read8(base.add(offset + i)) };
    }
    u64::from_le_bytes(b)
}

/// Write an unaligned little-endian `u64` to `base + offset` bytes.
///
/// # Safety
/// `base..base + offset + 8` must be writable.
unsafe fn write_u64_at(base: *mut u8, offset: usize, value: u64) {
    for (i, byte) in value.to_le_bytes().into_iter().enumerate() {
        // SAFETY: caller bounds check.
        unsafe { fstart_core::mmio::write8(base.add(offset + i), byte) };
    }
}

/// Read an unaligned little-endian `u32` from `base + offset` bytes.
///
/// # Safety
/// `base..base + offset + 4` must be readable.
unsafe fn read_u32_at(base: *const u8, offset: usize) -> u32 {
    let mut b = [0u8; 4];
    for (i, slot) in b.iter_mut().enumerate() {
        // SAFETY: caller bounds check.
        *slot = unsafe { read8(base.add(offset + i)) };
    }
    u32::from_le_bytes(b)
}

/// Read `N` bytes starting at `base + offset`.
///
/// # Safety
/// `base..base + offset + N` must be readable.
unsafe fn read_bytes_at<const N: usize>(base: *const u8, offset: usize) -> [u8; N] {
    let mut out = [0u8; N];
    for (i, slot) in out.iter_mut().enumerate() {
        // SAFETY: caller bounds check.
        *slot = unsafe { read8(base.add(offset + i)) };
    }
    out
}

/// Write `bytes` starting at `base + offset`.
///
/// # Safety
/// `base..base + offset + N` must be writable.
unsafe fn write_bytes_at<const N: usize>(base: *mut u8, offset: usize, bytes: &[u8; N]) {
    for (i, &byte) in bytes.iter().enumerate() {
        // SAFETY: caller bounds check.
        unsafe { fstart_core::mmio::write8(base.add(offset + i), byte) };
    }
}

/// Dispatch P2C SPI RPMC commands `0x88` and `0x89` against `spi`.
///
/// # Safety
/// `cmd_buf` points to `size` readable/writable bytes (`8 <= size <= MAX_SIZE`).
unsafe fn handle_rpmc<S: SpiNv>(command: u32, cmd_buf: *mut u8, size: usize, spi: &mut S) -> u32 {
    match command {
        CMD_SPI_RPMC_INC_MC => {
            if size < 48 {
                return PROCESS_ERROR;
            }
            // SAFETY: `size >= 48`.
            let counter_addr = unsafe { read_u32_at(cmd_buf, 8) };
            let counter_data = unsafe { read_bytes_at::<4>(cmd_buf, 12) };
            let signature = unsafe { read_bytes_at::<32>(cmd_buf, 16) };
            spi.rpmc_inc(counter_addr, &counter_data, &signature)
                .err()
                .unwrap_or(OK)
        }
        CMD_SPI_RPMC_REQ_MC => {
            if size < 92 {
                return PROCESS_ERROR;
            }
            // SAFETY: `size >= 92`.
            let counter_addr = unsafe { read_u32_at(cmd_buf, 8) };
            let tag = unsafe { read_bytes_at::<12>(cmd_buf, 12) };
            let signature = unsafe { read_bytes_at::<32>(cmd_buf, 24) };
            let mut out_counter = [0u8; 4];
            let mut out_signature = [0u8; 32];
            match spi.rpmc_req(
                counter_addr,
                &tag,
                &signature,
                &mut out_counter,
                &mut out_signature,
            ) {
                Ok(()) => {
                    // SAFETY: `size >= 92`.
                    unsafe {
                        write_bytes_at(cmd_buf, 56, &out_counter);
                        write_bytes_at(cmd_buf, 60, &out_signature);
                    }
                    OK
                }
                Err(status) => status,
            }
        }
        _ => INVALID,
    }
}

/// Dispatch Gen2 P2C SPI NV commands `0x83..=0x86` against `spi`.
///
/// # Safety
/// `cmd_buf` points to `size` readable/writable bytes (`8 <= size <= MAX_SIZE`).
unsafe fn handle_spi<S: SpiNv>(command: u32, cmd_buf: *mut u8, size: usize, spi: &mut S) -> u32 {
    // Gen2 layouts after the 8-byte {size, status} header:
    //   0x83 INFO : target_nv_id(8), lba(8), block_size(8), num_blocks(8) = 40 B
    //   0x84 READ : target_nv_id(8), lba(8), offset(8), num_bytes(8), data[] = 40+ B
    //   0x85 WRITE: target_nv_id(8), lba(8), offset(8), num_bytes(8), data[] = 40+ B
    //   0x86 ERASE: target_nv_id(8), lba(8), num_blocks(8) = 32 B
    let min_size = match command {
        CMD_SPI_ERASE => 32,
        CMD_SPI_INFO | CMD_SPI_READ | CMD_SPI_WRITE => 40,
        _ => return INVALID,
    };
    if size < min_size {
        return PROCESS_ERROR;
    }
    // SAFETY: `size >= 32` so bytes 8..16 are in bounds.
    let Some(target) = SpiTarget::from_raw(unsafe { read_u64_at(cmd_buf, 8) }) else {
        return PROCESS_ERROR;
    };
    match command {
        CMD_SPI_INFO => match spi.info(target) {
            Ok((block_size, num_blocks)) if block_size != 0 => {
                // SAFETY: `size >= 40`.
                unsafe {
                    write_u64_at(cmd_buf, 16, 0);
                    write_u64_at(cmd_buf, 24, block_size);
                    write_u64_at(cmd_buf, 32, num_blocks);
                }
                OK
            }
            Ok(_) => PROCESS_ERROR,
            Err(status) => status,
        },
        CMD_SPI_READ | CMD_SPI_WRITE => {
            // SAFETY: `size >= 40`.
            let lba = unsafe { read_u64_at(cmd_buf, 16) };
            let offset = unsafe { read_u64_at(cmd_buf, 24) };
            let num_bytes = unsafe { read_u64_at(cmd_buf, 32) };
            let Ok(len) = usize::try_from(num_bytes) else {
                return PROCESS_ERROR;
            };
            if len > size - 40 {
                return PROCESS_ERROR;
            }
            let (block_size, _) = match spi.info(target) {
                Ok(info) if info.0 != 0 => info,
                Ok(_) => return PROCESS_ERROR,
                Err(status) => return status,
            };
            let Some(byte_off) = lba
                .checked_mul(block_size)
                .and_then(|base| base.checked_add(offset))
            else {
                return PROCESS_ERROR;
            };
            // SAFETY: `40 + len <= size` inside the caller's P2C buffer.
            let data = unsafe { core::slice::from_raw_parts_mut(cmd_buf.add(40), len) };
            let res = if command == CMD_SPI_READ {
                spi.read(target, byte_off, data)
            } else {
                spi.write(target, byte_off, data)
            };
            res.err().unwrap_or(OK)
        }
        CMD_SPI_ERASE => {
            // SAFETY: `size >= 32`.
            let lba = unsafe { read_u64_at(cmd_buf, 16) };
            let num_blocks = unsafe { read_u64_at(cmd_buf, 24) };
            spi.erase(target, lba, num_blocks).err().unwrap_or(OK)
        }
        _ => INVALID,
    }
}

/// Answer the PSP's request with an optional SMM [`SpiNv`] backend.
///
/// # Safety
/// As [`ready`]; the PSP only writes the buffer while READY is set;
/// `writeback` is safe to call here.
#[inline(always)]
pub unsafe fn answer_with<S: SpiNv>(
    buffer: *mut u32,
    writeback: unsafe fn(),
    acknowledge: impl FnOnce(),
    spi: Option<&mut S>,
) -> u32 {
    // SAFETY: the caller's contract.
    unsafe {
        // Invalidate cached lines so we observe the PSP's DRAM writes.
        writeback();
        let flags = read32(buffer.add(FLAGS)) & !READY;
        write32(buffer.add(FLAGS), flags);
        let size = read32(buffer.add(SIZE));
        let command = read32(buffer.add(COMMAND));
        let cmd_buf = buffer.add(SIZE).cast::<u8>();
        let checksum_ok =
            if spi.is_some() && flags & CHECKSUM != 0 && (8..=MAX_SIZE).contains(&size) {
                let sum = (0..size as usize)
                    .map(|i| read8(cmd_buf.add(i)))
                    .fold(0u8, u8::wrapping_add);
                sum == (flags & 0xff) as u8
            } else {
                true
            };
        let status = match command {
            _ if !(8..=MAX_SIZE).contains(&size) => INVALID,
            _ if !checksum_ok => CRC_ERROR,
            0x81 | 0x82 => OK,
            CMD_SPI_INFO..=CMD_SPI_ERASE => match spi {
                Some(spi) => handle_spi(command, cmd_buf, size as usize, spi),
                None => UNSUPPORTED,
            },
            CMD_SPI_RPMC_INC_MC | CMD_SPI_RPMC_REQ_MC => match spi {
                Some(spi) => handle_rpmc(command, cmd_buf, size as usize, spi),
                None => UNSUPPORTED,
            },
            0x8a => {
                if spi.is_some() {
                    SPI_UNSUPPORTED
                } else {
                    UNSUPPORTED
                }
            }
            _ => INVALID,
        };
        write32(buffer.add(STATUS), status);
        if status == OK && flags & CHECKSUM != 0 {
            let sum = (0..size as usize)
                .map(|i| read8(cmd_buf.add(i)))
                .fold(0u8, u8::wrapping_add);
            write32(buffer.add(FLAGS), flags & !0xff | u32::from(sum));
        }
        writeback();
        acknowledge();
        command
    }
}

/// Command 0 and READY: the PSP may send its next request. After the SMI
/// that [`answer`]ed ended; no host write to SmiTrig0 may follow.
///
/// # Safety
/// As [`answer`].
#[inline(always)]
pub unsafe fn release(buffer: *mut u32, writeback: unsafe fn()) {
    // SAFETY: the caller's contract.
    unsafe {
        write32(buffer.add(COMMAND), 0);
        let flags = read32(buffer.add(FLAGS));
        write32(buffer.add(FLAGS), flags | READY);
        writeback();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fch::model::Mem;
    use crate::fch::smi::{self, Pending, source};
    use crate::window::Window;
    use std::cell::Cell;

    unsafe fn cached() {}

    /// The PSP: it raises its SMI by setting SmiTrig0\[25\], which latches
    /// the SMI status, and sends its next request (0x82, once) as soon as
    /// it sees READY with command 0: at the worst moment, right after the
    /// host read SmiTrig0 and before it writes it back.
    struct Psp {
        acpi: Mem,
        buffer: *mut u32,
        next: Cell<bool>,
    }
    impl Psp {
        fn request(&self, command: u32) {
            unsafe {
                write32(self.buffer.add(COMMAND), command);
                write32(self.buffer.add(SIZE), 8);
            }
            let trigger = self.acpi.get(smi::TRIGGER0.offset, 4);
            self.acpi.put(
                smi::TRIGGER0.offset,
                4,
                trigger | smi::Trigger0::PSP::SET.value,
            );
            let status = source::PSP.status().offset;
            self.acpi
                .put(status, 4, self.acpi.get(status, 4) | source::PSP.mask());
            self.acpi
                .put(smi::POINTER.offset, 2, (1 << source::PSP.reg) << 1);
        }
        fn poll(&self) {
            let (command, flags) = unsafe {
                (
                    read32(self.buffer.add(COMMAND)),
                    read32(self.buffer.add(FLAGS)),
                )
            };
            if command == 0 && flags & READY != 0 && self.next.replace(false) {
                self.request(0x82);
            }
        }
    }

    /// The FCH's ACPI registers as the host sees them, the PSP acting
    /// after each read of SmiTrig0.
    struct Acpi<'a>(&'a Psp);
    impl Window for Acpi<'_> {
        fn read32(&self, off: u32) -> u32 {
            let value = self.0.acpi.read32(off);
            if off == smi::TRIGGER0.offset {
                self.0.poll();
            }
            value
        }
        fn write32(&self, off: u32, value: u32) {
            self.0.acpi.write32(off, value)
        }
    }

    /// Two requests, the second sent as soon as READY says so, with the
    /// SMI ended (EOS) before or after READY. Whether the second
    /// request's trigger and SMI status are left.
    fn second_request_kept(ready_before_eos: bool) -> bool {
        let mut buffer = [0u32; 16];
        let psp = Psp {
            acpi: Mem::default(),
            buffer: buffer.as_mut_ptr(),
            next: Cell::new(true),
        };
        let acpi = Acpi(&psp);
        unsafe { ready(buffer.as_mut_ptr()) };
        psp.request(0x81);
        let pending = Pending::take(&acpi);
        assert!(pending.has(source::PSP));
        pending.acknowledged(source::PSP);
        let command =
            unsafe { answer(buffer.as_mut_ptr(), cached, || smi::acknowledge_psp(&acpi)) };
        assert_eq!((command, buffer[STATUS]), (0x81, OK));
        if ready_before_eos {
            unsafe { release(buffer.as_mut_ptr(), cached) };
            pending.finish(&acpi);
        } else {
            pending.finish(&acpi);
            unsafe { release(buffer.as_mut_ptr(), cached) };
            // Not before READY: the PSP sends it now.
            assert!(psp.next.get());
            psp.poll();
        }
        assert_eq!(buffer[COMMAND], 0x82);
        let trigger = smi::Trigger0::PSP::SET.value;
        let status = source::PSP.status().offset;
        psp.acpi.get(smi::TRIGGER0.offset, 4) & trigger == trigger
            && psp.acpi.get(status, 4) & source::PSP.mask() != 0
    }

    /// READY after the SMI ended: no host write to SmiTrig0 follows it, and
    /// the next request keeps its trigger. READY before, as AGESA sets it,
    /// and a request that comes while EOS reads and writes SmiTrig0 back
    /// loses its trigger: its SMI never comes.
    #[test]
    fn a_request_sent_right_after_ready_keeps_its_smi() {
        assert!(second_request_kept(false));
        assert!(!second_request_kept(true));
    }

    /// The second request, kept, is answered by the next SMI; then nothing
    /// is left pending.
    #[test]
    fn back_to_back_requests_are_both_answered() {
        let mut buffer = [0u32; 16];
        let psp = Psp {
            acpi: Mem::default(),
            buffer: buffer.as_mut_ptr(),
            next: Cell::new(true),
        };
        let acpi = Acpi(&psp);
        unsafe { ready(buffer.as_mut_ptr()) };
        psp.request(0x81);
        for expected in [0x81, 0x82] {
            let pending = Pending::take(&acpi);
            assert!(pending.has(source::PSP));
            pending.acknowledged(source::PSP);
            let command =
                unsafe { answer(buffer.as_mut_ptr(), cached, || smi::acknowledge_psp(&acpi)) };
            pending.finish(&acpi);
            unsafe { release(buffer.as_mut_ptr(), cached) };
            psp.poll();
            assert_eq!(command, expected);
        }
        let trigger = smi::Trigger0::PSP::SET.value;
        assert_eq!(psp.acpi.get(smi::TRIGGER0.offset, 4) & trigger, 0);
        assert_eq!(buffer[COMMAND], 0);
        assert_eq!(buffer[FLAGS] & READY, READY);
    }

    #[test]
    fn rpmc_is_unsupported_and_ready_returns() {
        let mut buffer = [0u32; 16];
        unsafe { ready(buffer.as_mut_ptr()) };
        assert_eq!(buffer[FLAGS], READY);
        buffer[COMMAND] = 0x88;
        buffer[SIZE] = 8;
        assert_eq!(unsafe { answer(buffer.as_mut_ptr(), cached, || {}) }, 0x88);
        assert_eq!(buffer[STATUS], UNSUPPORTED);
        // Busy until released.
        assert_eq!((buffer[COMMAND], buffer[FLAGS] & READY), (0x88, 0));
        unsafe { release(buffer.as_mut_ptr(), cached) };
        assert_eq!((buffer[COMMAND], buffer[FLAGS] & READY), (0, READY));
        buffer[COMMAND] = 0x99;
        unsafe { answer(buffer.as_mut_ptr(), cached, || {}) };
        assert_eq!(buffer[STATUS], INVALID);
    }

    #[test]
    fn a_checksum_sums_the_command_buffer() {
        let mut buffer = [0u32; 16];
        buffer[COMMAND] = 0x81;
        buffer[FLAGS] = READY | CHECKSUM;
        buffer[SIZE] = 12;
        buffer[4] = 0x0102_0304;
        unsafe { answer(buffer.as_mut_ptr(), cached, || {}) };
        // 12 + status 0 + 1 + 2 + 3 + 4.
        assert_eq!(buffer[FLAGS], CHECKSUM | 22);
        buffer[COMMAND] = 0x81;
        buffer[SIZE] = MAX_SIZE + 1;
        unsafe { answer(buffer.as_mut_ptr(), cached, || {}) };
        assert_eq!(buffer[STATUS], INVALID);
    }

    #[test]
    fn spi_nv_info_read_write_erase_and_busy() {
        struct MockSpi {
            data: Vec<u8>,
            busy: bool,
        }
        impl SpiNv for MockSpi {
            fn info(&mut self, target: SpiTarget) -> Result<(u64, u64), u32> {
                if self.busy {
                    return Err(SPI_BUSY);
                }
                match target {
                    SpiTarget::Nvram => Ok((4096, (self.data.len() / 4096) as u64)),
                    _ => Err(PROCESS_ERROR),
                }
            }
            fn read(&mut self, _: SpiTarget, offset: u64, buf: &mut [u8]) -> Result<(), u32> {
                let off = offset as usize;
                buf.copy_from_slice(&self.data[off..off + buf.len()]);
                Ok(())
            }
            fn write(&mut self, _: SpiTarget, offset: u64, data: &[u8]) -> Result<(), u32> {
                let off = offset as usize;
                self.data[off..off + data.len()].copy_from_slice(data);
                Ok(())
            }
            fn erase(&mut self, _: SpiTarget, lba: u64, num_blocks: u64) -> Result<(), u32> {
                let off = (lba * 4096) as usize;
                let len = (num_blocks * 4096) as usize;
                self.data[off..off + len].fill(0xff);
                Ok(())
            }
        }

        let mut spi = MockSpi {
            data: vec![0xff; 8192],
            busy: false,
        };
        let mut buf = [0u32; 32];

        // 0x83 SPI_INFO for NVRAM (target 0)
        buf[COMMAND] = CMD_SPI_INFO;
        buf[FLAGS] = READY;
        buf[SIZE] = 40;
        buf[STATUS] = 0;
        unsafe { answer_with(buf.as_mut_ptr(), cached, || {}, Some(&mut spi)) };
        assert_eq!(buf[STATUS], OK);
        let cmd_ptr = unsafe { buf.as_mut_ptr().add(SIZE).cast::<u8>() };
        assert_eq!(unsafe { read_u64_at(cmd_ptr, 24) }, 4096);
        assert_eq!(unsafe { read_u64_at(cmd_ptr, 32) }, 2);

        // 0x85 SPI_WRITE 4 bytes at LBA 1 + offset 16
        buf = [0u32; 32];
        buf[COMMAND] = CMD_SPI_WRITE;
        buf[FLAGS] = READY;
        buf[SIZE] = 44;
        let cmd_ptr = unsafe { buf.as_mut_ptr().add(SIZE).cast::<u8>() };
        unsafe {
            write_u64_at(cmd_ptr, 8, 0);
            write_u64_at(cmd_ptr, 16, 1);
            write_u64_at(cmd_ptr, 24, 16);
            write_u64_at(cmd_ptr, 32, 4);
            core::ptr::copy_nonoverlapping(b"TPM!".as_ptr(), cmd_ptr.add(40), 4);
            answer_with(buf.as_mut_ptr(), cached, || {}, Some(&mut spi));
        }
        assert_eq!(buf[STATUS], OK);
        assert_eq!(&spi.data[4096 + 16..4096 + 20], b"TPM!");

        // 0x84 SPI_READ back
        buf = [0u32; 32];
        buf[COMMAND] = CMD_SPI_READ;
        buf[FLAGS] = READY;
        buf[SIZE] = 44;
        let cmd_ptr = unsafe { buf.as_mut_ptr().add(SIZE).cast::<u8>() };
        unsafe {
            write_u64_at(cmd_ptr, 8, 0);
            write_u64_at(cmd_ptr, 16, 1);
            write_u64_at(cmd_ptr, 24, 16);
            write_u64_at(cmd_ptr, 32, 4);
            answer_with(buf.as_mut_ptr(), cached, || {}, Some(&mut spi));
        }
        assert_eq!(buf[STATUS], OK);
        let out = unsafe { core::slice::from_raw_parts(cmd_ptr.add(40), 4) };
        assert_eq!(out, b"TPM!");

        // 0x86 SPI_ERASE LBA 1
        buf = [0u32; 32];
        buf[COMMAND] = CMD_SPI_ERASE;
        buf[FLAGS] = READY;
        buf[SIZE] = 32;
        let cmd_ptr = unsafe { buf.as_mut_ptr().add(SIZE).cast::<u8>() };
        unsafe {
            write_u64_at(cmd_ptr, 8, 0);
            write_u64_at(cmd_ptr, 16, 1);
            write_u64_at(cmd_ptr, 24, 1);
            answer_with(buf.as_mut_ptr(), cached, || {}, Some(&mut spi));
        }
        assert_eq!(buf[STATUS], OK);
        assert_eq!(&spi.data[4096 + 16..4096 + 20], &[0xff; 4]);

        // Busy SPI returns SPI_BUSY (0x0b)
        spi.busy = true;
        buf = [0u32; 32];
        buf[COMMAND] = CMD_SPI_INFO;
        buf[FLAGS] = READY;
        buf[SIZE] = 40;
        unsafe { answer_with(buf.as_mut_ptr(), cached, || {}, Some(&mut spi)) };
        assert_eq!(buf[STATUS], SPI_BUSY);
    }

    #[test]
    fn rpmc_inc_and_req_dispatch() {
        struct MockRpmc {
            last_inc: Option<(u32, [u8; 4], [u8; 32])>,
            last_req: Option<(u32, [u8; 12], [u8; 32])>,
        }
        impl SpiNv for MockRpmc {
            fn info(&mut self, _: SpiTarget) -> Result<(u64, u64), u32> {
                Err(SPI_UNSUPPORTED)
            }
            fn read(&mut self, _: SpiTarget, _: u64, _: &mut [u8]) -> Result<(), u32> {
                Err(SPI_UNSUPPORTED)
            }
            fn write(&mut self, _: SpiTarget, _: u64, _: &[u8]) -> Result<(), u32> {
                Err(SPI_UNSUPPORTED)
            }
            fn erase(&mut self, _: SpiTarget, _: u64, _: u64) -> Result<(), u32> {
                Err(SPI_UNSUPPORTED)
            }
            fn rpmc_inc(
                &mut self,
                counter_addr: u32,
                counter_data: &[u8; 4],
                signature: &[u8; 32],
            ) -> Result<(), u32> {
                self.last_inc = Some((counter_addr, *counter_data, *signature));
                Ok(())
            }
            fn rpmc_req(
                &mut self,
                counter_addr: u32,
                tag: &[u8; 12],
                signature: &[u8; 32],
                out_counter: &mut [u8; 4],
                out_signature: &mut [u8; 32],
            ) -> Result<(), u32> {
                self.last_req = Some((counter_addr, *tag, *signature));
                *out_counter = [0xde, 0xad, 0xbe, 0xef];
                *out_signature = [0x5a; 32];
                Ok(())
            }
        }

        let mut rpmc = MockRpmc {
            last_inc: None,
            last_req: None,
        };

        // 0x88 RPMC_INC_MC
        let mut buf = [0u32; 32];
        buf[COMMAND] = CMD_SPI_RPMC_INC_MC;
        buf[FLAGS] = READY;
        buf[SIZE] = 48;
        let cmd_ptr = unsafe { buf.as_mut_ptr().add(SIZE).cast::<u8>() };
        unsafe {
            write_bytes_at(cmd_ptr, 8, &2u32.to_le_bytes());
            write_bytes_at(cmd_ptr, 12, &[1, 2, 3, 4]);
            write_bytes_at(cmd_ptr, 16, &[0xa5; 32]);
            answer_with(buf.as_mut_ptr(), cached, || {}, Some(&mut rpmc));
        }
        assert_eq!(buf[STATUS], OK);
        assert_eq!(rpmc.last_inc, Some((2, [1, 2, 3, 4], [0xa5; 32])));

        // 0x89 RPMC_REQ_MC
        buf = [0u32; 32];
        buf[COMMAND] = CMD_SPI_RPMC_REQ_MC;
        buf[FLAGS] = READY;
        buf[SIZE] = 92;
        let cmd_ptr = unsafe { buf.as_mut_ptr().add(SIZE).cast::<u8>() };
        unsafe {
            write_bytes_at(cmd_ptr, 8, &1u32.to_le_bytes());
            write_bytes_at(cmd_ptr, 12, &[0x11; 12]);
            write_bytes_at(cmd_ptr, 24, &[0x22; 32]);
            answer_with(buf.as_mut_ptr(), cached, || {}, Some(&mut rpmc));
        }
        assert_eq!(buf[STATUS], OK);
        assert_eq!(rpmc.last_req, Some((1, [0x11; 12], [0x22; 32])));
        assert_eq!(
            unsafe { read_bytes_at::<4>(cmd_ptr, 56) },
            [0xde, 0xad, 0xbe, 0xef]
        );
        assert_eq!(unsafe { read_bytes_at::<32>(cmd_ptr, 60) }, [0x5a; 32]);
    }
}
