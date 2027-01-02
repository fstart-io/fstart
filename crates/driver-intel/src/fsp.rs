// SPDX-License-Identifier: MIT OR Apache-2.0
//! What a processor and its PCH do alike where Intel's FSP trains the memory and
//! sets up the silicon. The platform calls these around its own steps.

use crate::restart::Restart;
use crate::{IntelNorthbridgeDriver, IntelSouthbridgeDriver};
use fstart_core::{
    mmio::MmioRegister,
    services::{ServiceError, memory_detect::MemoryDetector},
};
use fstart_fsp::{
    Component, Reset,
    api::{Failure, Silicon},
};
use tock_registers::interfaces::{Readable, Writeable};

/// Write distinct values across the DRAM from 1 MiB up to `end` and read them
/// all back, which finds dead and aliased memory before a stage is loaded there.
///
/// # Safety
/// It must be DRAM, with nothing in it yet.
pub unsafe fn check_memory(end: u32) -> Result<(), ServiceError> {
    const FIRST_MIB: u32 = 1 << 20;
    if end <= 2 * FIRST_MIB {
        return Err(ServiceError::InvalidParam);
    }
    let cells = || {
        core::iter::successors(Some(FIRST_MIB), |at| at.checked_mul(2))
            .take_while(move |at| *at < end)
            .chain([end - 64])
    };
    // SAFETY: the caller's DRAM.
    let cell = |at: u32| unsafe { MmioRegister::<u32>::new(at as usize) };
    for seed in [0x5555_5555, 0xaaaa_aaaa] {
        cells().for_each(|at| cell(at).set(at ^ seed));
        if let Some(bad) = cells().find(|at| cell(*at).get() != at ^ seed) {
            fstart_log::error!("DRAM test failed at {:#x}", bad);
            return Err(ServiceError::HardwareError);
        }
    }
    fstart_log::info!("DRAM test passed up to {:#x}", end);
    Ok(())
}

/// A processor that calls the FSP, in the order of the boot.
pub trait FspProcessor: IntelNorthbridgeDriver + MemoryDetector {
    type Error: Failure;

    /// Where the DRAM below 4 GiB ends that the FSP left to us.
    fn bootstrap_ram_end(&self) -> Result<u32, ServiceError>;
    /// The address of the FSP's hand-off blocks, in memory it reserved.
    fn memory_handoff(&self) -> Option<u64>;
    /// Take over in the ramstage what [`Self::memory_handoff`] returned in the
    /// bootblock, before memory is detected.
    ///
    /// # Safety
    /// `handoff` must come from the same platform's driver earlier in this boot,
    /// and what it refers to must still be in place.
    unsafe fn adopt_memory(&mut self, handoff: u64) -> Result<(), ServiceError>;
    /// Initialize the silicon with FSP-S, which runs in place in the flash. The
    /// caller tells the result about the later phases of the boot.
    ///
    /// # Safety
    /// `fsp_s` must be this platform's FSP-S and stay in place for the stage.
    /// Only once, on the BSP on a DRAM stack, before PCI is enumerated. No other
    /// processor may run code that needs what the FSP changes.
    unsafe fn init_silicon(&mut self, fsp_s: Component<'static>) -> Result<Silicon, Self::Error>;
}

/// The PCH of an [`FspProcessor`].
pub trait FspPch: IntelSouthbridgeDriver {
    /// The decodes the console needs.
    fn open_decodes(&mut self) -> Result<(), ServiceError>;
    /// Prepare the reset the FSP asked for.
    fn fsp_restart(&self, reset: Reset) -> Result<Restart, ServiceError>;
    /// Lock what the FSP leaves to the firmware, with SMM installed.
    fn lock(&mut self) -> Result<(), ServiceError>;
}
