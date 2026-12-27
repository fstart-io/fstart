//! The boot steps of the discrete northbridge and southbridge drivers, which
//! the platform's shared pair calls in the one order that suits all of them. A
//! step a chip has nothing to do in keeps the default. A chipset with an order
//! of its own has no use for these traits: its platform calls its drivers.

use crate::{BootPath, IntelNorthbridgeDriver, IntelSouthbridgeDriver, igd};
use core::ops::Range;
use fstart_core::services::{ServiceError, memory_detect::E820State};

/// Steps of a northbridge.
pub trait NorthbridgeSteps: IntelNorthbridgeDriver {
    /// Whether the family implements a retained-memory resume sequence.
    /// This capability enables hardware testing; it is not a validation claim.
    /// Training and retained-stage requirements remain platform policy.
    const S3_REPLAY: bool = false;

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
    unsafe fn adopt_memory(&mut self, _handoff: u64) -> Result<(), ServiceError> {
        Ok(())
    }

    fn early_init(&mut self) -> Result<(), ServiceError>;

    /// Reopen stage-local decode before ramstage PCI enumeration. Chipsets
    /// with pre-DRAM device selection must preserve it rather than re-probe.
    fn ramstage_early_init(&mut self) -> Result<(), ServiceError> {
        self.early_init()
    }

    fn detect_warm_reset(&self) -> bool {
        false
    }

    fn set_boot_path(&mut self, _boot_path: BootPath) {}

    /// The linked DRAM windows of the next stages.
    /// Chipsets requiring pre-publication probes override this hook.
    fn set_bootstrap_windows(
        &mut self,
        _postcar: Range<u64>,
        _mainstage: Range<u64>,
    ) -> Result<(), ServiceError> {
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

    /// Advertise S3 only after both training persistence and retained stage
    /// storage have been established by the platform.
    fn set_s3_enabled(&mut self, _enabled: bool) {}

    /// Prepare retained DRAM for a clean reset; the southbridge then owns the
    /// actual reset-controller sequence, including any sticky CF9 state.
    fn prepare_resume_reset(&self) {}

    /// Bring up the DMI link before DRAM training, after the southbridge's
    /// [`SouthbridgeSteps::prepare_dram_link_init`] (Sandy Bridge
    /// trains DMI from inside coreboot's raminit, before the controller).
    fn dram_link_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    /// Wait for the DMI virtual channels after the southbridge's
    /// [`SouthbridgeSteps::finish_dram_link_init`].
    fn finish_dram_link_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    fn early_post_dram_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    /// Complete post-DRAM PM/IGD programming after both DMI peers negotiated.
    fn finish_early_post_dram_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    /// Mainstage chipset init after the bus scan and before the southbridge
    /// devices (coreboot `pre_mp_init` / early `northbridge_init`).
    fn post_dram_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    /// Complete northbridge init that must run after MP CPU C-state setup on
    /// all cores (coreboot `northbridge_init`: topology, PAIR/SA clock gating,
    /// `BIOS_RESET_CPL`, and post-CPL RAPL power limits).
    fn post_mp_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    fn stage_local_init(&mut self) -> Result<(), ServiceError>;

    /// S3 resume in place of `stage_local_init` and `post_verify_init`:
    /// restore device state the suspended OS expects, without allocating or
    /// modesetting. `opregion` is the address the cold boot published.
    fn resume_init(&mut self, _opregion: Option<u32>) -> Result<(), ServiceError> {
        Ok(())
    }

    /// Upper bound for firmware destinations, including the persistent store.
    /// Chipsets with a trained low-memory map exclude their top reservations.
    fn bootstrap_ram_end(&self) -> Result<u64, ServiceError> {
        self.total_ram_bytes()
    }

    /// Bootblock-only sampling (e.g. CPU replacement and DRAM power state)
    /// before the southbridge starts its native PHY setup.
    fn prepare_training(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    /// Lock chipset resources before handoff after ACPI/SMM installation.
    fn finalize_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    /// Chipset work that needs *verified* boot media: the graphics OpRegion and
    /// the modeset, which embed and read the VBT. Runs after the
    /// `verify_boot_media` phase; platforms without such work keep the default.
    fn post_verify_init(&mut self, _opregion: igd::OpRegionMemory<'_>) -> Result<(), ServiceError> {
        Ok(())
    }

    /// Caches policy derived from the detected memory map.
    fn memory_detected(&mut self, _e820: &E820State) {}

    /// Mainstage chip init before PCI enumeration (coreboot
    /// `chip_operations.init`), e.g. hiding functions the board disables.
    fn chip_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    /// The framebuffer [`Self::post_verify_init`] set up, if the board asked
    /// for display bring-up. The platform hands this to the payload.
    fn framebuffer_info(&self) -> Option<fstart_core::services::FramebufferInfo> {
        None
    }
}

/// Steps of a southbridge.
pub trait SouthbridgeSteps: IntelSouthbridgeDriver {
    fn pre_console_init(&mut self) -> Result<(), ServiceError>;

    /// Pre-console setup at reset, not when the ramstage rebinds LPC.
    fn bootblock_pre_console_init(&mut self) -> Result<(), ServiceError> {
        self.pre_console_init()
    }

    fn early_init(&mut self) -> Result<(), ServiceError>;

    /// Bootblock-only setup right before DRAM training (coreboot romstage
    /// `early_pch_init()`), which the DRAM mainstage must not repeat.
    fn pre_raminit_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    /// Mainstage function enables before PCI enumeration (coreboot
    /// `enable_dev`/`.enable`), e.g. hiding the functions a board disables.
    fn chip_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    /// Program a bus-0 function's subsystem ID; chipsets with
    /// write-protected subsystem registers unlock them here.
    fn program_subsystem_id(&self, device: fstart_pci::ecam::EcamDevice, id: u32) -> bool {
        crate::southbridge::set_subsystem(device, id)
    }

    /// Whether unlisted onboard (bus-0) functions get coreboot's default
    /// subsystem ID through [`Self::program_subsystem_id`] with `id = 0`:
    /// only chipsets whose callback maps zero to the function's own VID/DID.
    fn onboard_subsystem_fallback(&self) -> bool {
        false
    }

    /// Can the requested population be replayed over this cold ACPI snapshot?
    /// Checked on resume before `chip_init` can disable or renumber ports.
    fn matches_acpi_population(&self, _cold: &[u8]) -> bool {
        true
    }

    /// Capture the live allocation on which persistent ACPI descriptions depend,
    /// before any PCI functions are hidden. Empty for fully PCI-described devices.
    fn acpi_bar_snapshot(&mut self) -> Result<alloc::vec::Vec<u8>, ServiceError> {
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

    /// Southbridge side of the pre-DRAM DMI link, before
    /// [`NorthbridgeSteps::dram_link_init`].
    fn prepare_dram_link_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    /// Southbridge side of the pre-DRAM DMI link after the northbridge
    /// configured its virtual channels.
    fn finish_dram_link_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    /// Enable the southbridge DMI peer before northbridge negotiation.
    fn prepare_early_post_dram_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    /// Poll the southbridge link after northbridge negotiation.
    fn early_post_dram_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    fn post_dram_init(&mut self) -> Result<(), ServiceError>;

    /// Complete southbridge power-management init that must run after MP CPU
    /// C-state setup and northbridge `BIOS_RESET_CPL` (e.g. Lynx Point-LP
    /// PM_SYNC enable, dynamic clock gating, and `GEN_PMCON_2.DRAM_INIT`).
    fn post_mp_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    fn finalize_init(&mut self) -> Result<(), ServiceError>;

    /// Reset the system through the generic x86 CF9 port. Southbridges with
    /// sticky CF9 side state (e.g. Lynx Point's ETR3) override this to clear it.
    /// Used on unrecoverable S3-resume paths (no wake vector, invalid stage
    /// cache); never returns.
    fn system_reset(&self, hard: bool) -> ! {
        fstart_arch::x86::boot::system_reset(hard)
    }
}
