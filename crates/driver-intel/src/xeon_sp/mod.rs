// SPDX-License-Identifier: MIT OR Apache-2.0
//! The processor side of Xeon Scalable systems, whose FSP trains memory and
//! links the sockets. [`XeonSp`] turns what the FSP reports into fstart's
//! types; a [`Generation`] gives the FSP the board's configuration.

mod acpi;
mod memory;
mod smram;
mod topology;

use crate::{IntelNorthbridgeDriver, MemoryInventory, southbridge::pirq::PciPin};
pub use acpi::{CStates, StackIoApic};
pub(crate) use acpi::{PCH_IO_APIC_ID, PCH_IO_APIC_PINS};
use alloc::vec::Vec;
use fstart_acpi::platform::x86::IoApicConfig;
use fstart_arch::x86::ioapic::IoApic;
use fstart_core::{
    memory_info::{ECC_SINGLE_BIT, MemoryDevice},
    mmio::MmioRegister,
    services::{
        ServiceError,
        memory_detect::{E820Entry, E820Kind, MemoryDetector},
    },
};
use fstart_fsp::{
    Component, ImageError, Reset, api,
    hob::{Guid, HobList, ResourceKind},
};
use fstart_pci::{
    PciEcamError,
    ecam::{self, EcamDevice},
};
pub(crate) use memory::{MEMORY_UNIT, RESERVED, SYSTEM_MEMORY_MAP, VOLATILE, bytes};
pub use memory::{MemoryRange, Ranges, SystemMemory};
use tock_registers::{
    interfaces::{Readable, Writeable},
    register_bitfields,
};
pub use topology::{Bridge, IioStack, MAX_SOCKETS, MAX_STACKS, Socket, SocketId, Stacks, Topology};

/// Cache-as-RAM that FSP-T sets up.
pub const CAR_BASE: u32 = 0xfe80_0000;
pub const CAR_SIZE: u32 = 0x20_0000;
/// The end of cache-as-RAM belongs to FSP-T.
pub const FSP_T_CAR_SIZE: u32 = 0x1000;

/// The package power the processor is specified for, in 1/8 W.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThermalDesignPower(pub u32);

/// What the payload may do with the DRAM at 0xc0000-0xfffff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    ReadWrite,
    ReadOnly,
}

/// What differs between processor generations.
pub trait Generation: 'static {
    type Config: 'static;
    /// The units of a socket that the firmware programs.
    type Uncore;
    /// The device on bus 0 whose function 0 has the memory map registers.
    const MEMORY_MAP_DEVICE: u8;
    /// The C-states the processors have, from the shallowest.
    const C_STATES: CStates;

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

    /// The memory slots in the same block, by socket, channel and slot.
    fn memory_devices(config: &Self::Config, data: &[u8]) -> Option<Vec<MemoryDevice>>;

    /// Call FSP-S with the board's configuration.
    ///
    /// # Safety
    /// As [`XeonSp::init_silicon`].
    unsafe fn init_silicon(
        config: &'static Self::Config,
        fsp_s: &Component<'static>,
    ) -> Result<api::Silicon, Error>;

    /// The sockets and I/O stacks FSP-M describes, with the units on them.
    fn topology(hobs: &HobList<'static>) -> Result<Topology<Self::Uncore>, Error>;

    /// Start what FSP-M leaves off at the memory controllers, whose DRAM is
    /// `ranges`. The bootblock calls this, still on cache-as-RAM.
    fn start_memory(
        topology: &Topology<Self::Uncore>,
        hobs: &HobList<'static>,
        ranges: &[MemoryRange],
    ) -> Result<(), Error>;

    /// Set up every socket before the application processors start.
    fn prepare(topology: &Topology<Self::Uncore>) -> Result<(), Error>;

    /// Limit the packages to `power` and end initialization, once the processors
    /// are set up.
    fn complete(topology: &Topology<Self::Uncore>, power: ThermalDesignPower) -> Result<(), Error>;

    /// Give the payload `access` to 0xc0000-0xfffff and nothing more until the
    /// next reset.
    ///
    /// # Safety
    /// [`Generation::prepare`] succeeded for `topology`, and the other processors
    /// are parked.
    unsafe fn lock(topology: &Topology<Self::Uncore>, access: Access) -> Result<(), Error>;

    /// The GSI of interrupt `pin` of a processor function in `slot` on
    /// `bridge`'s first bus, whether or not its I/O APIC is enabled.
    fn gsi(bridge: &Bridge<'_>, slot: u8, pin: PciPin) -> Option<u8>;

    /// The I/O APIC of `bridge`'s stack, if it has one.
    fn io_apic(bridge: &Bridge<'_>) -> Option<StackIoApic>;

    /// The same without reading the hardware, for `check-acpi`.
    #[cfg(not(target_os = "none"))]
    fn baseline_io_apic(bridge: &Bridge<'_>) -> Option<StackIoApic>;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Call(api::CallError),
    /// The FSP did not say where memory is.
    NoMemoryMap,
    /// The memory below 1 MiB is not where it should be.
    Shadow,
    /// The FSP's list of sockets is missing or malformed, or lacks a stack that a
    /// socket's uncore or the PCH is on.
    Topology,
    /// A power control unit does not answer.
    PowerControl,
}

impl From<api::CallError> for Error {
    fn from(error: api::CallError) -> Self {
        Self::Call(error)
    }
}
impl From<ImageError> for Error {
    fn from(error: ImageError) -> Self {
        Self::Call(error.into())
    }
}
impl api::Failure for Error {
    fn reset(&self) -> Option<Reset> {
        match self {
            Self::Call(error) => error.reset(),
            _ => None,
        }
    }
}

/// Usable DRAM after memory init.
struct Memory<U> {
    /// End of the DRAM below 4 GiB that the FSP left to us.
    low_end: u32,
    /// All DRAM, with what the FSP and the chipset keep of it.
    installed: Ranges,
    topology: Topology<U>,
    /// Where the FSP left its hand-off blocks.
    hobs: usize,
}

impl<U> Memory<U> {
    fn high(&self) -> impl Iterator<Item = &MemoryRange> {
        self.installed.iter().filter(|range| range.base >= 1 << 32)
    }
}

/// The processors of generation `G`.
pub struct XeonSp<G: Generation> {
    config: &'static G::Config,
    memory: Option<Memory<G::Uncore>>,
    silicon: api::Progress,
    #[cfg(not(target_os = "none"))]
    host_baseline: bool,
}

#[cfg(not(target_os = "none"))]
impl<G: Generation> XeonSp<G> {
    /// Describe a system with `topology` and `installed` memory without reading
    /// one, for `check-acpi`.
    pub(crate) fn describe_host(&mut self, topology: Topology<G::Uncore>, installed: Ranges) {
        self.host_baseline = true;
        self.memory = Some(Memory {
            low_end: 1 << 30,
            installed,
            topology,
            hobs: 0,
        });
    }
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
        let memory = self.describe(&hobs)?;
        G::start_memory(&memory.topology, &hobs, &memory.installed)?;
        self.memory = Some(memory);
        Ok(())
    }

    /// Initialize the silicon with FSP-S, which runs in place in the flash.
    ///
    /// # Safety
    /// `fsp_s` must be this platform's FSP-S and stay in place for the stage.
    /// The BSP must run alone, on a DRAM stack, and call this once, before PCI
    /// is enumerated.
    pub unsafe fn init_silicon(&mut self, fsp_s: Component<'static>) -> Result<(), Error> {
        // SAFETY: the caller's contract.
        let silicon = unsafe { G::init_silicon(self.config, &fsp_s) }?;
        self.silicon = api::Progress::Initialized(silicon);
        Ok(())
    }

    /// Tell FSP-S that PCI is enumerated.
    pub fn pci_enumerated(&mut self) -> Result<(), Error> {
        Ok(self.silicon.pci_enumerated()?)
    }

    /// Let FSP-S finish and lock what it owns, right before the payload, which
    /// gets `access` to 0xc0000-0xfffff.
    ///
    /// # Safety
    /// `post_dram_init` succeeded, and the other processors are parked.
    pub unsafe fn leave_firmware(&mut self, access: Access) -> Result<(), Error> {
        let memory = self.memory.as_ref().ok_or(Error::NoMemoryMap)?;
        // SAFETY: the caller's contract.
        unsafe { G::lock(&memory.topology, access) }?;
        Ok(self.silicon.finish()?)
    }

    /// The hand-off blocks at `address`.
    ///
    /// # Safety
    /// The FSP must have left them there, in memory it reserved.
    unsafe fn hobs(address: usize) -> Result<HobList<'static>, fstart_fsp::hob::ListError> {
        // SAFETY: the caller's contract; the memory map leaves the memory out.
        unsafe { HobList::at(address) }
    }

    fn memory(&self) -> Result<&Memory<G::Uncore>, ServiceError> {
        self.memory.as_ref().ok_or(ServiceError::NotInitialized)
    }

    pub(crate) fn topology(&self) -> &Topology<G::Uncore> {
        &(self.memory.as_ref())
            .expect("memory is trained or adopted before the sockets are used")
            .topology
    }

    /// Populated sockets.
    #[must_use]
    pub fn sockets(&self) -> u16 {
        self.topology().socket_count()
    }

    fn io_apic(&self, bridge: &Bridge<'_>) -> Option<StackIoApic> {
        #[cfg(not(target_os = "none"))]
        if self.host_baseline {
            return G::baseline_io_apic(bridge);
        }
        G::io_apic(bridge)
    }

    /// The GSI of interrupt `pin` of a processor function in `slot` on bus 0, for
    /// the PCH's driver, which describes that bus.
    pub fn bus0_gsi(&self, slot: u8, pin: PciPin) -> Option<u8> {
        let pch = self.memory.as_ref()?.topology.bridges().next()?;
        G::gsi(&pch, slot, pin)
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

    fn describe(&self, hobs: &HobList<'static>) -> Result<Memory<G::Uncore>, Error> {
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
        Ok(Memory {
            low_end,
            installed: map.ranges,
            topology: G::topology(hobs)?,
            hobs: hobs.address(),
        })
    }

    /// Write distinct values across low DRAM and read them all back, which
    /// finds dead and aliased memory before a stage is loaded there.
    fn check_memory(&self) -> Result<(), ServiceError> {
        let end = self.memory()?.low_end;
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
        let memory = self.memory()?;
        let ram = |base, size| E820Entry::new(base, size, E820Kind::Ram);
        let low = [
            ram(0, 0xa_0000),
            ram(1 << 20, u64::from(memory.low_end) - (1 << 20)),
        ];
        // What the FSP and TSEG keep, up to the end of the DRAM below 4 GiB.
        let low_dram = (memory.installed.iter())
            .filter(|range| range.base < 1 << 32)
            .map(|range| range.base + range.size)
            .max()
            .unwrap_or(memory.low_end.into());
        let kept = E820Entry::new(
            memory.low_end.into(),
            low_dram - u64::from(memory.low_end),
            E820Kind::Reserved,
        );
        let high = (memory.high()).map(|range| ram(range.base, range.size));
        let mut count = 0;
        let ecam = E820Entry::new(
            G::ecam_base(self.config).into(),
            topology::ECAM_SIZE,
            E820Kind::Reserved,
        );
        for entry in low.into_iter().chain([kept, ecam]).chain(high) {
            *entries.get_mut(count).ok_or(ServiceError::InvalidParam)? = entry;
            count += 1;
        }
        // All of DRAM: the FSP's memory and TSEG are in the middle of it.
        fstart_arch::x86::mtrr::set_ram_wb_ranges_from(
            (memory.installed.iter()).map(|range| (range.base, range.size)),
        )?;
        Ok(count)
    }

    fn total_ram_bytes(&self) -> Result<u64, ServiceError> {
        let memory = self.memory()?;
        Ok(u64::from(memory.low_end) + memory.high().map(|range| range.size).sum::<u64>())
    }
}

impl<G: Generation> IntelNorthbridgeDriver for XeonSp<G> {
    type Config = G::Config;
    type Options = ();
    const ACPI_PCI_ROOT_NAME: &'static str = topology::ROOT_NAMES[0];
    const ACPI_IGD_NAME: &'static str = "GFX0";
    const KNOBS: &'static [fstart_options::Knob<()>] = &[];

    fn acpi_pci_root_name(index: usize) -> &'static str {
        topology::ROOT_NAMES[index]
    }

    fn io_apics(&self) -> Vec<IoApicConfig> {
        (self.topology().bridges())
            .filter_map(|bridge| Some(self.io_apic(&bridge)?.config))
            .collect()
    }

    fn board_options(_config: &G::Config) {}
    fn options(&self) {}
    fn set_options(&mut self, _options: ()) {}

    /// The first stack of the first socket has the PCH.
    fn pci_root(&self) -> Result<fstart_pci::PciRoot, PciEcamError> {
        self.pci_roots()?
            .into_iter()
            .next()
            .ok_or(PciEcamError::ConfigError)
    }

    /// Every I/O stack is a root bridge.
    fn pci_roots(&self) -> Result<Vec<fstart_pci::PciRoot>, PciEcamError> {
        let memory = self.memory.as_ref().ok_or(PciEcamError::ConfigError)?;
        let ecam_base = G::ecam_base(self.config);
        (memory.topology.bridges())
            .map(|bridge| bridge.stack.root(ecam_base))
            .collect()
    }

    fn memory_inventory(&self) -> Option<MemoryInventory> {
        /// The largest LRDIMM these processors take, in MiB.
        const MODULE: u32 = 128 << 10;
        // SAFETY: where `describe` read them before.
        let hobs = unsafe { Self::hobs(self.memory.as_ref()?.hobs) }.ok()?;
        let devices = G::memory_devices(self.config, hobs.extension(SYSTEM_MEMORY_MAP)?)?;
        Some(MemoryInventory {
            max_capacity_mib: MODULE * devices.len() as u32,
            ecc: ECC_SINGLE_BIT,
            devices,
        })
    }

    fn new_from_config(config: &'static G::Config) -> Result<Self, ServiceError> {
        Ok(Self {
            config,
            memory: None,
            silicon: api::Progress::Off,
            #[cfg(not(target_os = "none"))]
            host_baseline: false,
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
        if MmcfgBase::BASE.val(MmcfgBase::BASE.read(base)).value != G::ecam_base(self.config) {
            return Err(ServiceError::HardwareError);
        }
        ecam::init(G::ecam_base(self.config) as usize);
        Ok(())
    }
}

impl<G: Generation> XeonSp<G> {
    /// The address of the FSP's hand-off blocks, in memory it reserved.
    pub fn memory_handoff(&self) -> Option<u64> {
        self.memory.as_ref().map(|memory| memory.hobs as u64)
    }

    /// Take over in the ramstage what [`Self::memory_handoff`] returned in the
    /// bootblock, before memory is detected.
    ///
    /// # Safety
    /// `handoff` must come from the same platform's driver earlier in this boot,
    /// and what it refers to must still be in place.
    pub unsafe fn adopt_memory(&mut self, handoff: u64) -> Result<(), ServiceError> {
        let address = usize::try_from(handoff).map_err(|_| ServiceError::InvalidParam)?;
        // SAFETY: the caller passes what the bootblock's driver got from the FSP.
        let memory = unsafe { Self::hobs(address) }
            .map_err(|_| Error::NoMemoryMap)
            .and_then(|hobs| self.describe(&hobs))
            .map_err(|_| ServiceError::HardwareError)?;
        self.memory = Some(memory);
        Ok(())
    }

    pub fn early_post_dram_init(&mut self) -> Result<(), ServiceError> {
        if let Some((base, size)) = self.tseg() {
            fstart_log::info!("TSEG: {:#x}+{:#x}", base, size);
        }
        self.check_memory()
    }

    pub fn bootstrap_ram_end(&self) -> Result<u64, ServiceError> {
        Ok(self.memory()?.low_end.into())
    }

    pub fn post_dram_init(&mut self) -> Result<(), ServiceError> {
        let topology = &self.memory()?.topology;
        for StackIoApic { config, .. } in
            (topology.bridges()).filter_map(|bridge| G::io_apic(&bridge))
        {
            // SAFETY: the FSP enabled the I/O APIC there; the BSP owns it.
            let apic = unsafe { IoApic::new(config.base as usize) };
            apic.set_id(config.id);
            apic.mask_all();
        }
        G::prepare(topology).map_err(|_| ServiceError::HardwareError)
    }

    pub fn post_mp_init(&mut self) -> Result<(), ServiceError> {
        use crate::skylake::package_power::{SKU, Sku};
        use fstart_arch::x86::cpu::msr::{MsrAccess, NativeMsr};
        // SAFETY: every Xeon Scalable processor has this MSR.
        let power = unsafe { NativeMsr::new() }.reg(SKU).read(Sku::TDP);
        G::complete(&self.memory()?.topology, ThermalDesignPower(power as u32))
            .map_err(|_| ServiceError::HardwareError)
    }
}
