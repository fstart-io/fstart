//! The chipsets that are a northbridge and a southbridge with nothing special
//! between them: one order of [`NorthbridgeSteps`] and [`SouthbridgeSteps`]
//! suits them all.

extern crate alloc;

use crate::{
    IntelChipsetConfig, IntelPlatform, IntelPlatformConfig, NorthbridgeAcpi, SouthbridgeAcpi,
    chipset::{
        BootblockChipset, BootstrapWindows, Chipset, RamstageChipset, TrainingIdentity, detect_dram,
    },
    mp::{PicRoute, Relocation},
};
use alloc::boxed::Box;
use fstart_arch::x86::{
    cpu::intel::smm::{SmiControl, SmmCpu, SmramControl},
    mp::CpuDriver,
};
use fstart_core::services::{FramebufferInfo, ServiceError, memory_detect::E820State};
use fstart_driver_intel::{
    BootPath,
    igd::OpRegionMemory,
    steps::{NorthbridgeSteps, SouthbridgeSteps},
};
use fstart_pci::{PciEcam, ecam::EcamDevice};
use fstart_store::Store;

/// What a [`Pair`] needs of its platform besides the two drivers.
pub trait PairPlatform:
    IntelPlatform<
    Config: IntelChipsetConfig<Northbridge = Self::Northbridge, Southbridge = Self::Southbridge>,
>
{
    type Northbridge: NorthbridgeSteps + SmramControl + NorthbridgeAcpi<Self::Northbridge>;
    type Southbridge: SouthbridgeSteps + SmiControl + SouthbridgeAcpi<Self::Southbridge>;
    /// Haswell loads microcode a second time after SMBASE relocation, before
    /// general model setup. Older CPUs enable alternative SMRR during setup.
    const RELOCATION: Relocation = Relocation::AfterSetup;
    /// Set it to the I/O APIC where the southbridge routes the 8259 there, or
    /// each interrupt has two paths.
    const PIC: PicRoute = PicRoute::Lint0;
    /// CPU family driver for MP bring-up; also supplies the CPU-model facts
    /// the shared SMM installer needs.
    type Cpu: CpuDriver + SmmCpu;
    fn cpu_driver(
        microcode: Option<&'static [u8]>,
        northbridge: &Self::Northbridge,
        southbridge: &Self::Southbridge,
    ) -> Self::Cpu;
    /// What the chips do right before memory training. A platform that trains
    /// the link between them first (Sandy Bridge) overrides this.
    fn prepare_memory(
        _northbridge: &mut Self::Northbridge,
        southbridge: &mut Self::Southbridge,
    ) -> Result<(), ServiceError> {
        southbridge.pre_raminit_init()
    }
    /// Train DRAM, or replay `cached`, and report the bytes captured, if any.
    /// A chipset that trains from the SPDs on the southbridge's SMBus calls
    /// [`crate::train_from_spds`].
    ///
    /// # Safety
    /// As [`BootblockChipset::train_memory`].
    unsafe fn train_memory(
        northbridge: &mut Self::Northbridge,
        southbridge: &mut Self::Southbridge,
        cached: Option<&[u8]>,
        capture: &mut [u8],
    ) -> Result<Option<usize>, ServiceError>;
    /// Initialize the silicon in the ramstage before PCI is enumerated, for a
    /// platform whose vendor firmware does it.
    ///
    /// # Safety
    /// As [`RamstageChipset::scan_pci`].
    unsafe fn init_silicon(
        _northbridge: &mut Self::Northbridge,
        _southbridge: &mut Self::Southbridge,
    ) -> Result<(), ServiceError> {
        Ok(())
    }
    /// PCI is enumerated and its resources are assigned.
    fn pci_enumerated(
        _northbridge: &mut Self::Northbridge,
        _southbridge: &mut Self::Southbridge,
    ) -> Result<(), ServiceError> {
        Ok(())
    }
    /// Initialize the chipset's devices once PCI allocation placed their
    /// BARs. A platform whose southbridge devices need the northbridge's
    /// (HDA's display codec) overrides this.
    fn init_devices(
        northbridge: &mut Self::Northbridge,
        southbridge: &mut Self::Southbridge,
        _pci: &PciEcam,
    ) -> Result<(), ServiceError> {
        northbridge.post_dram_init()?;
        southbridge.post_dram_init()
    }
    /// The chipset is locked and only the payload is left.
    ///
    /// # Safety
    /// As [`RamstageChipset::before_payload`].
    unsafe fn leave_firmware(
        _northbridge: &mut Self::Northbridge,
        _southbridge: &mut Self::Southbridge,
    ) -> Result<(), ServiceError> {
        Ok(())
    }
}

/// The chipset of a [`PairPlatform`].
pub struct Pair<P: PairPlatform> {
    config: &'static P::Config,
    northbridge: P::Northbridge,
    southbridge: P::Southbridge,
    resume: bool,
}

impl<P: PairPlatform> Pair<P> {
    fn bind(config: &'static P::Config) -> Result<Self, ServiceError> {
        use crate::{IntelNorthbridgeDriver as _, IntelSouthbridgeDriver as _};
        let northbridge = P::Northbridge::new_from_config(config.northbridge())?;
        let mut southbridge = P::Southbridge::new_from_config(config.southbridge())?;
        if let Some(debug) = crate::debug_console::port(config) {
            southbridge.set_ehci_debug(fstart_pci::devfn(debug.device, debug.function), debug.bar);
        }
        Ok(Self {
            config,
            northbridge,
            southbridge,
            resume: false,
        })
    }
}

impl<P: PairPlatform> Chipset for Pair<P> {
    type Config = P::Config;
    type Northbridge = P::Northbridge;
    type Southbridge = P::Southbridge;
    const S3_RESUME: bool = P::Northbridge::S3_REPLAY;

    fn chips(&self) -> (&P::Northbridge, &P::Southbridge) {
        (&self.northbridge, &self.southbridge)
    }

    fn chips_mut(&mut self) -> (&mut P::Northbridge, &mut P::Southbridge) {
        (&mut self.northbridge, &mut self.southbridge)
    }

    fn training_identity(&self) -> Option<TrainingIdentity> {
        Some(TrainingIdentity {
            memory: self.northbridge.training_identity()?,
            southbridge: self.southbridge.training_identity()?,
        })
    }

    fn reset(&self, resume: bool) -> ! {
        if resume {
            self.northbridge.prepare_resume_reset();
        }
        self.southbridge.system_reset(true)
    }
}

impl<P: PairPlatform> BootblockChipset for Pair<P> {
    fn open(config: &'static P::Config) -> Result<Self, ServiceError> {
        use crate::IntelNorthbridgeDriver as _;
        let mut this = Self::bind(config)?;
        this.northbridge.pre_console_init()?;
        this.southbridge.bootblock_pre_console_init()?;
        Ok(this)
    }

    fn early_init(&mut self) -> Result<(), ServiceError> {
        self.northbridge.early_init()?;
        self.southbridge.early_init()
    }

    fn boot_path(&mut self) -> BootPath {
        let path = if self.southbridge.detect_s3_resume() {
            BootPath::S3Resume
        } else if self.northbridge.detect_warm_reset() {
            BootPath::WarmReset
        } else {
            BootPath::Normal
        };
        self.northbridge.set_boot_path(path);
        self.southbridge.set_resume(path == BootPath::S3Resume);
        path
    }

    fn prepare_memory(&mut self, windows: BootstrapWindows) -> Result<(), ServiceError> {
        self.northbridge
            .set_bootstrap_windows(windows.postcar, windows.ramstage)?;
        self.northbridge.prepare_training()?;
        P::prepare_memory(&mut self.northbridge, &mut self.southbridge)
    }

    unsafe fn train_memory(
        &mut self,
        cached: Option<&[u8]>,
        capture: &mut [u8],
    ) -> Result<Option<usize>, ServiceError> {
        // SAFETY: the caller's contract.
        unsafe {
            P::train_memory(
                &mut self.northbridge,
                &mut self.southbridge,
                cached,
                capture,
            )
        }
    }

    /// SB DMI enable -> NB negotiation -> SB polling -> NB PM/IGD.
    fn post_dram(&mut self) -> Result<(), ServiceError> {
        self.southbridge.prepare_early_post_dram_init()?;
        self.northbridge.early_post_dram_init()?;
        self.southbridge.early_post_dram_init()?;
        self.northbridge.finish_early_post_dram_init()
    }

    fn ram_end(&self) -> Result<u64, ServiceError> {
        self.northbridge.bootstrap_ram_end()
    }

    fn publish_memory(&self, store: &mut Store) -> Result<(), ServiceError> {
        crate::memory_info::publish(store, self.northbridge.memory_info().as_ref())?;
        crate::memory_info::hand_off(store, self.northbridge.memory_handoff())
    }
}

impl<P: PairPlatform> RamstageChipset for Pair<P> {
    fn open(config: &'static P::Config, resume: bool) -> Result<Self, ServiceError> {
        use crate::IntelNorthbridgeDriver as _;
        let mut this = Self::bind(config)?;
        this.resume = resume;
        this.southbridge.set_resume(resume);
        this.northbridge.pre_console_init()?;
        this.southbridge.pre_console_init()?;
        Ok(this)
    }

    fn early_init(&mut self) -> Result<(), ServiceError> {
        self.northbridge.ramstage_early_init()?;
        self.southbridge.early_init()
    }

    unsafe fn detect_memory(
        &mut self,
        e820: &mut E820State,
        store: &mut Store,
    ) -> Result<(), ServiceError> {
        if let Some(handoff) = crate::memory_info::handed_off(store)? {
            // SAFETY: the caller's store has the entry from the bootblock's
            // driver, and memory kept its content since.
            unsafe { self.northbridge.adopt_memory(handoff)? };
        }
        detect_dram(P::NAME, &self.northbridge, e820)?;
        self.northbridge.memory_detected(e820);
        if self.resume
            && !self
                .southbridge
                .matches_acpi_population(crate::acpi_bars::cold_snapshot(store))
        {
            return Err(ServiceError::HardwareError);
        }
        self.northbridge.chip_init()?;
        self.southbridge.chip_init()
    }

    fn set_s3(&mut self, enabled: bool) {
        self.northbridge.set_s3_enabled(enabled);
        self.southbridge.set_s3_enabled(enabled);
    }

    unsafe fn scan_pci(&mut self) -> Result<Box<PciEcam>, ServiceError> {
        // SAFETY: the caller's contract.
        unsafe { P::init_silicon(&mut self.northbridge, &mut self.southbridge)? };
        let pci = crate::pci::scan(
            &self.northbridge,
            &self.southbridge,
            self.config.pci_hotplug_ports(),
        )?;
        P::pci_enumerated(&mut self.northbridge, &mut self.southbridge)?;
        Ok(pci)
    }

    fn init_devices(&mut self, pci: &PciEcam, store: &mut Store) -> Result<(), ServiceError> {
        let ids = self.config.pci_subsystem_ids();
        crate::pci::set_subsystem_ids(ids, |device, id| {
            self.southbridge.program_subsystem_id(device, id)
        });
        // coreboot pci_dev_set_subsystem(): every enabled onboard function
        // gets a subsystem ID, defaulting to its own VID/DID.
        if self.southbridge.onboard_subsystem_fallback() {
            let listed = |d: u8, f: u8| ids.iter().any(|e| e.device == d && e.function == f);
            for d in 0..32u8 {
                let head = EcamDevice::new(0, d, 0);
                if !head.is_present() {
                    continue;
                }
                let functions = if head.is_multifunction() { 8 } else { 1 };
                for f in 0..functions {
                    let dev = EcamDevice::new(0, d, f);
                    if dev.is_present() && !listed(d, f) {
                        self.southbridge.program_subsystem_id(dev, 0);
                    }
                }
            }
        }
        // A suspended OS keeps the cold DSDT. Never hide Serial IO at a
        // different address; phase failure takes the cold reset path on S3.
        let retained = match self.southbridge.acpi_bar_snapshot() {
            Ok(bars) => crate::acpi_bars::retain(store, &bars, self.resume)?,
            Err(e) if self.resume => return Err(e),
            Err(e) => {
                fstart_log::warn!("ACPI BAR snapshot failed: {:?}", e);
                false
            }
        };
        if !retained {
            fstart_log::warn!("ACPI BAR snapshot not retained; withholding S3");
            self.set_s3(false);
        }
        if P::PIC == PicRoute::IoApic {
            fstart_arch::x86::lapic::Lapic::from_msr().setup_virtual_wire(false);
        }
        P::init_devices(&mut self.northbridge, &mut self.southbridge, pci)
    }

    fn start_cpus(&mut self, smm_image: Option<&[u8]>) -> Result<(), ServiceError> {
        // APs must run the same updated microcode as the BSP, whose update
        // happens in pre-CAR assembly; the blob sits in boot flash.
        let cpu = P::cpu_driver(
            fstart_stage::microcode_blob(),
            &self.northbridge,
            &self.southbridge,
        );
        crate::mp::Start {
            max_cpus: self.config.max_cpus(),
            resume: self.resume,
            smm_image,
            relocation: P::RELOCATION,
            pic: P::PIC,
        }
        .run::<P>(&self.northbridge, &self.southbridge, &cpu)?;
        self.northbridge.post_mp_init()?;
        self.southbridge.post_mp_init()
    }

    fn init_graphics(&mut self, opregion: Option<u32>) -> Result<(), ServiceError> {
        if self.resume {
            self.northbridge.resume_init(opregion)
        } else {
            self.northbridge.stage_local_init()
        }
    }

    fn init_display(
        &mut self,
        memory: OpRegionMemory<'_>,
    ) -> Result<Option<FramebufferInfo>, ServiceError> {
        self.northbridge.post_verify_init(memory)?;
        Ok(self.northbridge.framebuffer_info())
    }

    fn lock_memory(&mut self) -> Result<(), ServiceError> {
        self.northbridge.finalize_init()
    }

    fn lock(&mut self) -> Result<(), ServiceError> {
        self.southbridge.finalize_init()
    }

    unsafe fn before_payload(&mut self) -> Result<(), ServiceError> {
        // SAFETY: forwarded from `RamstageChipset::before_payload`.
        unsafe { P::leave_firmware(&mut self.northbridge, &mut self.southbridge) }
    }
}
