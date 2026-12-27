// SPDX-License-Identifier: MIT OR Apache-2.0
//! Skylake-SP: the first generation of [Xeon Scalable](crate::xeon_sp).

mod hob;
pub mod iio;
mod imc;
mod pcu;
mod uds;
#[rustfmt::skip]
#[expect(
    dead_code,
    reason = "generated for every field, not only those used"
)]
mod upd;

use crate::xeon_sp::{
    self, CAR_BASE, CODE_REGION_BASE, CODE_REGION_LENGTH, CStates, Error, Generation, IioStack,
    SystemMemory, ThermalDesignPower, XeonSp,
};
use alloc::vec::Vec;
use fstart_core::memory_info::MemoryDevice;
use fstart_fsp::{Component, api, hob::HobList};
use iio::{IioPort, IouLanes, PchPort};
use upd::{fspm::FspmUpd, fsps::FspsUpd, fspt::FsptUpd};

/// What FSP-M uses of cache-as-RAM, from its start: its own stack and heap.
/// The bootblock's data and stack go above.
pub const FSP_M_CAR_SIZE: u32 = 0x1e_0000;

/// The UPD layout version FSP-M checks (coreboot's `FSP_UPD_VERSION`).
const UPD_VERSION: u16 = 0x1947;

pub type TempRamConfig = xeon_sp::TempRamConfig<{ FsptUpd::SIZE }>;
pub const TEMP_RAM_CONFIG: TempRamConfig = TempRamConfig::new(FsptUpd::SIGNATURE);
const _: () = {
    assert!(core::mem::offset_of!(FsptUpd, code_region_base) == CODE_REGION_BASE);
    assert!(core::mem::offset_of!(FsptUpd, code_region_length) == CODE_REGION_LENGTH);
};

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
    /// Slots wired to each memory channel.
    pub dimms_per_channel: u8,
}

/// The address of a table the FSP reads, or 0 for one without entries.
fn table<T>(entries: &'static [T]) -> Result<u32, Error> {
    if entries.is_empty() {
        return Ok(0);
    }
    u32::try_from(entries.as_ptr().expose_provenance())
        .map_err(|_| Error::Call(api::CallError::Unreachable))
}

pub struct Skylake;
pub type SkylakeSp = XeonSp<Skylake>;

#[cfg(not(target_os = "none"))]
impl SkylakeSp {
    /// Describe two sockets with 64 GiB each without reading any, for
    /// `check-acpi`.
    pub fn set_host_acpi_baseline(&mut self) {
        const GIB: u64 = 1 << 30;
        let ranges = [(0, 2, 0), (4, 62, 0), (66, 64, 1)];
        self.describe_host(
            uds::stacks(uds::TIOGA_PASS).expect("the block of a Tioga Pass"),
            (ranges.into_iter())
                .map(|(base, size, socket)| xeon_sp::MemoryRange {
                    base: base * GIB,
                    size: size * GIB,
                    socket,
                })
                .collect(),
        );
    }
}

impl Generation for Skylake {
    type Config = Config;
    const MEMORY_MAP_DEVICE: u8 = 5;
    /// C1, C1E and C6.
    const C_STATES: CStates = &[(0x00, 2, 1000), (0x01, 10, 500), (0x20, 133, 200)];

    fn ecam_base(config: &Config) -> u32 {
        config.ecam_base
    }

    unsafe fn init_memory(
        config: &'static Config,
        fsp_m: &Component<'static>,
    ) -> Result<HobList<'static>, Error> {
        let mut bytes = xeon_sp::fsp_defaults::<{ FspmUpd::SIZE }>(fsp_m)?;
        let identity = fsp_m.identity();
        let upd = FspmUpd::from_fsp_header(
            &mut bytes,
            identity.image_id,
            identity.image_revision,
            identity.extended_image_revision,
        )
        .map_err(|_| Error::WrongFsp)?;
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
        let hobs = unsafe { api::memory_init(fsp_m, &mut bytes) }?;
        imc::start(&hobs)?;
        Ok(hobs)
    }

    fn memory_map(data: &'static [u8]) -> Option<SystemMemory> {
        hob::parse(data)
    }

    fn memory_devices(config: &Config, data: &[u8]) -> Option<Vec<MemoryDevice>> {
        hob::devices(data, config.dimms_per_channel.into())
    }

    /// The defaults fit: the options are for another PCH.
    unsafe fn init_silicon(
        _config: &'static Config,
        fsp_s: &Component<'static>,
    ) -> Result<api::Silicon, Error> {
        let mut bytes = xeon_sp::fsp_defaults::<{ FspsUpd::SIZE }>(fsp_s)?;
        let identity = fsp_s.identity();
        FspsUpd::from_fsp_header(
            &mut bytes,
            identity.image_id,
            identity.image_revision,
            identity.extended_image_revision,
        )
        .map_err(|_| Error::WrongFsp)?;
        // SAFETY: the caller's contract; the build is the one checked above.
        Ok(unsafe { api::Silicon::init(fsp_s, &mut bytes) }?)
    }

    fn iio_stacks(hobs: &HobList<'static>) -> Option<xeon_sp::IioStacks> {
        hobs.extension(uds::UNIVERSAL_DATA).and_then(uds::stacks)
    }

    fn prepare_processors(stacks: &[IioStack]) -> Result<(), Error> {
        pcu::initialize(stacks)
    }

    fn complete(stacks: &[IioStack], power: ThermalDesignPower) -> Result<(), Error> {
        pcu::complete(stacks, power)?;
        imc::check_sensors(stacks);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_ram_config_caches_the_flash() {
        let bytes = TEMP_RAM_CONFIG;
        let upd = FsptUpd::read_defaults(bytes.bytes()).unwrap();
        assert_eq!({ upd.code_region_base }, 0xff00_0000);
        assert_eq!({ upd.code_region_length }, 0x100_0000);
        assert_eq!({ upd.microcode_region_length }, 0);
    }
}
