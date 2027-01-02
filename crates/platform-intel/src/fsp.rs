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
use fstart_driver_intel::{
    fsp::{FspPch, FspProcessor, check_memory},
    restart::Stop,
};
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
    ) -> Result<(Self::Cpus, Silicon), Stop>;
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
    /// Active slot FFS window set before memory training in bootblock.
    ffs: Option<fstart_core::description::Range>,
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
            ffs: None,
            silicon: Progress::Off,
        })
    }

    /// Initialize the silicon with the slot-local, rebased FSP-S verified
    /// against the mounted slot FFS.
    ///
    /// # Safety
    /// Only once in the ramstage, on the BSP, before the PCI scan. No other
    /// processor may run code that needs what the FSP changes.
    pub(crate) unsafe fn init_silicon(&mut self) -> Result<Silicon, Stop> {
        let bytes = fstart_stage::ffs_asset_in_place(Kind::Silicon.file_name())
            .ok_or(ServiceError::NotInitialized)?;
        let fsp_s = parse_in_place(bytes, Kind::Silicon)?;
        // SAFETY: the caller's contract; flash stays mapped.
        let initialized = unsafe { self.processor.init_silicon(fsp_s) };
        self.check("FSP-S", initialized)
    }

    /// Go on after the FSP call `what`, or prepare the reset it asks for, which
    /// any call may.
    fn check<T, E: Failure>(&self, what: &str, result: Result<T, E>) -> Result<T, Stop> {
        let error = match result {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        if let Some(kind) = error.reset() {
            fstart_log::info!("{} asks for a reset", what);
            return Err(self.pch.fsp_restart(kind)?.into());
        }
        fstart_log::error!("{}: {:?}", what, fstart_log::DebugValue(&error));
        Err(ServiceError::HardwareError.into())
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

    fn early_init(&mut self) -> Result<(), Stop> {
        Ok(P::early_init(self)?)
    }

    fn boot_path(&mut self) -> BootPath {
        BootPath::Normal
    }

    fn prepare_memory(
        &mut self,
        _boot_path: BootPath,
        windows: BootstrapWindows,
    ) -> Result<(), Stop> {
        self.ffs = Some(windows.ffs);
        Ok(())
    }

    unsafe fn train_memory(
        &mut self,
        _boot_path: BootPath,
        _cached: Option<&[u8]>,
        _capture: &mut [u8],
    ) -> Result<Option<usize>, Stop> {
        let ffs = self.ffs.ok_or(ServiceError::NotInitialized)?;
        // SAFETY: `ffs` is the selected flash window mapped below 4 GiB.
        let fsp_m = unsafe { verify_slot_memory_component(ffs) }?;
        // SAFETY: the caller's contract.
        let trained = unsafe { P::train_memory(self, fsp_m) };
        self.check("FSP-M", trained)?;
        Ok(None)
    }

    fn post_dram(&mut self) -> Result<(), Stop> {
        if let Some((base, size)) = self.processor.tseg() {
            fstart_log::info!("TSEG: {:#x}+{:#x}", base, size);
        }
        // SAFETY: DRAM the FSP reported as free, and nothing is in it yet.
        Ok(unsafe { check_memory(self.processor.bootstrap_ram_end()?) }?)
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

    fn early_init(&mut self) -> Result<(), Stop> {
        Ok(())
    }

    unsafe fn detect_memory(
        &mut self,
        e820: &mut E820State,
        store: &mut Store,
    ) -> Result<(), Stop> {
        let handoff = crate::memory_info::handed_off(store)?.ok_or(ServiceError::NotInitialized)?;
        // SAFETY: the caller's store has the entry from the bootblock's driver,
        // and memory kept its content since.
        unsafe { self.processor.adopt_memory(handoff)? };
        Ok(detect_dram(P::NAME, &self.processor, e820)?)
    }

    fn set_s3(&mut self, _enabled: bool) {}

    unsafe fn start_cpus(&mut self, smm_image: Option<Vec<u8>>) -> Result<Self::Cpus, Stop> {
        // SAFETY: the caller's contract.
        let (cpus, silicon) = unsafe { P::start_cpus(self, smm_image)? };
        self.silicon = Progress::Initialized(silicon);
        Ok(cpus)
    }

    fn scan_pci(&mut self) -> Result<Box<PciEcam>, Stop> {
        let pci = crate::pci::scan(&self.processor, &self.pch, &[])?;
        let told = self.silicon.pci_enumerated();
        self.check("FSP-S after PCI enumeration", told)?;
        Ok(pci)
    }

    fn init_devices(&mut self, pci: &PciEcam, _store: &mut Store) -> Result<(), Stop> {
        Ok(P::init_devices(self, pci)?)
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
    unsafe fn finish(&mut self, mp: MpHandle) -> Result<Parked, Stop> {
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

/// Authenticate the active slot's FFS `Root` and `DirectoryView`, verify
/// `"fsp-m"`'s SHA-256 digest in place, and confirm it was rebased to its live
/// flash address.
///
/// # Safety
/// `ffs` must describe a mapped, immutable flash window below 4 GiB that stays
/// mapped for `'static`.
unsafe fn verify_slot_memory_component(
    ffs: fstart_core::description::Range,
) -> Result<Component<'static>, ServiceError> {
    use fstart_core::services::BootMedia;
    use sha2::{Digest, Sha256};

    // SAFETY: caller guarantees `ffs` is a mapped flash window below 4 GiB.
    let (media, _, root) = unsafe { crate::boot::authenticate_bootblock_root(ffs) }?;
    let dir_ref = root.directory();
    let dir_off = usize::try_from(dir_ref.offset).map_err(|_| ServiceError::InvalidParam)?;
    let dir_len = usize::try_from(dir_ref.size).map_err(|_| ServiceError::InvalidParam)?;
    let dir_bytes = media
        .map(dir_off, dir_len)
        .ok_or(ServiceError::InvalidParam)?;
    dir_ref
        .verify_bytes(dir_bytes)
        .map_err(|_| ServiceError::HardwareError)?;
    let directory =
        fstart_ffs::DirectoryView::parse(dir_bytes).map_err(|_| ServiceError::HardwareError)?;
    let (offset, stored_size, stored_digest) = directory
        .in_place_data_file(Kind::Memory.file_name())
        .map_err(|_| ServiceError::NotSupported)?;
    let end = offset
        .checked_add(u64::from(stored_size))
        .ok_or(ServiceError::InvalidParam)?;
    if end > ffs.size {
        return Err(ServiceError::InvalidParam);
    }
    let addr = ffs
        .base
        .checked_add(offset)
        .and_then(|a| usize::try_from(a).ok())
        .filter(|&a| a != 0)
        .ok_or(ServiceError::InvalidParam)?;
    let size = usize::try_from(stored_size).map_err(|_| ServiceError::InvalidParam)?;
    // SAFETY: caller guarantees `ffs` is a mapped, immutable flash window for
    // `'static`, and `offset..end` lies within `ffs`.
    let bytes: &'static [u8] =
        unsafe { core::slice::from_raw_parts(core::ptr::with_exposed_provenance(addr), size) };
    if Sha256::digest(bytes).as_slice() != stored_digest {
        fstart_log::error!("FSP-M does not match the signed image");
        return Err(ServiceError::HardwareError);
    }
    parse_in_place(bytes, Kind::Memory)
}

/// Parse an authenticated in-place FSP component and verify its `ImageBase`
/// matches its live physical flash address.
fn parse_in_place(bytes: &'static [u8], kind: Kind) -> Result<Component<'static>, ServiceError> {
    let addr = bytes.as_ptr().addr();
    let expected = u32::try_from(addr).map_err(|_| ServiceError::NotSupported)?;
    Component::verify_in_place(bytes, kind, expected).map_err(|_| {
        fstart_log::error!("{} invalid or not rebased to {:#x}", kind.file_name(), addr);
        ServiceError::NotSupported
    })
}
