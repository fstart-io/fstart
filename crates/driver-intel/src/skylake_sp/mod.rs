// SPDX-License-Identifier: MIT OR Apache-2.0
//! Skylake-SP: the first generation of [Xeon Scalable](crate::xeon_sp).

mod decoder;
mod hob;
pub mod iio;
mod imc;
mod ioapic;
mod pcu;
pub(crate) mod ubox;
mod uds;
mod uncore;
#[rustfmt::skip]
#[expect(
    dead_code,
    reason = "generated for every field, not only those used"
)]
mod upd;

use crate::southbridge::pirq::PciPin;
use crate::xeon_sp::{
    self, Access, Bridge, CAR_BASE, CODE_REGION_BASE, CODE_REGION_LENGTH, CStates, Error,
    Generation, MemoryRange, SYSTEM_MEMORY_MAP, StackIoApic, SystemMemory, ThermalDesignPower,
    XeonSp,
};
use alloc::vec::Vec;
use fstart_core::memory_info::MemoryDevice;
use fstart_fsp::{Component, Identity, ImageError, api, hob::HobList};
use iio::{IioPort, IouLanes, PchPort};
use uncore::Uncore;
use upd::{fspm::FspmUpd, fsps::FspsUpd, fspt::FsptUpd};

/// What FSP-M uses of cache-as-RAM, from its start: its own stack and heap.
/// The bootblock's data and stack go above.
pub const FSP_M_CAR_SIZE: u32 = 0x1e_0000;

/// The UPD layout version FSP-M checks (coreboot's `FSP_UPD_VERSION`).
const UPD_VERSION: u16 = 0x1947;

/// The FSP build all of the layouts are for.
pub const FSP_BUILD: Identity = Identity {
    image_id: FspmUpd::IMAGE_ID,
    image_revision: FspmUpd::IMAGE_REVISION,
    extended_image_revision: FspmUpd::EXTENDED_IMAGE_REVISION,
};
const _: () = {
    assert!(FsptUpd::IMAGE_REVISION == FSP_BUILD.image_revision);
    assert!(FspsUpd::IMAGE_REVISION == FSP_BUILD.image_revision);
};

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

/// The address and the number of entries of a table the FSP reads; none have no
/// address.
fn table<T, N: TryFrom<usize>>(entries: &'static [T]) -> Result<(u32, N), Error> {
    let count = N::try_from(entries.len()).map_err(|_| api::CallError::Unreachable)?;
    let address = match entries {
        [] => 0,
        _ => api::address(entries)?,
    };
    Ok((address, count))
}

pub struct Skylake;
pub type SkylakeSp = XeonSp<Skylake>;
type Topology = xeon_sp::Topology<Uncore>;

/// What the FSP and its hand-off blocks take.
const SOCKETS: usize = 2;
/// Of one socket.
const STACKS: usize = 6;
const _: () = assert!(SOCKETS <= xeon_sp::MAX_SOCKETS && STACKS <= xeon_sp::MAX_STACKS);

#[cfg(not(target_os = "none"))]
impl SkylakeSp {
    /// Describe two sockets with 64 GiB each without reading any, for
    /// `check-acpi`.
    pub fn set_host_acpi_baseline(&mut self) {
        const GIB: u64 = 1 << 30;
        let ranges = [(0, 2, 0), (4, 62, 0), (66, 64, 1)];
        self.describe_host(
            uds::topology(uds::TIOGA_PASS).expect("the block of a Tioga Pass"),
            (ranges.into_iter())
                .map(|(base, size, socket)| xeon_sp::MemoryRange {
                    base: base * GIB,
                    size: size * GIB,
                    socket: xeon_sp::SocketId::new(socket),
                })
                .collect(),
        );
    }
}

impl Generation for Skylake {
    type Config = Config;
    type Uncore = Uncore;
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
        let mut bytes = fsp_m.defaults::<{ FspmUpd::SIZE }>(FSP_BUILD)?;
        let upd = FspmUpd::from_upd_bytes(&mut bytes).map_err(|_| ImageError::OutOfBounds)?;
        upd.arch_stack_base = CAR_BASE;
        upd.arch_stack_size = FSP_M_CAR_SIZE;
        upd.fspm_upd_version = UPD_VERSION;
        (
            upd.i_io_bifurcation_table_ptr,
            upd.iio_bifurcation_config_number_of_entries,
        ) = table(config.lanes)?;
        (
            upd.configuration_table_ptr,
            upd.iio_pci_config_number_of_entries,
        ) = table(config.iio_ports)?;
        (
            upd.pci_port_config_ptr,
            upd.pch_pci_config_number_of_entries,
        ) = table(config.pch_ports)?;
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
        Ok(unsafe { api::memory_init(fsp_m, &mut bytes) }?)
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
        let mut bytes = fsp_s.defaults::<{ FspsUpd::SIZE }>(FSP_BUILD)?;
        FspsUpd::from_upd_bytes(&mut bytes).map_err(|_| ImageError::OutOfBounds)?;
        // SAFETY: the caller's contract; the build is the one checked above.
        Ok(unsafe { api::Silicon::init(fsp_s, &mut bytes) }?)
    }

    fn topology(hobs: &HobList<'static>) -> Result<Topology, Error> {
        uds::topology(hobs.extension(uds::UNIVERSAL_DATA).ok_or(Error::Topology)?)
    }

    fn start_memory(
        topology: &Topology,
        hobs: &HobList<'static>,
        ranges: &[MemoryRange],
    ) -> Result<(), Error> {
        let map = (hobs.extension(SYSTEM_MEMORY_MAP)).ok_or(Error::NoMemoryMap)?;
        imc::start(topology, map, ranges)
    }

    fn prepare(topology: &Topology) -> Result<(), Error> {
        (topology.sockets()).try_for_each(|socket| socket.uncore.decoder.open())?;
        (topology.boot_last()).try_for_each(|socket| socket.uncore.pcu.initialize())
    }

    fn complete(topology: &Topology, power: ThermalDesignPower) -> Result<(), Error> {
        // The boot processor's ends it for the system.
        (topology.boot_last()).try_for_each(|socket| socket.uncore.pcu.complete(power))?;
        imc::check_sensors(topology);
        Ok(())
    }

    unsafe fn lock(topology: &Topology, access: Access) -> Result<(), Error> {
        // SAFETY: DRAM since `prepare`; the caller parked the other processors.
        unsafe { decoder::flush() };
        (topology.sockets()).try_for_each(|socket| socket.uncore.decoder.lock(access))
    }

    fn gsi(bridge: &Bridge<'_>, slot: u8, pin: PciPin) -> Option<u8> {
        ioapic::gsi(bridge, slot, pin)
    }

    fn io_apic(bridge: &Bridge<'_>) -> Option<StackIoApic> {
        ioapic::find(bridge)
    }

    #[cfg(not(target_os = "none"))]
    fn baseline_io_apic(bridge: &Bridge<'_>) -> Option<StackIoApic> {
        Some(ioapic::baseline(bridge))
    }
}
