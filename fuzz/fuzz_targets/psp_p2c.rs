//! The PSP's requests to SMM: whatever its buffer holds, the handler stays
//! inside the buffer and asks the flash for nothing but what a request names.
#![no_main]

use fstart_driver_amd::psp::command::P2C_BUFFER_SIZE;
use fstart_driver_amd::psp::p2c::{self, SpiNv, SpiTarget};
use libfuzzer_sys::fuzz_target;

/// The mailbox's dwords, and the canary behind them.
const DWORDS: usize = P2C_BUFFER_SIZE as usize / 4;
const CANARY: u32 = 0x5afe_c0de;
/// Where a request has its data, from its size on.
const DATA: usize = 40;

struct Flash {
    bytes: Vec<u8>,
    /// Longest transfer the mailbox has room for.
    limit: usize,
}

impl Flash {
    fn range(&self, offset: u64, len: usize) -> Result<std::ops::Range<usize>, u32> {
        assert!(len <= self.limit, "{len} bytes");
        let start = usize::try_from(offset).map_err(|_| p2c::PROCESS_ERROR)?;
        let end = start.checked_add(len).ok_or(p2c::PROCESS_ERROR)?;
        (end <= self.bytes.len())
            .then_some(start..end)
            .ok_or(p2c::PROCESS_ERROR)
    }
}

impl SpiNv for Flash {
    fn info(&mut self, _: SpiTarget) -> Result<(u64, u64), u32> {
        Ok((0x1000, self.bytes.len() as u64 / 0x1000))
    }
    fn read(&mut self, _: SpiTarget, offset: u64, buf: &mut [u8]) -> Result<(), u32> {
        let range = self.range(offset, buf.len())?;
        buf.copy_from_slice(&self.bytes[range]);
        Ok(())
    }
    fn write(&mut self, _: SpiTarget, offset: u64, data: &[u8]) -> Result<(), u32> {
        let range = self.range(offset, data.len())?;
        self.bytes[range].copy_from_slice(data);
        Ok(())
    }
    fn erase(&mut self, _: SpiTarget, _: u64, _: u64) -> Result<(), u32> {
        Ok(())
    }
    fn rpmc_inc(&mut self, _: u32, _: &[u8; 4], _: &[u8; 32]) -> Result<(), u32> {
        Ok(())
    }
    fn rpmc_req(
        &mut self,
        _: u32,
        _: &[u8; 12],
        _: &[u8; 32],
        counter: &mut [u8; 4],
        signature: &mut [u8; 32],
    ) -> Result<(), u32> {
        counter.fill(1);
        signature.fill(2);
        Ok(())
    }
}

unsafe fn coherent() {}

fuzz_target!(|data: &[u8]| {
    let mut flash = Flash {
        bytes: vec![0xff; 0x4000],
        limit: p2c::MAX_SIZE as usize - DATA,
    };
    let mut buffer = vec![0u32; DWORDS];
    buffer.push(CANARY);
    // One request after the other, as the PSP sends them. The first byte says
    // whether the handler has the flash.
    for request in data.chunks(257) {
        let (&with_flash, request) = request.split_first().expect("chunks aren't empty");
        for (dword, bytes) in buffer[..DWORDS].iter_mut().zip(request.chunks(4)) {
            let mut le = [0; 4];
            le[..bytes.len()].copy_from_slice(bytes);
            *dword = u32::from_le_bytes(le);
        }
        let mailbox = buffer.as_mut_ptr();
        // SAFETY: the buffer is as large as the mailbox, and only this
        // thread uses it.
        unsafe {
            p2c::answer_with(
                mailbox,
                coherent,
                || (),
                (with_flash & 1 == 0).then_some(&mut flash),
            );
            p2c::release(mailbox, coherent);
        }
        assert_eq!(buffer[DWORDS], CANARY);
    }
});
