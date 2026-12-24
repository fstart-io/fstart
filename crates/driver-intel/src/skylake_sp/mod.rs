// SPDX-License-Identifier: MIT OR Apache-2.0
//! Skylake-SP: the processor side of a Xeon Scalable (first generation)
//! system. The FSP trains memory and links the sockets; this driver gives it
//! the board's configuration and turns what it reports into fstart's types.
//!
//! References: coreboot `soc/intel/xeon_sp` and its `skx` directory.

mod hob;
pub mod iio;
#[rustfmt::skip]
#[expect(
    dead_code,
    reason = "generated for every field, not only those used"
)]
mod upd;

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
pub use hob::MemoryRange;
use iio::{IioPort, IouLanes, PchPort};
use tock_registers::{
    interfaces::{Readable, Writeable},
    register_bitfields,
};
use upd::fspm::FspmUpd;

/// Cache-as-RAM that FSP-T sets up.
pub const CAR_BASE: u32 = 0xfe80_0000;
pub const CAR_SIZE: u32 = 0x20_0000;
/// What FSP-M uses of it, from its start: its own stack and heap. The
/// bootblock's data and stack go above.
pub const FSP_M_CAR_SIZE: u32 = 0x1e_0000;
/// The end of cache-as-RAM belongs to FSP-T (coreboot reserves 256 bytes).
pub const FSP_T_CAR_SIZE: u32 = 0x1000;

const FIRST_MIB: u32 = 1 << 20;

/// The UPD layout version FSP-M checks (coreboot's `FSP_UPD_VERSION`).
const UPD_VERSION: u16 = 0x1947;

/// The configuration of FSP-T, found by the reset path under this name.
/// FSP-T caches the flash; the CPU has its microcode from the FIT already.
#[unsafe(export_name = "_fsp_t_upd")]
static FSP_T_UPD: TempRamConfig = temp_ram_config(0xff00_0000, 0x100_0000);

#[repr(C, align(16))]
struct TempRamConfig([u8; upd::fspt::FsptUpd::SIZE]);

const fn temp_ram_config(code_base: u32, code_size: u32) -> TempRamConfig {
    use upd::fspt::FsptUpd;
    const fn put<const N: usize>(bytes: &mut [u8; FsptUpd::SIZE], at: usize, value: [u8; N]) {
        let mut i = 0;
        while i < N {
            bytes[at + i] = value[i];
            i += 1;
        }
    }
    let mut bytes = [0; FsptUpd::SIZE];
    put(&mut bytes, 0, FsptUpd::SIGNATURE);
    put(&mut bytes, 8, [1]);
    put(
        &mut bytes,
        core::mem::offset_of!(FsptUpd, code_region_base),
        code_base.to_le_bytes(),
    );
    put(
        &mut bytes,
        core::mem::offset_of!(FsptUpd, code_region_length),
        code_size.to_le_bytes(),
    );
    put(&mut bytes, FsptUpd::SIZE - 2, 0x55aau16.to_le_bytes());
    TempRamConfig(bytes)
}

register_bitfields![u32,
    /// MM/VT-d configuration, 00:05.0, offsets 0x90/0x94 (32-bit each).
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

#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// Where FSP-T opens PCI configuration space.
    pub ecam_base: u32,
    /// VT-d, with coherent page walks and device TLBs.
    pub vtd: bool,
    pub hyper_threading: bool,
    /// How blocks of 16 processor lanes are divided into ports. Blocks
    /// without an entry keep the FSP's default.
    pub lanes: &'static [IouLanes],
    pub iio_ports: &'static [IioPort],
    pub pch_ports: &'static [PchPort],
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
#[derive(Debug, Clone, Copy)]
struct Memory {
    /// End of the DRAM below 4 GiB that the FSP left to us.
    low_end: u32,
    high: hob::Ranges,
}

pub struct SkylakeSp {
    config: &'static Config,
    memory: Option<Memory>,
}

/// The address of a table the FSP reads, or 0 for one without entries.
fn table<T>(entries: &'static [T]) -> Result<u32, Error> {
    if entries.is_empty() {
        return Ok(0);
    }
    u32::try_from(entries.as_ptr().expose_provenance())
        .map_err(|_| Error::Call(api::CallError::Unreachable))
}

impl SkylakeSp {
    fn vtd() -> EcamDevice {
        EcamDevice::new(0, 5, 0)
    }

    /// TSEG as the FSP placed it.
    #[must_use]
    pub fn tseg(&self) -> Option<(u32, u32)> {
        let vtd = Self::vtd();
        // SAFETY: 00:05.0 is the MM/VT-d function on every Skylake-SP.
        let (base, limit) = unsafe {
            (
                vtd.register::<u32, TsegBase::Register>(0xa8),
                vtd.register::<u32, TsegLimit::Register>(0xac),
            )
        };
        let (base, last) = (base.read(TsegBase::MIB), limit.read(TsegLimit::MIB));
        (base != 0 && last >= base).then(|| (base << 20, (last - base + 1) << 20))
    }

    fn publish(&mut self, hobs: &HobList<'_>) -> Result<(), Error> {
        let reserved = hobs
            .resource(Guid::FSP_RESERVED_MEMORY)
            .ok_or(Error::NoMemoryMap)?;
        let map = hobs
            .extension(hob::SYSTEM_MEMORY_MAP)
            .and_then(hob::SystemMemory::parse)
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
            "FSP-M: {} MiB DDR4-{}, FSP memory {:#x}+{:#x}",
            map.ranges.bytes() >> 20,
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
        self.memory = Some(Memory {
            low_end,
            high: map.ranges.above_4g(),
        });
        Ok(())
    }

    /// Write distinct values across low DRAM and read them all back, which
    /// finds dead and aliased memory before a stage is loaded there.
    fn check_memory(&self) -> Result<(), ServiceError> {
        let end = self.memory.ok_or(ServiceError::NotInitialized)?.low_end;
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

impl SkylakeSp {
    /// Train memory with FSP-M, which runs in place in the flash.
    ///
    /// # Safety
    /// `fsp_m` must be this platform's FSP-M. The BSP must run alone in the
    /// bootblock, on the cache-as-RAM FSP-T set up with [`FSP_M_CAR_SIZE`]
    /// bytes at its start unused, and call this once.
    pub unsafe fn init_memory(&mut self, fsp_m: Component<'static>) -> Result<(), Error> {
        let identity = fsp_m.identity();
        let mut bytes = [0; FspmUpd::SIZE];
        if fsp_m.config().len() != bytes.len() {
            return Err(Error::WrongFsp);
        }
        bytes.copy_from_slice(fsp_m.config());
        let upd = FspmUpd::from_fsp_header(
            &mut bytes,
            identity.image_id,
            identity.image_revision,
            identity.extended_image_revision,
        )
        .map_err(|_| Error::WrongFsp)?;
        let config = self.config;
        upd.arch_stack_base = CAR_BASE;
        upd.arch_stack_size = FSP_M_CAR_SIZE;
        upd.fspm_upd_version = UPD_VERSION;
        upd.i_io_bifurcation_table_ptr = table(config.lanes)?;
        upd.iio_bifurcation_config_number_of_entries = config.lanes.len() as u32;
        upd.configuration_table_ptr = table(config.iio_ports)?;
        upd.iio_pci_config_number_of_entries = config.iio_ports.len() as u16;
        upd.pci_port_config_ptr = table(config.pch_ports)?;
        upd.pch_pci_config_number_of_entries = config.pch_ports.len() as u16;
        upd.root_port_function_swapping = 0;
        upd.pcie_pll_ssc = 0;
        // The board's bootblock owns the pads.
        upd.gpio_table_ptr = 0;
        upd.gpio_config_number_of_entries = 0;
        upd.v_td_support = u8::from(config.vtd);
        upd.coherency_support = u8::from(config.vtd);
        upd.ats = u8::from(config.vtd);
        upd.hyper_threading_disable = !config.hyper_threading;
        // SAFETY: the caller's contract; the build is the one the layout belongs
        // to, checked above, and the tables are statics.
        let hobs = unsafe { api::memory_init(&fsp_m, &mut bytes) }?;
        self.publish(&hobs)
    }
}

impl MemoryDetector for SkylakeSp {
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
        Ok(u64::from(memory.low_end) + memory.high.bytes())
    }
}

impl IntelNorthbridgeDriver for SkylakeSp {
    type Config = Config;
    type Options = ();
    const ACPI_PCI_ROOT_NAME: &'static str = "PCI0";
    const ACPI_IGD_NAME: &'static str = "GFX0";
    const KNOBS: &'static [fstart_options::Knob<()>] = &[];

    fn board_options(_config: &Config) {}
    fn options(&self) {}
    fn set_options(&mut self, _options: ()) {}

    /// Every IIO stack is a root of its own, which this contract cannot say.
    fn pci_root(&self) -> Result<fstart_pci::PciRoot, fstart_pci::PciEcamError> {
        Err(fstart_pci::PciEcamError::ConfigError)
    }

    fn new_from_config(config: &'static Config) -> Result<Self, ServiceError> {
        Ok(Self {
            config,
            memory: None,
        })
    }

    fn config(&self) -> &'static Config {
        self.config
    }

    /// FSP-T opened PCI configuration space; check that it did so where the
    /// board says, through the legacy ports.
    fn pre_console_init(&mut self) -> Result<(), ServiceError> {
        // SAFETY: a read of the MM/VT-d function's configuration space.
        let base = unsafe { fstart_pci::cf8::read32(0, 5, 0, 0x90) };
        if mmcfg_base(base) != self.config.ecam_base {
            return Err(ServiceError::HardwareError);
        }
        ecam::init(self.config.ecam_base as usize);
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

    #[test]
    fn temp_ram_config_caches_the_flash() {
        let bytes = temp_ram_config(0xff00_0000, 0x100_0000).0;
        let upd = upd::fspt::FsptUpd::read_defaults(&bytes).unwrap();
        assert_eq!({ upd.code_region_base }, 0xff00_0000);
        assert_eq!({ upd.code_region_length }, 0x100_0000);
        assert_eq!({ upd.microcode_region_length }, 0);
        assert_eq!(bytes[8], 1);
        assert_eq!(bytes[0x7e..], [0xaa, 0x55]);
    }
}
