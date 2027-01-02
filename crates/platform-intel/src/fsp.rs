// SPDX-License-Identifier: MIT OR Apache-2.0
//! The chipsets on an Intel FSP: a processor whose driver calls the FSP, and
//! its PCH. FSP-M trains the memory in the bootblock, from flash. FSP-S sets up
//! the silicon in the ramstage, and hears about the PCI scan and the payload.
//!
//! A platform says what goes on around those calls ([`FspPlatform`]). The FSP
//! keeps its own training data, and nothing resumes from S3 with it yet.

extern crate alloc;

use crate::{
    BootPath, IntelChipsetConfig, IntelNorthbridgeDriver as _, IntelPlatform,
    IntelSouthbridgeDriver as _, NorthbridgeAcpi, SouthbridgeAcpi,
    chipset::{
        BootblockChipset, BootstrapWindows, Chipset, Graphics, Parked, RamstageChipset,
        TrainingIdentity, detect_dram, park,
    },
};
use alloc::{boxed::Box, vec::Vec};
use fstart_arch::x86::{
    cpu::intel::smm::{SmiControl, SmramControl},
    mp::MpHandle,
};
use fstart_core::services::{FramebufferInfo, ServiceError, memory_detect::E820State};
use fstart_driver_intel::fsp::{FspPch, FspProcessor, check_memory};
use fstart_fsp::{
    Component, Kind,
    api::{Failure, Progress, Silicon},
};
use fstart_pci::PciEcam;
use fstart_store::Store;

type FspError<P> = <<P as FspPlatform>::Processor as FspProcessor>::Error;

/// What an [`Fsp`] needs of its platform besides the two drivers.
pub trait FspPlatform:
    IntelPlatform<
        Config: IntelChipsetConfig<Northbridge = Self::Processor, Southbridge = Self::Pch>,
    > + Sized
{
    type Processor: FspProcessor + SmramControl + NorthbridgeAcpi<Self::Processor>;
    type Pch: FspPch + SmiControl + SouthbridgeAcpi<Self::Pch>;
    /// See [`RamstageChipset::Cpus`].
    type Cpus: AsRef<MpHandle>;

    /// The register windows that FSP-M needs.
    fn early_init(chipset: &mut Fsp<Self>) -> Result<(), ServiceError>;
    /// Train memory with `fsp_m`.
    ///
    /// # Safety
    /// As [`BootblockChipset::train_memory`]. `fsp_m` is the platform's.
    unsafe fn train_memory(
        chipset: &mut Fsp<Self>,
        fsp_m: Component<'static>,
    ) -> Result<(), FspError<Self>>;
    /// Start the processors and initialize the silicon
    /// ([`Fsp::init_silicon`]), in the order the FSP wants.
    ///
    /// # Safety
    /// As [`RamstageChipset::start_cpus`].
    unsafe fn start_cpus(
        chipset: &mut Fsp<Self>,
        smm_image: Option<Vec<u8>>,
    ) -> Result<(Self::Cpus, Silicon), ServiceError>;
    /// The interrupt controllers and the devices the FSP leaves to us.
    fn init_devices(chipset: &mut Fsp<Self>, pci: &PciEcam) -> Result<(), ServiceError>;
    /// As [`RamstageChipset::finish_cpus`].
    fn finish_cpus(chipset: &mut Fsp<Self>, cpus: Self::Cpus) -> Result<MpHandle, ServiceError>;
    /// Lock the processor, before FSP-S finishes.
    ///
    /// # Safety
    /// [`RamstageChipset::init_devices`] succeeded on this boot, and the other
    /// processors are parked.
    unsafe fn lock(processor: &mut Self::Processor) -> Result<(), FspError<Self>>;
}

/// The chipset of an [`FspPlatform`].
pub struct Fsp<P: FspPlatform> {
    pub(crate) config: &'static P::Config,
    pub(crate) processor: P::Processor,
    pub(crate) pch: P::Pch,
    /// How far FSP-S is.
    silicon: Progress,
}

impl<P: FspPlatform> Fsp<P> {
    fn bind(config: &'static P::Config) -> Result<Self, ServiceError> {
        let mut processor = P::Processor::new_from_config(config.northbridge())?;
        processor.pre_console_init()?;
        Ok(Self {
            config,
            processor,
            pch: P::Pch::new_from_config(config.southbridge())?,
            silicon: Progress::Off,
        })
    }

    /// Initialize the silicon with FSP-S.
    ///
    /// # Safety
    /// Only once in the ramstage, on the BSP, before the PCI scan. No other
    /// processor may run code that needs what the FSP changes.
    pub(crate) unsafe fn init_silicon(&mut self) -> Result<Silicon, ServiceError> {
        use sha2::{Digest, Sha256};
        let base = const { P::FSP.expect("the platform describes its FSP").fixed_base };
        // SAFETY: the PCH maps the fixed RO components through the reset page.
        let fsp_s = unsafe { component(base, Kind::Silicon) }?;
        let digest = fstart_stage::ffs_asset_in_place(Kind::Silicon.file_name())
            .ok_or(ServiceError::NotInitialized)?;
        if Sha256::digest(fsp_s.bytes()).as_slice() != digest {
            fstart_log::error!("FSP-S does not match the signed image");
            return Err(ServiceError::HardwareError);
        }
        // SAFETY: the caller's contract; flash stays mapped.
        let initialized = unsafe { self.processor.init_silicon(fsp_s) };
        self.check("FSP-S", initialized)
    }

    /// Go on after the FSP call `what`, or do the reset it asks for, which any
    /// call may.
    fn check<T, E: Failure>(&self, what: &str, result: Result<T, E>) -> Result<T, ServiceError> {
        let error = match result {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        if let Some(kind) = error.reset() {
            fstart_log::info!("{} asks for a reset", what);
            self.pch.fsp_reset(kind)
        }
        fstart_log::error!("{}: {:?}", what, fstart_log::DebugValue(&error));
        Err(ServiceError::HardwareError)
    }
}

impl<P: FspPlatform> Chipset for Fsp<P> {
    type Config = P::Config;
    type Northbridge = P::Processor;
    type Southbridge = P::Pch;
    const S3_RESUME: bool = false;

    fn chips(&self) -> (&P::Processor, &P::Pch) {
        (&self.processor, &self.pch)
    }

    fn chips_mut(&mut self) -> (&mut P::Processor, &mut P::Pch) {
        (&mut self.processor, &mut self.pch)
    }

    fn training_identity(&self) -> Option<TrainingIdentity> {
        None
    }

    fn reset(&self) -> ! {
        Self::Southbridge::reset_failed_resume()
    }
}

impl<P: FspPlatform> BootblockChipset for Fsp<P> {
    fn open(config: &'static P::Config) -> Result<Self, ServiceError> {
        let mut this = Self::bind(config)?;
        this.pch.open_decodes()?;
        Ok(this)
    }

    fn early_init(&mut self) -> Result<(), ServiceError> {
        P::early_init(self)
    }

    fn boot_path(&mut self) -> BootPath {
        BootPath::Normal
    }

    fn prepare_memory(
        &mut self,
        _boot_path: BootPath,
        _windows: BootstrapWindows,
    ) -> Result<(), ServiceError> {
        Ok(())
    }

    unsafe fn train_memory(
        &mut self,
        _boot_path: BootPath,
        _cached: Option<&[u8]>,
        _capture: &mut [u8],
    ) -> Result<Option<usize>, ServiceError> {
        let base = const { P::FSP.expect("the platform describes its FSP").memory_base };
        // SAFETY: the PCH decodes the last 16 MiB below 4 GiB to the flash.
        let fsp_m = unsafe { component(base, Kind::Memory) }?;
        // SAFETY: the caller's contract.
        let trained = unsafe { P::train_memory(self, fsp_m) };
        self.check("FSP-M", trained)?;
        Ok(None)
    }

    fn post_dram(&mut self) -> Result<(), ServiceError> {
        if let Some((base, size)) = self.processor.tseg() {
            fstart_log::info!("TSEG: {:#x}+{:#x}", base, size);
        }
        // SAFETY: DRAM the FSP reported as free, and nothing is in it yet.
        unsafe { check_memory(self.processor.bootstrap_ram_end()?) }
    }

    fn ram_end(&self) -> Result<u64, ServiceError> {
        self.processor.bootstrap_ram_end().map(u64::from)
    }

    fn publish_memory(&self, store: &mut Store) -> Result<(), ServiceError> {
        crate::memory_info::hand_off(store, self.processor.memory_handoff())
    }
}

impl<P: FspPlatform> RamstageChipset for Fsp<P> {
    type Cpus = P::Cpus;

    /// The decodes of the PCH last from the bootblock.
    fn open(config: &'static P::Config, _resume: bool) -> Result<Self, ServiceError> {
        Self::bind(config)
    }

    fn early_init(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    unsafe fn detect_memory(
        &mut self,
        e820: &mut E820State,
        store: &mut Store,
    ) -> Result<(), ServiceError> {
        let handoff = crate::memory_info::handed_off(store)?.ok_or(ServiceError::NotInitialized)?;
        // SAFETY: the caller's store has the entry from the bootblock's driver,
        // and memory kept its content since.
        unsafe { self.processor.adopt_memory(handoff)? };
        detect_dram(P::NAME, &self.processor, e820)
    }

    fn set_s3(&mut self, _enabled: bool) {}

    unsafe fn start_cpus(
        &mut self,
        smm_image: Option<Vec<u8>>,
    ) -> Result<Self::Cpus, ServiceError> {
        // SAFETY: the caller's contract.
        let (cpus, silicon) = unsafe { P::start_cpus(self, smm_image)? };
        self.silicon = Progress::Initialized(silicon);
        Ok(cpus)
    }

    fn scan_pci(&mut self) -> Result<Box<PciEcam>, ServiceError> {
        let pci = crate::pci::scan(&self.processor, &self.pch, &[])?;
        let told = self.silicon.pci_enumerated();
        self.check("FSP-S after PCI enumeration", told)?;
        Ok(pci)
    }

    fn init_devices(&mut self, pci: &PciEcam, _store: &mut Store) -> Result<(), ServiceError> {
        P::init_devices(self, pci)
    }

    fn finish_cpus(&mut self, cpus: Self::Cpus) -> Result<MpHandle, ServiceError> {
        P::finish_cpus(self, cpus)
    }

    fn init_graphics(
        &mut self,
        _boot: Graphics<'_>,
    ) -> Result<Option<FramebufferInfo>, ServiceError> {
        Ok(None)
    }

    fn lock_memory(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    /// The processor locks its decoders and the FSP ends with the others parked.
    unsafe fn finish(&mut self, mp: MpHandle) -> Result<Parked, ServiceError> {
        self.pch.lock()?;
        let parked = park(self, mp);
        // SAFETY: the caller's contract, and the others are parked.
        let locked = unsafe { P::lock(&mut self.processor) };
        self.check("processor lock", locked)?;
        let finished = self.silicon.finish();
        self.check("FSP-S before the payload", finished)?;
        Ok(parked)
    }
}

/// A fixed-address component in RO. FSP-M runs before the manifest is
/// available. The ramstage verifies FSP-S against the selected FFS.
///
/// # Safety
/// `base` must be in flash that is mapped up to the end of 4 GiB, and stays so.
unsafe fn component(base: u32, kind: Kind) -> Result<Component<'static>, ServiceError> {
    // SAFETY: the caller's flash.
    let flash = unsafe {
        core::slice::from_raw_parts(
            core::ptr::with_exposed_provenance::<u8>(base as usize),
            base.wrapping_neg() as usize,
        )
    };
    Component::parse(flash)
        .ok()
        .filter(|component| component.kind() == kind && component.base() == base)
        .ok_or_else(|| {
            fstart_log::error!("no {} at {:#x}", kind.file_name(), base);
            ServiceError::NotSupported
        })
}
