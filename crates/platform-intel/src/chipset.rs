//! What a chipset does in the stages of the shared Intel flow.
//!
//! [`crate::bootblock`] and [`crate::ramstage`] own what every Intel board
//! does alike: the training cache, the firmware store, the rules of an S3
//! resume, page tables, ACPI and SMBIOS, the payload. A chipset owns its
//! chips and the order in which it calls them. It is one type, so what one
//! chip needs of the other is a call in the chipset and not a hook here.
//!
//! The traits are private to this crate: a board drives the stages, not the
//! chipset.
//!
//! The pieces several chipsets share are functions: [`crate::pci::scan`],
//! [`crate::mp::Cpus`], [`detect_dram`], [`crate::train_from_spds`].

extern crate alloc;

use crate::{IntelChipsetConfig, IntelNorthbridgeDriver, IntelSouthbridgeDriver};
use alloc::{boxed::Box, vec::Vec};
use core::ops::Range;
use fstart_arch::x86::mp::MpHandle;
use fstart_core::services::{
    FramebufferInfo, ServiceError,
    memory_detect::{E820State, MemoryDetector},
};
use fstart_driver_intel::{BootPath, igd::OpRegionMemory, restart::Stop};
use fstart_pci::PciEcam;
use fstart_store::Store;

/// The chips of a platform. The shared flow and the boards read their facts;
/// only the chipset runs their steps.
pub trait Chipset: Sized + 'static {
    type Config: IntelChipsetConfig<Northbridge = Self::Northbridge, Southbridge = Self::Southbridge>
        + 'static;
    type Northbridge: IntelNorthbridgeDriver + crate::NorthbridgeAcpi<Self::Northbridge>;
    type Southbridge: IntelSouthbridgeDriver + crate::SouthbridgeAcpi<Self::Southbridge>;
    /// Whether the chipset can bring retained memory back. This enables
    /// testing on hardware; it does not claim that it was tested.
    const S3_RESUME: bool;

    fn chips(&self) -> (&Self::Northbridge, &Self::Southbridge);
    fn chips_mut(&mut self) -> (&mut Self::Northbridge, &mut Self::Southbridge);
    /// What a cached training depends on: the memory controller with its
    /// policy, and the southbridge. `None` without a training cache.
    fn training_identity(&self) -> Option<TrainingIdentity>;
    /// Reset the system. An S3 resume gives up its retained memory.
    fn reset(&self) -> !;
}

/// The hardware a cached training was made on, as [`crate::memory_cache`]
/// compares it.
pub struct TrainingIdentity {
    pub memory: [u8; 32],
    pub southbridge: [u8; 5],
}

impl TrainingIdentity {
    /// Of the memory controller `memory` and the southbridge it runs with.
    pub(crate) fn new(memory: [u8; 32]) -> Self {
        Self {
            memory,
            southbridge: fstart_driver_intel::southbridge::lpc::training_identity(),
        }
    }
}

/// The linked DRAM windows of the next stages and the active slot FFS.
pub struct BootstrapWindows {
    pub postcar: Range<u64>,
    pub ramstage: Range<u64>,
    pub ffs: fstart_core::description::Range,
}

/// What the graphics device is set up for.
pub enum Graphics<'a> {
    /// A cold boot: publish an OpRegion in this memory and set a mode.
    Cold(OpRegionMemory<'a>),
    /// A resume: publish the OpRegion of the cold boot again, which is at this
    /// address. The OS restores the screen.
    Resume(Option<u32>),
}

/// A chipset in the bootblock, in the order of the calls. A reset that is a step
/// of the setup is a [`Stop::Restart`], which the bootblock executes.
pub trait BootblockChipset: Chipset {
    /// Open the decodes the console needs.
    fn open(config: &'static Self::Config) -> Result<Self, ServiceError>;
    /// The setup up to the SMBus, with the console and the user's options.
    fn early_init(&mut self) -> Result<(), Stop>;
    /// Observe the ACPI wake without clearing SLP_TYP. The southbridge's
    /// first decoded I/O block is the PM window. `boot_path` will also check
    /// chipset-specific retention conditions before allowing a resume.
    fn pending_s3(&self) -> bool {
        use fstart_driver_intel::{IntelSouthbridgeDriver, southbridge::pmio_ich::PmIo};
        Self::S3_RESUME && PmIo::new(self.chips().1.io_blocks()[0].base).is_s3_resume()
    }
    /// Which boot this is. Asked once, since reading it can clear it.
    fn boot_path(&mut self) -> BootPath;
    /// What comes before the training cache is read.
    fn prepare_memory(
        &mut self,
        boot_path: BootPath,
        windows: BootstrapWindows,
    ) -> Result<(), Stop>;
    /// Train DRAM, or replay `cached`, and report the bytes captured, if any.
    ///
    /// # Safety
    /// Only for the bootblock's one memory init, on the BSP, on the platform's
    /// cache-as-RAM and linked stack.
    unsafe fn train_memory(
        &mut self,
        boot_path: BootPath,
        cached: Option<&[u8]>,
        capture: &mut [u8],
    ) -> Result<Option<usize>, Stop>;
    /// Finish the chipset now that DRAM works.
    fn post_dram(&mut self) -> Result<(), Stop>;
    /// Where the DRAM ends that stages and the store may use.
    fn ram_end(&self) -> Result<u64, ServiceError>;
    /// Leave in the store what only the memory init knows.
    fn publish_memory(&self, store: &mut Store) -> Result<(), ServiceError>;
}

/// A chipset in the ramstage, in the order of the calls. An S3 resume makes
/// the same calls. A reset that is a step of the setup is a [`Stop::Restart`],
/// which the ramstage executes.
pub trait RamstageChipset: Chipset {
    /// The started processors, as [`Self::finish_cpus`] takes them.
    type Cpus: AsRef<MpHandle>;

    /// Bind the chips again and open the decodes the console needs.
    fn open(config: &'static Self::Config, resume: bool) -> Result<Self, ServiceError>;
    fn early_init(&mut self) -> Result<(), Stop>;
    /// Fill in the memory map ([`detect_dram`]) and hide the functions the
    /// board does not use.
    ///
    /// # Safety
    /// `store` must be the one this boot's bootblock filled, and memory must
    /// still hold what its addresses point at: a chipset can follow an address
    /// it finds there ([`BootblockChipset::publish_memory`]). The store of a
    /// resume is older, so a chipset with [`Chipset::S3_RESUME`] must not.
    unsafe fn detect_memory(&mut self, e820: &mut E820State, store: &mut Store)
    -> Result<(), Stop>;
    /// Whether the OS may be offered S3.
    fn set_s3(&mut self, enabled: bool);
    /// Start the processors ([`crate::mp::Cpus::start`]), which then wait for
    /// work. What has to come first, or needs them before the PCI scan, is here
    /// too. `smm_image` is the handler to install.
    ///
    /// # Safety
    /// Only once in the ramstage, on the BSP, with no other processor started.
    unsafe fn start_cpus(&mut self, smm_image: Option<Vec<u8>>) -> Result<Self::Cpus, Stop>;
    /// Enumerate PCI and assign its resources ([`crate::pci::scan`]).
    fn scan_pci(&mut self) -> Result<Box<PciEcam>, Stop>;
    /// Program the devices, now that their BARs are assigned.
    fn init_devices(&mut self, pci: &PciEcam, store: &mut Store) -> Result<(), Stop>;
    /// Set up the processors and install the SMM handler
    /// ([`crate::mp::Cpus::finish`]), then what waits for that.
    fn finish_cpus(&mut self, cpus: Self::Cpus) -> Result<MpHandle, ServiceError>;
    /// Set up the graphics device, with the boot media verified.
    fn init_graphics(
        &mut self,
        boot: Graphics<'_>,
    ) -> Result<Option<FramebufferInfo>, ServiceError>;
    /// Lock the memory configuration: before the tables on a cold boot.
    fn lock_memory(&mut self) -> Result<(), ServiceError>;
    /// Lock the rest and take the other processors out of the firmware
    /// ([`park`]), in the order the chips want. The machine is the payload's or
    /// the OS's after this.
    ///
    /// # Safety
    /// [`Self::init_devices`] succeeded on this boot.
    unsafe fn finish(&mut self, mp: MpHandle) -> Result<Parked, Stop>;
}

/// Which boot this is, of a chipset that resumes. A wake from S3 comes first:
/// DRAM is retained then as well.
pub(crate) fn boot_path(s3_wake: bool, kept_memory: impl FnOnce() -> bool) -> BootPath {
    if s3_wake {
        BootPath::S3Resume
    } else if kept_memory() {
        BootPath::WarmReset
    } else {
        BootPath::Normal
    }
}

/// Take the other processors out of the firmware. They poll its mailboxes until
/// then, in memory the payload or the OS will use, so the system resets if one
/// does not answer.
pub(crate) fn park(chipset: &impl Chipset, mp: MpHandle) -> Parked {
    if mp.park().is_err() {
        fstart_log::error!("failed to quiesce APs for OS handoff; resetting");
        fstart_log::flush();
        chipset.reset();
    }
    Parked(())
}

/// The other processors are out of the firmware. Only [`park`] makes one.
pub struct Parked(());

/// The memory map as `northbridge` decodes it.
pub(crate) fn detect_dram(
    name: &str,
    northbridge: &impl MemoryDetector,
    e820: &mut E820State,
) -> Result<(), ServiceError> {
    let count = northbridge.detect_memory(e820.entries_mut())?;
    let total = northbridge.total_ram_bytes()?;
    fstart_log::info!(
        "Detected {} MiB RAM, {} e820 entries from {}",
        total >> 20,
        count,
        name,
    );
    e820.set_detected(count, total)
}
