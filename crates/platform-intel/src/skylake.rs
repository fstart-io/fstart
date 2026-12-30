// SPDX-License-Identifier: MIT OR Apache-2.0

use crate::{IntelPlatform, IntelPlatformConfig};
pub use fstart_arch::x86::cpu::intel::skylake::{AcpiTimer, Policy as CpuPolicy};
use fstart_driver_intel::{skylake::driver as nb, sunrise_point::driver as sb};

#[derive(Debug, Clone, Copy)]
pub struct SkylakeSunrisePointConfig {
    pub northbridge: &'static nb::Config,
    pub southbridge: &'static sb::Config,
    pub max_cpus: u16,
    pub pci_subsystem_ids: &'static [crate::facts::PciSubsystemId],
    pub pci_hotplug_ports: &'static [crate::facts::PciHotplugPort],
}

impl SkylakeSunrisePointConfig {
    #[must_use]
    pub const fn new(
        northbridge: &'static nb::Config,
        southbridge: &'static sb::Config,
        max_cpus: u16,
        pci_subsystem_ids: &'static [crate::facts::PciSubsystemId],
    ) -> Self {
        let [[a, b], [c, d]] = northbridge.spd_addresses;
        assert!(
            a != 0 || b != 0 || c != 0 || d != 0,
            "the board must wire its DIMMs: northbridge.spd_addresses"
        );
        Self {
            northbridge,
            southbridge,
            max_cpus,
            pci_subsystem_ids,
            pci_hotplug_ports: &[],
        }
    }

    #[must_use]
    pub const fn with_pci_hotplug_ports(
        mut self,
        ports: &'static [crate::facts::PciHotplugPort],
    ) -> Self {
        self.pci_hotplug_ports = ports;
        self
    }
}

pub struct SkylakeSunrisePoint;

impl IntelPlatform for SkylakeSunrisePoint {
    type Config = SkylakeSunrisePointConfig;
    const NAME: &'static str = "skylake/sunrise-point";
    /// coreboot's DCACHE_RAM_BASE/SIZE for Skylake.
    const CAR_BASE: u64 = 0xfef0_0000;
    const CAR_SIZE: u64 = 0x4_0000;
    /// The native DDR4 training's call chain runs deeper than 16 KiB.
    const BOOTBLOCK_STACK: u64 = 0x1_0000;
    const FIT: bool = true;
    const MICROCODE_SIGNATURES: &'static [&'static str] = &[
        "06-4e-03", "06-5e-03", "06-8e-09", "06-8e-0a", "06-9e-09", "06-9e-0a",
    ];
}

impl IntelPlatformConfig for SkylakeSunrisePointConfig {
    fn describe_options(&self, _each: &mut dyn FnMut(fstart_options::Entry)) {}

    fn max_cpus(&self) -> u16 {
        self.max_cpus
    }

    fn pci_subsystem_ids(&self) -> &'static [crate::facts::PciSubsystemId] {
        self.pci_subsystem_ids
    }

    fn pci_hotplug_ports(&self) -> &'static [crate::facts::PciHotplugPort] {
        self.pci_hotplug_ports
    }
}

impl fstart_acpi::PcNamespace for SkylakeSunrisePoint {
    const LPC: fstart_acpi::AcpiPath =
        fstart_driver_intel::namespace::lpc::<nb::IntelSkylake, sb::IntelSunrisePoint>();
    const IGD: fstart_acpi::AcpiPath = fstart_driver_intel::namespace::igd::<nb::IntelSkylake>();
}

#[cfg(feature = "bundle")]
mod stage {
    extern crate alloc;

    use super::*;
    use crate::{
        BootPath, BootblockChipset, Chipset, IntelChipsetConfig, IntelNorthbridgeDriver,
        IntelPlatform, IntelSouthbridgeDriver, IntelStages, RamstageChipset,
        chipset::{BootstrapWindows, TrainingIdentity, boot_path, detect_dram},
        mp::Relocation,
    };
    use alloc::boxed::Box;
    use fstart_arch::x86::cpu::intel::skylake::SkylakeCpuDriver;
    use fstart_core::services::{
        FramebufferInfo, ServiceError,
        memory_detect::{E820State, MemoryDetector as _},
    };
    use fstart_driver_intel::igd::OpRegionMemory;
    use fstart_pci::PciEcam;
    use fstart_store::Store;

    impl IntelStages for SkylakeSunrisePoint {
        type Chipset = SkylakeChipset;

        const CACHE_BIOS_WINDOW: bool = true;
        fn training_buffers() -> Option<crate::memory_cache::TrainingBuffers<'static>> {
            use fstart_driver_intel::skylake::training_cache::RECORD_SIZE;
            static WORKSPACE: crate::memory_cache::TrainingWorkspace<RECORD_SIZE> =
                crate::memory_cache::TrainingWorkspace::new();
            WORKSPACE.take()
        }

        fn bootblock_car_log() -> Option<&'static mut [u8]> {
            static LOG: crate::store::CarLogWorkspace<0x4000> =
                crate::store::CarLogWorkspace::new();
            LOG.take()
        }

        #[cfg(all(feature = "flash-console", feature = "bundle", target_arch = "x86_64"))]
        fn bootblock_car_page_tables()
        -> Option<&'static mut fstart_arch::x86::boot::paging::EntryTables> {
            use core::sync::atomic::{AtomicBool, Ordering};
            use fstart_arch::x86::boot::paging::EntryTables;
            // Not a SpinMutex: its lock byte would pad the 4 KiB-aligned
            // tables by another 4 KiB of CAR.
            static TAKEN: AtomicBool = AtomicBool::new(false);
            static mut TABLES: EntryTables = EntryTables::new();
            if TAKEN.swap(true, Ordering::AcqRel) {
                return None;
            }
            // SAFETY: one-shot exclusive take in BSP CAR BSS.
            Some(unsafe { &mut *core::ptr::addr_of_mut!(TABLES) })
        }

        /// The 100 Series PCH's SPI controller is its own PCI function.
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        unsafe fn cache_flash(
            extent: fstart_driver_intel::southbridge::spi::FlashExtent,
        ) -> Result<fstart_driver_intel::southbridge::spi::CacheSpi, ServiceError> {
            // SAFETY: the caller's contract.
            unsafe { fstart_driver_intel::southbridge::spi::CacheSpi::new_pch(extent) }
        }

        fn reset_failed_postcar_resume() -> ! {
            sb::IntelSunrisePoint::reset_failed_resume()
        }
    }

    pub struct SkylakeChipset {
        config: &'static SkylakeSunrisePointConfig,
        system_agent: nb::IntelSkylake,
        pch: sb::IntelSunrisePoint,
        resume: bool,
    }

    impl SkylakeChipset {
        fn bind(config: &'static SkylakeSunrisePointConfig) -> Result<Self, ServiceError> {
            Ok(Self {
                config,
                system_agent: nb::IntelSkylake::new_from_config(config.northbridge)?,
                pch: sb::IntelSunrisePoint::new_from_config(config.southbridge)?,
                resume: false,
            })
        }
    }

    impl Chipset for SkylakeChipset {
        type Config = SkylakeSunrisePointConfig;
        type Northbridge = nb::IntelSkylake;
        type Southbridge = sb::IntelSunrisePoint;
        const S3_RESUME: bool = true;

        fn chips(&self) -> (&nb::IntelSkylake, &sb::IntelSunrisePoint) {
            (&self.system_agent, &self.pch)
        }

        fn chips_mut(&mut self) -> (&mut nb::IntelSkylake, &mut sb::IntelSunrisePoint) {
            (&mut self.system_agent, &mut self.pch)
        }

        fn training_identity(&self) -> Option<TrainingIdentity> {
            Some(TrainingIdentity {
                memory: self.system_agent.training_identity()?,
                southbridge: self.pch.training_identity()?,
            })
        }

        fn reset(&self, resume: bool) -> ! {
            if resume {
                self.system_agent.prepare_resume_reset();
            }
            sb::IntelSunrisePoint::reset_failed_resume()
        }
    }

    impl BootblockChipset for SkylakeChipset {
        fn open(config: &'static SkylakeSunrisePointConfig) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.system_agent.pre_console_init()?;
            this.pch.bootblock_pre_console_init()?;
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), ServiceError> {
            self.system_agent.early_init()?;
            self.pch.early_init()
        }

        /// Nothing tells whether DRAM kept its content over a warm reset.
        fn boot_path(&mut self) -> BootPath {
            let path = boot_path(self.pch.detect_s3_resume(), || false);
            self.system_agent.set_boot_path(path);
            self.pch.set_resume(path == BootPath::S3Resume);
            path
        }

        fn prepare_memory(&mut self, _windows: BootstrapWindows) -> Result<(), ServiceError> {
            Ok(())
        }

        /// The memory controller also needs the boot mode and HSIO state the
        /// PCH captured in its early init.
        unsafe fn train_memory(
            &mut self,
            cached: Option<&[u8]>,
            capture: &mut [u8],
        ) -> Result<Option<usize>, ServiceError> {
            let pre_memory = (self.pch.pre_memory_context()).ok_or(ServiceError::NotInitialized)?;
            self.system_agent.set_pre_memory(pre_memory);
            crate::train_from_spds(&mut self.system_agent, &mut self.pch, cached, capture)
        }

        fn post_dram(&mut self) -> Result<(), ServiceError> {
            self.system_agent.check_memory_map()
        }

        fn ram_end(&self) -> Result<u64, ServiceError> {
            self.system_agent.total_ram_bytes()
        }

        fn publish_memory(&self, store: &mut Store) -> Result<(), ServiceError> {
            crate::memory_info::publish(store, self.system_agent.memory_info().as_ref())
        }
    }

    impl RamstageChipset for SkylakeChipset {
        fn open(
            config: &'static SkylakeSunrisePointConfig,
            resume: bool,
        ) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.resume = resume;
            this.pch.set_resume(resume);
            this.system_agent.pre_console_init()?;
            this.pch.pre_console_init()?;
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), ServiceError> {
            self.system_agent.early_init()?;
            self.pch.early_init()
        }

        unsafe fn detect_memory(
            &mut self,
            e820: &mut E820State,
            _store: &mut Store,
        ) -> Result<(), ServiceError> {
            detect_dram(SkylakeSunrisePoint::NAME, &self.system_agent, e820)?;
            self.system_agent.observe_memory();
            self.system_agent.hide_unused()?;
            self.pch.prepare_devices()
        }

        fn set_s3(&mut self, enabled: bool) {
            self.pch.set_s3_enabled(enabled);
        }

        unsafe fn scan_pci(&mut self) -> Result<Box<PciEcam>, ServiceError> {
            crate::pci::scan(&self.system_agent, &self.pch, self.config.pci_hotplug_ports)
        }

        /// The PCH's devices need their assigned BARs, and its HDA the system
        /// agent's display engine for the display codec.
        fn init_devices(&mut self, pci: &PciEcam, _store: &mut Store) -> Result<(), ServiceError> {
            crate::pci::set_subsystem_ids(
                self.config.pci_subsystem_ids,
                fstart_driver_intel::southbridge::set_subsystem,
            );
            fstart_arch::x86::lapic::Lapic::from_msr().setup_virtual_wire(false);
            if self.resume {
                self.system_agent.set_boot_path(BootPath::S3Resume);
            }
            self.system_agent.init_post_memory()?;
            self.system_agent.bind_scanout(pci);
            self.pch.post_pci_init(pci)?;
            let display_audio = self.system_agent.display_audio()?;
            self.pch.initialize_devices(
                display_audio
                    .as_ref()
                    .map(|(graphics, mhz96, tmode2t)| (graphics, *mhz96, *tmode2t)),
            )
        }

        fn start_cpus(&mut self, smm_image: Option<&[u8]>) -> Result<(), ServiceError> {
            let cpu =
                SkylakeCpuDriver::new(self.config.northbridge.cpu, fstart_stage::microcode_blob());
            crate::mp::Start {
                max_cpus: self.config.max_cpus,
                resume: self.resume,
                smm_image,
                relocation: Relocation::AfterSetup,
            }
            .run::<SkylakeSunrisePoint, _>(&self.system_agent, &self.pch, &cpu)
        }

        /// The system agent locks its memory map before the display is set up.
        fn init_graphics(&mut self, opregion: Option<u32>) -> Result<(), ServiceError> {
            self.system_agent.lock()?;
            if self.resume {
                self.system_agent.restore_opregion(opregion);
            }
            Ok(())
        }

        fn init_display(
            &mut self,
            memory: OpRegionMemory<'_>,
        ) -> Result<Option<FramebufferInfo>, ServiceError> {
            self.system_agent.init_display(memory)?;
            Ok(self.system_agent.framebuffer_info())
        }

        fn lock_memory(&mut self) -> Result<(), ServiceError> {
            Ok(())
        }

        fn lock(&mut self) -> Result<(), ServiceError> {
            self.pch.lock()
        }
    }

    impl IntelChipsetConfig for SkylakeSunrisePointConfig {
        type Northbridge = nb::IntelSkylake;
        type Southbridge = sb::IntelSunrisePoint;
        fn northbridge(&'static self) -> &'static nb::Config {
            self.northbridge
        }

        fn southbridge(&'static self) -> &'static sb::Config {
            self.southbridge
        }
    }
}
