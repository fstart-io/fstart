#![no_std]
#![recursion_limit = "512"]
#![expect(
    clippy::modulo_one,
    reason = "register_structs! checks u8 field alignment with `% 1`"
)]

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
pub mod p2sb;
pub mod pineview;
pub mod sandybridge;
pub use fstart_arch::x86::cpu::intel::microcode;
/// Calls its 32-bit FSP from long mode.
#[cfg(target_arch = "x86_64")]
pub mod alderlake;
#[cfg(target_arch = "x86_64")]
pub mod alderlake_pch;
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
    /// Ordinary power-on initialization.
    #[default]
    Normal,
    /// Warm-reset recovery path.
    WarmReset,
    /// ACPI S3 resume path.
    S3Resume,
}

/// What a DIMM chipset's memory bring-up takes
/// ([`fstart_core::services::MemoryInit::Input`]): the SMBus its SPDs are
/// on and its training cache.
pub struct SpdTraining<'a> {
    pub smbus: &'a mut dyn fstart_core::services::SmBus,
    /// A training record to replay. The chipset validates it against the
    /// SPDs it reads first.
    pub cached: Option<&'a [u8]>,
    /// Where to capture this boot's training after the memory tests pass;
    /// empty when the board keeps no cache.
    pub capture: &'a mut [u8],
}

/// Write distinct values across low DRAM `[1 MiB, low_end)` and read them back
/// to catch dead or aliased memory before loading later stages.
///
/// # Safety
/// `[1 MiB, low_end)` must be free, mapped DRAM with no live code or data, and
/// `low_end` must exceed `2 MiB` so `low_end - 64` stays inside that window.
#[cfg(target_arch = "x86_64")]
pub(crate) unsafe fn check_low_memory(
    low_end: u32,
) -> Result<(), fstart_core::services::ServiceError> {
    use tock_registers::interfaces::{Readable, Writeable};
    const FIRST_MIB: u32 = 1 << 20;
    if low_end <= 2 * FIRST_MIB {
        return Err(fstart_core::services::ServiceError::InvalidParam);
    }
    let cells = || {
        core::iter::successors(Some(FIRST_MIB), |at| at.checked_mul(2))
            .take_while(move |at| *at < low_end)
            .chain([low_end - 64])
    };
    // SAFETY: caller guarantees `[1 MiB, low_end)` is free mapped DRAM.
    let cell = |at: u32| unsafe { fstart_core::mmio::MmioRegister::<u32>::new(at as usize) };
    for seed in [0x5555_5555, 0xaaaa_aaaa] {
        cells().for_each(|at| cell(at).set(at ^ seed));
        if let Some(bad) = cells().find(|at| cell(*at).get() != at ^ seed) {
            fstart_log::error!("DRAM test failed at {:#x}", bad);
            return Err(fstart_core::services::ServiceError::HardwareError);
        }
    }
    fstart_log::info!("DRAM test passed up to {:#x}", low_end);
    Ok(())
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

    /// After memory init: what the driver of the ramstage needs to know of
    /// it and cannot read from the hardware.
    fn memory_handoff(&self) -> Option<u64> {
        None
    }
    /// In the ramstage, before memory is detected: the [`Self::memory_handoff`]
    /// of the bootblock's driver.
    ///
    /// # Safety
    /// `_handoff` must be what the same platform's driver returned earlier in
    /// this boot, and what it refers to must still be in place.
    unsafe fn adopt_memory(
        &mut self,
        _handoff: u64,
    ) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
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
    fn early_init(&mut self) -> Result<(), fstart_core::services::ServiceError>;
    /// Reopen stage-local decode before ramstage PCI enumeration. Chipsets
    /// with pre-DRAM device selection must preserve it rather than re-probe.
    fn ramstage_early_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        self.early_init()
    }
    fn detect_warm_reset(&self) -> bool {
        false
    }
    fn set_boot_path(&mut self, _boot_path: BootPath) {}
    /// Linked bootstrap DRAM windows as half-open physical address pairs.
    /// Chipsets requiring pre-publication probes override this hook.
    fn set_bootstrap_windows(
        &mut self,
        _postcar: (u64, u64),
        _mainstage: (u64, u64),
    ) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
    /// Stable chipset/CPU/SPD-map and memory-policy identity, not boot status.
    fn training_identity(&self) -> Option<[u8; 32]> {
        None
    }
    /// Installed-DRAM inventory from the last successful DRAM init, for SMBIOS.
    fn memory_info(&self) -> Option<fstart_core::memory_info::MemoryInfo> {
        None
    }
    /// The DRAM inventory in the ramstage, of a chipset that does not hand
    /// [`Self::memory_info`] on from its DRAM init.
    fn memory_inventory(&self) -> Option<MemoryInventory> {
        None
    }
    /// Advertise S3 only after both training persistence and retained stage
    /// storage have been established by the platform.
    fn set_s3_enabled(&mut self, _enabled: bool) {}
    /// Whether the family implements a retained-memory resume sequence.
    /// This capability enables hardware testing; it is not a validation claim.
    /// Training and retained-stage requirements remain platform policy.
    fn supports_s3_replay(&self) -> bool {
        false
    }
    /// Prepare retained DRAM for a clean reset; the southbridge then owns the
    /// actual reset-controller sequence, including any sticky CF9 state.
    fn prepare_resume_reset(&self) {}
    /// Bring up the DMI link before DRAM training, after the southbridge's
    /// [`IntelSouthbridgeDriver::prepare_dram_link_init`] (Sandy Bridge
    /// trains DMI from inside coreboot's raminit, before the controller).
    fn dram_link_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
    /// Wait for the DMI virtual channels after the southbridge's
    /// [`IntelSouthbridgeDriver::finish_dram_link_init`].
    fn finish_dram_link_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
    fn early_post_dram_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
    /// Complete post-DRAM PM/IGD programming after both DMI peers negotiated.
    fn finish_early_post_dram_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
    /// Mainstage chipset init after the bus scan and before the southbridge
    /// devices (coreboot `pre_mp_init` / early `northbridge_init`).
    fn post_dram_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
    /// Complete northbridge init that must run after MP CPU C-state setup on
    /// all cores (coreboot `northbridge_init`: topology, PAIR/SA clock gating,
    /// `BIOS_RESET_CPL`, and post-CPL RAPL power limits).
    fn post_mp_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
    fn stage_local_init(&mut self) -> Result<(), fstart_core::services::ServiceError>;

    /// S3 resume in place of `stage_local_init` and `post_verify_init`:
    /// restore device state the suspended OS expects, without allocating or
    /// modesetting. `opregion` is the address the cold boot published.
    fn resume_init(
        &mut self,
        _opregion: Option<u32>,
    ) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }

    /// Upper bound for firmware destinations, including the persistent store.
    /// Chipsets with a trained low-memory map exclude their top reservations.
    fn bootstrap_ram_end(&self) -> Result<u64, fstart_core::services::ServiceError> {
        self.total_ram_bytes()
    }

    /// Bootblock-only sampling (e.g. CPU replacement and DRAM power state)
    /// before the southbridge starts its native PHY setup.
    fn prepare_training(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }

    /// Lock chipset resources before handoff after ACPI/SMM installation.
    fn finalize_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }

    /// Chipset work that needs *verified* boot media: the graphics OpRegion and
    /// the modeset, which embed and read the VBT. Runs after the
    /// `verify_boot_media` phase; platforms without such work keep the default.
    fn post_verify_init(
        &mut self,
        _opregion: igd::OpRegionMemory<'_>,
    ) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }

    /// Total physical cores and logical threads reported by the CPU's own
    /// topology MSR (needed for hybrid parts where CPUID leaf 0xB assumes
    /// uniform SMT). Returns `None` to fall back to CPUID leaf 0xB/4/1.
    fn processor_counts(&self) -> Option<(u16, u16)> {
        None
    }

    /// Caches policy derived from the detected memory map.
    fn memory_detected(&mut self, _e820: &fstart_core::services::memory_detect::E820State) {}

    /// Mainstage chip init before PCI enumeration (coreboot
    /// `chip_operations.init`), e.g. hiding functions the board disables.
    fn chip_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }

    /// Framebuffer programmed during [`Self::stage_local_init`], if the board
    /// asked for display bring-up. The platform hands this to the payload.
    fn framebuffer_info(&self) -> Option<fstart_core::services::FramebufferInfo> {
        None
    }
}

/// Intel southbridge contract consumed by Intel platform flows.
pub trait IntelSouthbridgeDriver: Sized {
    type Config: 'static;
    /// ACPI name of the LPC bridge, coreboot's `lpc_acpi_name()`.
    const ACPI_LPC_NAME: &'static str;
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
    /// Pre-console setup at reset, not when the ramstage rebinds LPC.
    fn bootblock_pre_console_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        self.pre_console_init()
    }
    fn early_init(&mut self) -> Result<(), fstart_core::services::ServiceError>;
    /// Bootblock-only setup right before DRAM training (coreboot romstage
    /// `early_pch_init()`), which the DRAM mainstage must not repeat.
    fn pre_raminit_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
    /// Mainstage function enables before PCI enumeration (coreboot
    /// `enable_dev`/`.enable`), e.g. hiding the functions a board disables.
    fn chip_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
    /// Program a bus-0 function's subsystem ID; chipsets with
    /// write-protected subsystem registers unlock them here.
    fn program_subsystem_id(&self, device: fstart_pci::ecam::EcamDevice, id: u32) -> bool {
        device.set_subsystem(id)
    }
    /// Whether unlisted onboard (bus-0) functions get coreboot's default
    /// subsystem ID through [`Self::program_subsystem_id`] with `id = 0`:
    /// only chipsets whose callback maps zero to the function's own VID/DID.
    fn onboard_subsystem_fallback(&self) -> bool {
        false
    }
    /// Unmanaged functions that canonical enumeration must not probe or
    /// reconfigure (e.g. an inherited SkipInit console). Implementations must
    /// reserve ALL live apertures via fixed_pci_bars or board reservations.
    fn excluded_pci_functions(&self) -> fstart_pci::PciExcludedFunctions {
        fstart_pci::PciExcludedFunctions::new()
    }
    /// Chipset-owned PCI BARs that generic resource allocation must preserve.
    fn fixed_pci_bars(&self) -> fstart_pci::PciFixedBars {
        fstart_pci::PciFixedBars::new()
    }
    /// The I/O blocks behind the chipset's own base registers, outside PCI
    /// BARs: `fbuild check-acpi` holds the tables against them.
    fn io_blocks(&self) -> [southbridge::IoBlock; 2];
    /// The generic I/O windows the driver opens to LPC. The PCI allocator
    /// keeps off all of each, and the southbridge's motherboard device claims
    /// it: a board lists what is behind LPC here and nowhere else.
    fn lpc_windows(&self) -> &'static [southbridge::lpc::LpcGenericIoDecode] {
        &[]
    }
    /// Can the requested population be replayed over this cold ACPI snapshot?
    /// Checked on resume before `chip_init` can disable or renumber ports.
    fn matches_acpi_population(&self, _cold: &[u8]) -> bool {
        true
    }
    /// Capture the live allocation on which persistent ACPI descriptions depend,
    /// before any PCI functions are hidden. Empty for fully PCI-described devices.
    fn acpi_bar_snapshot(
        &mut self,
    ) -> Result<alloc::vec::Vec<u8>, fstart_core::services::ServiceError> {
        Ok(alloc::vec::Vec::new())
    }
    /// Stable southbridge identity for the platform's training-cache policy.
    fn training_identity(&self) -> Option<[u8; 5]> {
        None
    }
    fn detect_s3_resume(&self) -> bool {
        false
    }
    fn set_s3_enabled(&mut self, _enabled: bool) {}
    /// Tell the mainstage driver that this boot resumes from S3, so it leaves
    /// state the suspended OS still owns (such as its RTC wake alarm) alone.
    fn set_resume(&mut self, _resume: bool) {}
    /// Notify the southbridge that the platform enabled the EHCI debug console
    /// on bus-0 `devfn` at fixed MMIO `bar`, so USB initialization preserves
    /// that controller's BAR, active state, and debug port routing.
    fn set_ehci_debug(&mut self, _devfn: u8, _bar: u32) {}
    /// The PCI function (00:1c.n) PCIe root port `port` enumerates as, or
    /// `None` when it is disabled. A PCH that coalesces its root ports
    /// (RPFN) renumbers them; others keep the physical order.
    fn root_port_function(&self, port: u8) -> Option<u8> {
        Some(port)
    }
    /// The SMBus host, when the board enables it and the chipset's init has
    /// reached it. The SPDs and the board's own devices are on it.
    fn smbus_mut(&mut self) -> Option<&mut southbridge::smbus::I801SmBus>;
    /// Southbridge side of the pre-DRAM DMI link, before
    /// [`IntelNorthbridgeDriver::dram_link_init`].
    fn prepare_dram_link_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
    /// Southbridge side of the pre-DRAM DMI link after the northbridge
    /// configured its virtual channels.
    fn finish_dram_link_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
    /// Enable the southbridge DMI peer before northbridge negotiation.
    fn prepare_early_post_dram_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
    /// Poll the southbridge link after northbridge negotiation.
    fn early_post_dram_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
    fn post_dram_init(&mut self) -> Result<(), fstart_core::services::ServiceError>;
    /// Complete southbridge power-management init that must run after MP CPU
    /// C-state setup and northbridge `BIOS_RESET_CPL` (e.g. Lynx Point-LP
    /// PM_SYNC enable, dynamic clock gating, and `GEN_PMCON_2.DRAM_INIT`).
    fn post_mp_init(&mut self) -> Result<(), fstart_core::services::ServiceError> {
        Ok(())
    }
    fn finalize_init(&mut self) -> Result<(), fstart_core::services::ServiceError>;

    /// Reset the system through the generic x86 CF9 port. Southbridges with
    /// sticky CF9 side state (e.g. Lynx Point's ETR3) override this to clear it.
    /// Used on unrecoverable S3-resume paths (no wake vector, invalid stage
    /// cache); never returns.
    fn system_reset(&self, hard: bool) -> ! {
        fstart_arch::x86::boot::system_reset(hard)
    }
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
