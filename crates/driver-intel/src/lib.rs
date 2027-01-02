#![no_std]
#![recursion_limit = "512"]

extern crate alloc;

pub mod cpu;
pub mod namespace;

pub mod baytrail;
pub mod bd82x6x;
pub mod generic;
pub mod gm45;
pub mod gm965;
pub mod gma;
pub mod gmch;
pub mod haswell;
pub mod heci;
mod host_bridge;
pub mod i945;
pub mod ibexpeak;
pub mod ich7;
pub mod ich8;
pub mod ich9;
pub mod igd;
pub mod ironlake;
#[cfg(target_arch = "x86_64")]
pub mod lewisburg;
pub mod lynxpoint;
pub mod me;
pub mod p2sb;
pub mod pineview;
pub mod restart;
pub mod sandybridge;
pub use fstart_arch::x86::cpu::intel::microcode;
/// Calls its 32-bit FSP from long mode.
#[cfg(target_arch = "x86_64")]
pub mod alderlake;
#[cfg(target_arch = "x86_64")]
pub mod alderlake_pch;
#[cfg(target_arch = "x86_64")]
pub mod fsp;
pub mod pch;
pub mod skylake;
/// Calls its 32-bit FSP from long mode.
#[cfg(target_arch = "x86_64")]
pub mod skylake_sp;
pub mod southbridge;
pub mod sunrise_point;
pub mod txt;
#[cfg(target_arch = "x86_64")]
pub mod xeon_sp;

/// Boot condition selected before DRAM initialization.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BootPath {
    #[default]
    Normal,
    WarmReset,
    S3Resume,
}

/// What a DIMM chipset's memory bring-up takes
/// ([`fstart_core::services::MemoryInit::Input`]): the SMBus its SPDs are
/// on and its training cache. It reports a [`restart::Training`].
pub struct SpdTraining<'a> {
    /// Which boot this is: whether DRAM kept its content.
    pub boot_path: BootPath,
    pub smbus: &'a mut dyn fstart_core::services::SmBus,
    /// A training record to replay. The chipset validates it against the
    /// SPDs it reads first.
    pub cached: Option<&'a [u8]>,
    /// Where to capture this boot's training after the memory tests pass;
    /// empty when the board keeps no cache.
    pub capture: &'a mut [u8],
}

/// Probe the first 32 bytes of TSEG and return `true` when every dword reads
/// all ones from outside SMM (confirming SMRRs cover it).
///
/// # Safety
/// `[base, base + size)` must be the live, mapped TSEG window (or unbacked
/// address space returning all ones once SMRRs cover it) with no exclusive
/// mutable alias.
#[cfg(target_arch = "x86_64")]
pub(crate) unsafe fn verify_smrr_locked_reads(base: u64, size: u32) -> bool {
    use fstart_core::mmio::{BarReg, MmioWindow};
    use tock_registers::interfaces::Readable;
    let Ok(base_usize) = usize::try_from(base) else {
        return false;
    };
    if size < 32 {
        return false;
    }
    // SAFETY: reads DRAM, or all ones once SMRRs cover TSEG; `size >= 32` is
    // checked above.
    let window = unsafe { MmioWindow::new(base_usize, 32) };
    (0..8u32).all(|word| window.reg(BarReg::<u32, ()>::new(word * 4)).get() == u32::MAX)
}

/// The memory slots of a system, as [`fstart_core::memory_info::MemoryArray`].
pub struct MemoryInventory {
    pub max_capacity_mib: u32,
    pub ecc: u8,
    pub devices: alloc::vec::Vec<fstart_core::memory_info::MemoryDevice>,
}

impl MemoryInventory {
    #[must_use]
    pub fn array(&self) -> fstart_core::memory_info::MemoryArray<'_> {
        fstart_core::memory_info::MemoryArray {
            max_capacity_mib: self.max_capacity_mib,
            ecc: self.ecc,
            devices: &self.devices,
        }
    }
}

/// Intel northbridge contract consumed by Intel platform flows. The platform
/// starts memory bring-up, since what that takes differs: the SPDs and a
/// training cache ([`SpdTraining`]) or an FSP.
pub trait IntelNorthbridgeDriver:
    fstart_core::services::memory_detect::MemoryDetector + Sized
{
    type Config: 'static;

    /// ACPI name of the PCI root below `\_SB`, coreboot's northbridge
    /// `acpi_name()` for its domain.
    const ACPI_PCI_ROOT_NAME: &'static str;

    /// The name of root bridge `index` of [`Self::pci_roots`].
    fn acpi_pci_root_name(index: usize) -> &'static str {
        assert!(index == 0, "one root bridge");
        Self::ACPI_PCI_ROOT_NAME
    }

    /// ACPI name of the integrated graphics device on that root.
    const ACPI_IGD_NAME: &'static str;

    /// The PCI root bridge, once memory is detected: its identity, what the
    /// host bridge forwards and what that is for. The platform asks once;
    /// the allocator is built from the answer and keeps it, and PCI0's
    /// `_CRS`, `PDRC` and the payload's view of the root all come from the
    /// allocator's copy.
    fn pci_root(&self) -> Result<fstart_pci::PciRoot, fstart_pci::PciEcamError>;

    /// All root bridges, [`Self::pci_root`] with the southbridge first.
    fn pci_roots(&self) -> Result<alloc::vec::Vec<fstart_pci::PciRoot>, fstart_pci::PciEcamError> {
        Ok(alloc::vec![self.pci_root()?])
    }

    /// The I/O APICs besides the southbridge's.
    fn io_apics(&self) -> alloc::vec::Vec<fstart_acpi::platform::x86::IoApicConfig> {
        alloc::vec::Vec::new()
    }

    /// The user options the driver consumes (`fstart_options`): the
    /// configuration its knobs change, set before `pre_console_init` in
    /// every stage that runs the driver.
    type Options: Clone + 'static;
    const KNOBS: &'static [fstart_options::Knob<Self::Options>];

    /// The board's values of the options, from its configuration alone:
    /// what the driver starts from, and what a build's option schema lists.
    fn board_options(config: &Self::Config) -> Self::Options;

    /// The values the driver runs with.
    fn options(&self) -> Self::Options;

    fn set_options(&mut self, options: Self::Options);

    fn new_from_config(
        config: &'static Self::Config,
    ) -> Result<Self, fstart_core::services::ServiceError>;

    fn config(&self) -> &'static Self::Config;
    fn pre_console_init(&mut self) -> Result<(), fstart_core::services::ServiceError>;

    /// The DRAM inventory in the ramstage, of a chipset that does not hand
    /// its [`fstart_core::memory_info::MemoryInfo`] on from its DRAM init.
    fn memory_inventory(&self) -> Option<MemoryInventory> {
        None
    }

    /// Total physical cores and logical threads reported by the CPU's own
    /// topology MSR (needed for hybrid parts where CPUID leaf 0xB assumes
    /// uniform SMT). Returns `None` to fall back to CPUID leaf 0xB/4/1.
    fn processor_counts(&self) -> Option<(u16, u16)> {
        None
    }
}

/// Intel southbridge contract consumed by Intel platform flows.
pub trait IntelSouthbridgeDriver: Sized {
    type Config: 'static;

    /// ACPI name of the LPC bridge, coreboot's `lpc_acpi_name()`.
    const ACPI_LPC_NAME: &'static str;

    /// Where the driver routes the 8259.
    const PIC: southbridge::PicRoute;

    /// Where its SPI controller is, for the flash the firmware writes itself.
    const SPI: southbridge::spi::SpiHost;

    /// The user options the driver consumes (`fstart_options`): the
    /// configuration its knobs change, set before `pre_console_init` in
    /// every stage that runs the driver.
    type Options: Clone + 'static;
    const KNOBS: &'static [fstart_options::Knob<Self::Options>];

    /// The board's values of the options, from its configuration alone:
    /// what the driver starts from, and what a build's option schema lists.
    fn board_options(config: &Self::Config) -> Self::Options;

    /// The values the driver runs with.
    fn options(&self) -> Self::Options;

    fn set_options(&mut self, options: Self::Options);

    fn new_from_config(
        config: &'static Self::Config,
    ) -> Result<Self, fstart_core::services::ServiceError>;

    fn config(&self) -> &'static Self::Config;

    /// Whether the board locks SPI status-register writes (`WRSDIS`) when
    /// `FLOCKDN` latches in bootblock.
    fn disable_spi_write_status(&self) -> bool {
        false
    }

    /// Reset from a stage without a driver when an S3 resume cannot go on, so
    /// that the next boot is a cold one: first clear what would survive CF9.
    fn reset_failed_resume() -> !;

    /// Unmanaged functions that canonical enumeration must not probe or
    /// reconfigure (e.g. an inherited SkipInit console). Implementations must
    /// reserve ALL live apertures via fixed_pci_bars or board reservations.
    fn excluded_pci_functions(&self) -> fstart_pci::PciExcludedFunctions {
        fstart_pci::PciExcludedFunctions::new()
    }

    /// Chipset-owned PCI BARs that generic resource allocation must preserve.
    fn fixed_pci_bars(&self) -> fstart_pci::PciFixedBars;

    /// The I/O blocks behind the chipset's own base registers, outside PCI
    /// BARs: `fbuild check-acpi` holds the tables against them.
    fn io_blocks(&self) -> [southbridge::IoBlock; 2];

    /// The generic I/O windows the driver opens to LPC. The PCI allocator
    /// keeps off all of each, and the southbridge's motherboard device claims
    /// it: a board lists what is behind LPC here and nowhere else.
    fn lpc_windows(&self) -> &'static [southbridge::lpc::LpcGenericIoDecode];

    /// The PCI function (00:1c.n) PCIe root port `port` enumerates as, or
    /// `None` when it is disabled. A PCH that coalesces its root ports
    /// (RPFN) renumbers them; others keep the physical order.
    fn root_port_function(&self, port: u8) -> Option<u8>;

    /// The SMBus host, when the board enables it and the chipset's init has
    /// reached it. The SPDs and the board's own devices are on it.
    fn smbus_mut(&mut self) -> Option<&mut southbridge::smbus::I801SmBus>;
}

#[cfg(test)]
mod option_tests {
    use super::{IntelNorthbridgeDriver, IntelSouthbridgeDriver};

    fn pair<N: IntelNorthbridgeDriver, S: IntelSouthbridgeDriver>() {
        let metas = fstart_log::option::KNOBS
            .iter()
            .map(|k| &k.meta)
            .chain(N::KNOBS.iter().map(|k| &k.meta))
            .chain(S::KNOBS.iter().map(|k| &k.meta));
        assert_eq!(fstart_options::duplicate_key(metas.clone()), None);
        assert_eq!(fstart_options::cmos::collision(metas), None);
    }

    #[test]
    fn every_chipset_pairing_has_distinct_option_keys() {
        pair::<crate::i945::IntelI945, crate::ich7::IntelIch7>();
        pair::<crate::pineview::IntelPineview, crate::ich7::IntelIch7>();
        pair::<crate::gm965::IntelGm965, crate::ich8::IntelIch8>();
        pair::<crate::gm45::IntelGm45, crate::ich9::IntelIch9>();
    }

    #[test]
    fn ironlake_and_ibex_peak_have_distinct_option_keys() {
        pair::<crate::ironlake::IntelIronlake, crate::ibexpeak::IntelIbexPeak>();
    }
    #[test]
    fn haswell_and_lynx_point_have_distinct_option_keys() {
        pair::<crate::haswell::Haswell, crate::lynxpoint::LynxPoint>();
    }

    #[test]
    fn sandy_bridge_and_the_6_series_pch_have_distinct_option_keys() {
        pair::<crate::sandybridge::IntelSandybridge, crate::bd82x6x::IntelBd82x6x>();
    }
}
