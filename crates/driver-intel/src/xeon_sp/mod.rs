// SPDX-License-Identifier: MIT OR Apache-2.0
//! The processor side of Xeon Scalable systems, whose FSP trains memory and
//! links the sockets. [`XeonSp`] turns what the FSP reports into fstart's
//! types; a [`Generation`] gives the FSP the board's configuration.
//!
//! Reference: coreboot `soc/intel/xeon_sp`.

mod memory;
mod stack;

use crate::{BootPath, IntelNorthbridgeDriver};
use fstart_core::{
    mmio::MmioRegister,
    services::{
        ServiceError,
        memory_detect::{E820Entry, E820Kind, MemoryDetector},
    },
};
use fstart_fsp::{
    Component, api,
    hob::{Guid, HobList, ResourceKind},
};
use fstart_pci::ecam::{self, EcamDevice};
pub(crate) use memory::{MEMORY_UNIT, RESERVED, SYSTEM_MEMORY_MAP, VOLATILE, bytes};
pub use memory::{MemoryRange, Ranges, SystemMemory};
pub use stack::{IioStack, IioStacks};
use tock_registers::{
    interfaces::{Readable, Writeable},
    register_bitfields,
};

/// Cache-as-RAM that FSP-T sets up.
pub const CAR_BASE: u32 = 0xfe80_0000;
pub const CAR_SIZE: u32 = 0x20_0000;
/// The end of cache-as-RAM belongs to FSP-T (coreboot reserves 256
/// bytes).
pub const FSP_T_CAR_SIZE: u32 = 0x1000;

/// What differs between processor generations before the ramstage.
pub trait Generation: 'static {
    type Config: 'static;
    /// The device on bus 0 whose function 0 has the memory map registers.
    const MEMORY_MAP_DEVICE: u8;

    /// Reject a configuration the FSP would not take.
    fn check(_config: &Self::Config) -> Result<(), ServiceError> {
        Ok(())
    }

    /// Where FSP-T opens PCI configuration space.
    fn ecam_base(config: &Self::Config) -> u32;

    /// Call FSP-M with the board's configuration.
    ///
    /// # Safety
    /// As [`XeonSp::init_memory`].
    unsafe fn init_memory(
        config: &'static Self::Config,
        fsp_m: &Component<'static>,
    ) -> Result<HobList<'static>, Error>;

    /// Read the data of the system memory map hand-off block.
    fn memory_map(data: &'static [u8]) -> Option<SystemMemory>;

    /// The I/O stacks FSP-M gave buses and address space.
    fn iio_stacks(_hobs: &HobList<'static>) -> Option<IioStacks> {
        None
    }
}

/// The configuration of FSP-T, which the reset path passes to it from flash.
/// The generations' layouts differ only in length.
#[repr(C, align(16))]
pub struct TempRamConfig<const N: usize>([u8; N]);

/// Offsets the generated layouts are checked against.
pub(crate) const CODE_REGION_BASE: usize = 0x28;
pub(crate) const CODE_REGION_LENGTH: usize = 0x2c;

impl<const N: usize> TempRamConfig<N> {
    /// Cache the last 16 MiB below 4 GiB, the flash. The CPU has its
    /// microcode from the FIT already.
    pub(crate) const fn new(signature: [u8; 8]) -> Self {
        const fn put<const N: usize, const M: usize>(
            bytes: &mut [u8; N],
            at: usize,
            value: [u8; M],
        ) {
            let mut i = 0;
            while i < M {
                bytes[at + i] = value[i];
                i += 1;
            }
        }
        let mut bytes = [0; N];
        put(&mut bytes, 0, signature);
        put(&mut bytes, 8, [1]);
        put(&mut bytes, CODE_REGION_BASE, 0xff00_0000u32.to_le_bytes());
        put(&mut bytes, CODE_REGION_LENGTH, 0x100_0000u32.to_le_bytes());
        put(&mut bytes, N - 2, 0x55aau16.to_le_bytes());
        Self(bytes)
    }

    #[cfg(test)]
    pub(crate) fn bytes(&self) -> &[u8; N] {
        &self.0
    }
}

/// The default configuration of FSP-M. Its layout is only known for the build
/// the generation's `from_fsp_header` accepts.
pub(crate) fn fsp_m_defaults<const N: usize>(fsp_m: &Component<'_>) -> Result<[u8; N], Error> {
    fsp_m.config().try_into().map_err(|_| Error::WrongFsp)
}

const FIRST_MIB: u32 = 1 << 20;

register_bitfields![u32,
    /// MM/VT-d configuration, offsets 0x90/0x94 (32-bit each).
    MmcfgBase [ BASE OFFSET(26) NUMBITS(6) [] ],
    /// Offset 0xa8 (32-bit), first MiB of TSEG.
    TsegBase [ MIB OFFSET(20) NUMBITS(12) [] ],
    /// Offset 0xac (32-bit), last MiB of TSEG.
    TsegLimit [ MIB OFFSET(20) NUMBITS(12) [] ]
];

/// The address in the low half of the `MMCFG_BASE` register.
fn mmcfg_base(register: u32) -> u32 {
    MmcfgBase::BASE.val(MmcfgBase::BASE.read(register)).value
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The FSP is not the build the configuration layouts belong to.
    WrongFsp,
    Call(api::CallError),
    /// The FSP did not say where memory is.
    NoMemoryMap,
}

impl From<api::CallError> for Error {
    fn from(error: api::CallError) -> Self {
        Self::Call(error)
    }
}

/// Usable DRAM after memory init.
#[derive(Debug, Clone)]
struct Memory {
    /// End of the DRAM below 4 GiB that the FSP left to us.
    low_end: u32,
    high: Ranges,
}

/// The processors of generation `G`.
pub struct XeonSp<G: Generation> {
    config: &'static G::Config,
    memory: Option<Memory>,
}

impl<G: Generation> XeonSp<G> {
    /// Train memory with FSP-M, which runs in place in the flash.
    ///
    /// # Safety
    /// `fsp_m` must be this platform's FSP-M. The BSP must run alone in the
    /// bootblock, on the cache-as-RAM FSP-T set up, and call this once. The
    /// part of it the generation leaves to FSP-M must be unused, and the stack
    /// must have the room the generation asks for.
    pub unsafe fn init_memory(&mut self, fsp_m: Component<'static>) -> Result<(), Error> {
        // SAFETY: the caller's contract.
        let hobs = unsafe { G::init_memory(self.config, &fsp_m) }?;
        self.publish(&hobs)
    }

    fn vtd() -> EcamDevice {
        EcamDevice::new(0, G::MEMORY_MAP_DEVICE, 0)
    }

    /// TSEG as the FSP placed it.
    #[must_use]
    pub fn tseg(&self) -> Option<(u32, u32)> {
        let vtd = Self::vtd();
        // SAFETY: the generation's MM/VT-d function.
        let (base, limit) = unsafe {
            (
                vtd.register::<u32, TsegBase::Register>(0xa8),
                vtd.register::<u32, TsegLimit::Register>(0xac),
            )
        };
        let (base, last) = (base.read(TsegBase::MIB), limit.read(TsegLimit::MIB));
        (base != 0 && last >= base).then(|| (base << 20, (last - base + 1) << 20))
    }

    fn publish(&mut self, hobs: &HobList<'static>) -> Result<(), Error> {
        let reserved = hobs
            .resource(Guid::FSP_RESERVED_MEMORY)
            .ok_or(Error::NoMemoryMap)?;
        let map = hobs
            .extension(SYSTEM_MEMORY_MAP)
            .and_then(G::memory_map)
            .ok_or(Error::NoMemoryMap)?;
        // The memory below is tested and handed out as RAM.
        let low_end = u32::try_from(reserved.start)
            .ok()
            .filter(|_| reserved.kind == ResourceKind::ReservedMemory && reserved.length != 0)
            .filter(|end| *end > 2 * FIRST_MIB && end.is_multiple_of(4096))
            .filter(|end| self.tseg().is_none_or(|(tseg, _)| *end <= tseg))
            .filter(|end| {
                let end = u64::from(*end);
                map.ranges
                    .iter()
                    .any(|dram| dram.base == 0 && end <= dram.size)
            })
            .ok_or(Error::NoMemoryMap)?;
        fstart_log::info!(
            "FSP-M: {} MiB at {} MT/s, FSP memory {:#x}+{:#x}",
            bytes(&map.ranges) >> 20,
            map.speed,
            reserved.start,
            reserved.length
        );
        for range in map.ranges.iter() {
            fstart_log::info!(
                "DRAM: {:#x}+{:#x} on socket {}",
                range.base,
                range.size,
                range.socket
            );
        }
        for stack in G::iio_stacks(hobs).iter().flatten() {
            fstart_log::info!(
                "PCI root: socket {} stack {}, buses {:#x} to {:#x}",
                stack.socket,
                stack.index,
                stack.first_bus,
                stack.last_bus
            );
            for window in [stack.io, stack.mem32, stack.mem64] {
                fstart_log::info!(
                    "  {:#x} to {:#x}",
                    window.base,
                    window.end().wrapping_sub(1)
                );
            }
            fstart_log::info!("  VT-d at {:#x}", stack.vtd.unwrap_or(0));
        }
        self.memory = Some(Memory {
            low_end,
            high: map.above_4g(),
        });
        Ok(())
    }

    /// Write distinct values across low DRAM and read them all back, which
    /// finds dead and aliased memory before a stage is loaded there.
    fn check_memory(&self) -> Result<(), ServiceError> {
        let end = self
            .memory
            .as_ref()
            .ok_or(ServiceError::NotInitialized)?
            .low_end;
        let cells = || {
            core::iter::successors(Some(FIRST_MIB), |at| at.checked_mul(2))
                .take_while(move |at| *at < end)
                .chain([end - 64])
        };
        // SAFETY: DRAM the FSP reported as free, and nothing is in it yet.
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
}

impl<G: Generation> MemoryDetector for XeonSp<G> {
    fn detect_memory(&self, entries: &mut [E820Entry]) -> Result<usize, ServiceError> {
        let memory = self.memory.as_ref().ok_or(ServiceError::NotInitialized)?;
        let ram = |base, size| E820Entry::new(base, size, E820Kind::Ram);
        let low = [
            ram(0, 0xa_0000),
            ram(1 << 20, u64::from(memory.low_end) - (1 << 20)),
        ];
        let high = memory.high.iter().map(|range| ram(range.base, range.size));
        let mut count = 0;
        for entry in low.into_iter().chain(high) {
            *entries.get_mut(count).ok_or(ServiceError::InvalidParam)? = entry;
            count += 1;
        }
        Ok(count)
    }

    fn total_ram_bytes(&self) -> Result<u64, ServiceError> {
        let memory = self.memory.as_ref().ok_or(ServiceError::NotInitialized)?;
        Ok(u64::from(memory.low_end) + bytes(&memory.high))
    }
}

impl<G: Generation> IntelNorthbridgeDriver for XeonSp<G> {
    type Config = G::Config;
    type Options = ();
    const ACPI_PCI_ROOT_NAME: &'static str = "PCI0";
    const ACPI_IGD_NAME: &'static str = "GFX0";
    const KNOBS: &'static [fstart_options::Knob<()>] = &[];

    fn board_options(_config: &G::Config) {}
    fn options(&self) {}
    fn set_options(&mut self, _options: ()) {}

    /// Every IIO stack is a root of its own, which this contract cannot say.
    fn pci_root(&self) -> Result<fstart_pci::PciRoot, fstart_pci::PciEcamError> {
        Err(fstart_pci::PciEcamError::ConfigError)
    }

    fn new_from_config(config: &'static G::Config) -> Result<Self, ServiceError> {
        G::check(config)?;
        Ok(Self {
            config,
            memory: None,
        })
    }

    fn config(&self) -> &'static G::Config {
        self.config
    }

    /// FSP-T opened PCI configuration space; check that it did so where the
    /// board says, through the legacy ports.
    fn pre_console_init(&mut self) -> Result<(), ServiceError> {
        // SAFETY: a read of the MM/VT-d function's configuration space.
        let base = unsafe { fstart_pci::cf8::read32(0, G::MEMORY_MAP_DEVICE, 0, 0x90) };
        if mmcfg_base(base) != G::ecam_base(self.config) {
            return Err(ServiceError::HardwareError);
        }
        ecam::init(G::ecam_base(self.config) as usize);
        Ok(())
    }

    fn early_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    fn set_boot_path(&mut self, _boot_path: BootPath) {}

    fn early_post_dram_init(&mut self) -> Result<(), ServiceError> {
        if let Some((base, size)) = self.tseg() {
            fstart_log::info!("TSEG: {:#x}+{:#x}", base, size);
        }
        self.check_memory()
    }

    fn bootstrap_ram_end(&self) -> Result<u64, ServiceError> {
        self.memory
            .as_ref()
            .map(|memory| u64::from(memory.low_end))
            .ok_or(ServiceError::NotInitialized)
    }

    fn stage_local_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mmcfg_base_drops_the_reserved_bits() {
        assert_eq!(mmcfg_base(0x8000_0001), 0x8000_0000);
        assert_eq!(mmcfg_base(0xfc00_0000), 0xfc00_0000);
    }
}
