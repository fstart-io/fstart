// SPDX-License-Identifier: MIT OR Apache-2.0

use crate::{
    IntelPlatform, IntelPlatformConfig,
    facts::{FspFacts, TempRamFacts},
};
use fstart_driver_intel::{
    lewisburg, skylake_sp as cpu,
    xeon_sp::{CAR_BASE, CAR_SIZE, FSP_T_CAR_SIZE},
};

#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub northbridge: &'static cpu::Config,
    pub southbridge: &'static lewisburg::Config,
    /// Hardware threads in all sockets.
    pub max_cpus: u16,
    /// The board's names of the memory slots, by socket, channel and slot.
    pub memory_slots: &'static [&'static str],
}

pub struct SkylakeSpLewisburg;

const BOOTBLOCK_CAR: u32 = CAR_BASE + cpu::FSP_M_CAR_SIZE;

impl IntelPlatform for SkylakeSpLewisburg {
    type Config = Config;
    const NAME: &'static str = "skylake-sp/lewisburg";
    const CAR_BASE: u64 = BOOTBLOCK_CAR as u64;
    const CAR_SIZE: u64 = (CAR_SIZE - cpu::FSP_M_CAR_SIZE - FSP_T_CAR_SIZE) as u64;
    const BOOTBLOCK_STACK: u64 = 0x1_0000;
    const FIT: bool = true;
    const STAGE_WINDOWS: crate::facts::StageWindows = crate::facts::StageWindows::ABOVE_128M;
    const RETAINING_WARM_RESET: bool = false;
    const MICROCODE_SIGNATURES: &'static [&'static str] = &["06-55-04"];
    /// The layout the FSP build is rebased to.
    const FSP: Option<FspFacts> = Some(FspFacts {
        image: "skylake-sp-fsp.fd",
        temp_ram: Some(TempRamFacts {
            base: 0xffef_0000,
            build: cpu::FSP_BUILD,
            car: (CAR_BASE, CAR_SIZE),
        }),
        memory_base: 0xffc0_0000,
        memory_build: cpu::FSP_BUILD,
        silicon_build: cpu::FSP_BUILD,
    });
}

impl IntelPlatformConfig for Config {
    fn describe_options(&self, each: &mut dyn FnMut(fstart_options::Entry)) {
        crate::facts::describe_chipset::<cpu::SkylakeSp, lewisburg::Lewisburg>(
            self.northbridge,
            self.southbridge,
            each,
        );
    }

    fn max_cpus(&self) -> u16 {
        self.max_cpus
    }

    fn memory_slots(&self) -> &'static [&'static str] {
        self.memory_slots
    }
}

impl fstart_acpi::PcNamespace for SkylakeSpLewisburg {
    const LPC: fstart_acpi::AcpiPath =
        fstart_driver_intel::namespace::lpc::<cpu::SkylakeSp, lewisburg::Lewisburg>();
    const IGD: fstart_acpi::AcpiPath = fstart_driver_intel::namespace::igd::<cpu::SkylakeSp>();
}

#[cfg(feature = "bundle")]
mod stage {
    extern crate alloc;

    use super::*;
    use crate::{
        BootPath, BootblockChipset, Chipset, IntelChipsetConfig, IntelNorthbridgeDriver,
        IntelSouthbridgeDriver, IntelStages, RamstageChipset,
        chipset::{BootstrapWindows, Graphics, Parked, TrainingIdentity, detect_dram, park},
        fsp,
        mp::{Cpus, Relocation},
    };
    use alloc::{boxed::Box, vec::Vec};
    use fstart_arch::x86::{cpu::intel::skylake_sp::SkylakeSpCpuDriver, mp::MpHandle};
    use fstart_core::services::{FramebufferInfo, ServiceError, memory_detect::E820State};
    use fstart_driver_intel::xeon_sp::Access;
    use fstart_pci::PciEcam;
    use fstart_store::Store;

    /// What the payload may do below 1 MiB. The tables there need no more
    /// writes, but a PC BIOS and its option ROMs go there: crabios, or SeaBIOS
    /// from the coreboot payload.
    const PAYLOAD_ACCESS: Access = if cfg!(any(
        feature = "payload-coreboot",
        feature = "payload-crabios"
    )) {
        Access::ReadWrite
    } else {
        Access::ReadOnly
    };

    impl IntelStages for SkylakeSpLewisburg {
        type Chipset = SkylakeSpChipset;
        const CACHE_BIOS_WINDOW: bool = false;

        const TRAINING_BUFFERS: Option<crate::memory_cache::TakeTrainingBuffers> = None;
    }

    /// The processors of every socket and the PCH of the first.
    pub struct SkylakeSpChipset {
        config: &'static Config,
        processors: cpu::SkylakeSp,
        pch: lewisburg::Lewisburg,
        resume: bool,
    }

    impl SkylakeSpChipset {
        fn bind(config: &'static Config) -> Result<Self, ServiceError> {
            Ok(Self {
                config,
                processors: cpu::SkylakeSp::new_from_config(config.northbridge)?,
                pch: lewisburg::Lewisburg::new_from_config(config.southbridge)?,
                resume: false,
            })
        }
    }

    impl Chipset for SkylakeSpChipset {
        type Config = Config;
        type Northbridge = cpu::SkylakeSp;
        type Southbridge = lewisburg::Lewisburg;
        const S3_RESUME: bool = false;

        fn chips(&self) -> (&cpu::SkylakeSp, &lewisburg::Lewisburg) {
            (&self.processors, &self.pch)
        }

        fn chips_mut(&mut self) -> (&mut cpu::SkylakeSp, &mut lewisburg::Lewisburg) {
            (&mut self.processors, &mut self.pch)
        }

        /// The FSP keeps its own training data.
        fn training_identity(&self) -> Option<TrainingIdentity> {
            None
        }

        fn reset(&self) -> ! {
            fstart_arch::x86::boot::system_reset(true)
        }
    }

    impl BootblockChipset for SkylakeSpChipset {
        fn open(config: &'static Config) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.processors.pre_console_init()?;
            this.pch.bootblock_pre_console_init()?;
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), ServiceError> {
            Ok(())
        }

        fn boot_path(&mut self) -> BootPath {
            BootPath::Normal
        }

        fn prepare_memory(
            &mut self,
            _boot_path: BootPath,
            _windows: BootstrapWindows,
        ) -> Result<(), ServiceError> {
            self.pch.pre_raminit_init()
        }

        unsafe fn train_memory(
            &mut self,
            _boot_path: BootPath,
            _cached: Option<&[u8]>,
            _capture: &mut [u8],
        ) -> Result<Option<usize>, ServiceError> {
            const BASE: u32 = SkylakeSpLewisburg::FSP.unwrap().memory_base;
            // SAFETY: the PCH decodes the last 16 MiB below 4 GiB to the flash.
            let fsp_m = unsafe { fsp::memory_component(BASE) }?;
            // SAFETY: the caller runs once on the BSP, with the bootblock's
            // data and stack linked above FSP-M's part of cache-as-RAM.
            let trained = unsafe { self.processors.init_memory(fsp_m) };
            fsp::finish("FSP-M", trained, |reset| self.pch.fsp_reset(reset))?;
            Ok(None)
        }

        fn post_dram(&mut self) -> Result<(), ServiceError> {
            self.processors.early_post_dram_init()
        }

        fn ram_end(&self) -> Result<u64, ServiceError> {
            self.processors.bootstrap_ram_end()
        }

        fn publish_memory(&self, store: &mut Store) -> Result<(), ServiceError> {
            crate::memory_info::hand_off(store, self.processors.memory_handoff())
        }
    }

    impl RamstageChipset for SkylakeSpChipset {
        type Cpus = Cpus<SkylakeSpCpuDriver>;

        /// The decodes and pads of the PCH last from the bootblock.
        fn open(config: &'static Config, resume: bool) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.resume = resume;
            this.processors.pre_console_init()?;
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), ServiceError> {
            Ok(())
        }

        unsafe fn detect_memory(
            &mut self,
            e820: &mut E820State,
            store: &mut Store,
        ) -> Result<(), ServiceError> {
            let handoff =
                crate::memory_info::handed_off(store)?.ok_or(ServiceError::NotInitialized)?;
            // SAFETY: the caller's store has the entry from the bootblock's
            // driver, and memory kept its content since.
            unsafe { self.processors.adopt_memory(handoff)? };
            detect_dram(SkylakeSpLewisburg::NAME, &self.processors, e820)?;
            self.pch.chip_init()
        }

        fn set_s3(&mut self, _enabled: bool) {}

        /// FSP-S needs the boot processor to itself.
        unsafe fn start_cpus(
            &mut self,
            smm_image: Option<Vec<u8>>,
        ) -> Result<Self::Cpus, ServiceError> {
            let fsp_s = fsp::silicon_component()?;
            // SAFETY: the one call, on the BSP before the others start; flash
            // stays mapped.
            let initialized = unsafe { self.processors.init_silicon(fsp_s) };
            fsp::finish("FSP-S", initialized, |reset| self.pch.fsp_reset(reset))?;
            self.pch.hide_unused()?;
            let driver =
                SkylakeSpCpuDriver::new(fstart_stage::microcode_blob(), self.processors.sockets());
            Cpus::start::<SkylakeSpLewisburg, _>(driver, &self.pch, self.config.max_cpus, smm_image)
        }

        fn scan_pci(&mut self) -> Result<Box<PciEcam>, ServiceError> {
            let pci = crate::pci::scan(&self.processors, &self.pch, &[])?;
            fsp::finish(
                "FSP-S after PCI enumeration",
                self.processors.pci_enumerated(),
                |reset| self.pch.fsp_reset(reset),
            )?;
            Ok(pci)
        }

        fn init_devices(&mut self, pci: &PciEcam, _store: &mut Store) -> Result<(), ServiceError> {
            self.processors.post_dram_init()?;
            self.pch
                .initialize(pci, self.processors.uboxes()?, |slot, pin| {
                    self.processors.bus0_gsi(slot, pin)
                })
        }

        fn finish_cpus(&mut self, cpus: Self::Cpus) -> Result<MpHandle, ServiceError> {
            let mp = cpus.finish::<SkylakeSpLewisburg>(
                Relocation::AfterSetup,
                self.resume,
                &self.processors,
                &self.pch,
            )?;
            self.processors.post_mp_init()?;
            Ok(mp)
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

        /// The processors lock their decoders and the FSP ends with the others
        /// parked.
        unsafe fn finish(&mut self, mp: MpHandle) -> Result<Parked, ServiceError> {
            self.pch.finalize_init()?;
            let parked = park(self, mp);
            // SAFETY: the caller's contract; `init_devices` ran `post_dram_init`,
            // and the others are parked.
            let left = unsafe { self.processors.leave_firmware(PAYLOAD_ACCESS) };
            fsp::finish("FSP-S before the payload", left, |reset| {
                self.pch.fsp_reset(reset)
            })?;
            Ok(parked)
        }
    }

    impl IntelChipsetConfig for Config {
        type Northbridge = cpu::SkylakeSp;
        type Southbridge = lewisburg::Lewisburg;
        fn northbridge(&'static self) -> &'static cpu::Config {
            self.northbridge
        }

        fn southbridge(&'static self) -> &'static lewisburg::Config {
            self.southbridge
        }
    }
}
