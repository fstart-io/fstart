//! Haswell native-DDR3 + Lynx Point platforms.
//!
//! Board code supplies wiring; this composition layer binds Haswell's
//! [`HaswellPch`] callbacks and apertures to Lynx Point while the shared Intel
//! flow retains ownership of cache integrity, CAR teardown, and S3.

pub use fstart_driver_intel::{
    haswell::{
        Haswell, HaswellConfig, HaswellIgdConfig, HaswellPch, Panel, PchResources, Peg, Slots,
        raminit::spd::Slot,
    },
    lynxpoint::{
        EhciController, Gpios, IrqRoute, Location, LynxPoint, LynxPointConfig, SerialIoMask,
        Usb2Port, Usb3Port,
        gpio::{LpGpio, Mode, Pad, PadTable, Pull},
        smm::Config as SmmConfig,
    },
    southbridge::{
        gpio_ich::GpioConfig,
        hda::HdaConfig,
        lpc::LpcGenericIoDecode,
        smi::{APM_CNT, PrepareError},
    },
};

pub struct HaswellLynxPoint<const LP: bool>;
pub type HaswellUlt = HaswellLynxPoint<true>;
pub type HaswellTrad = HaswellLynxPoint<false>;

const fn lynxpoint_pch<const LP: bool>(southbridge: &LynxPointConfig) -> HaswellPch {
    HaswellPch {
        resources: PchResources {
            rcba_base: fstart_driver_intel::lynxpoint::RCBA as u32,
            pm_base: southbridge.pm_base(),
            pm_size: southbridge.pm_io().size,
            gpio_base: southbridge.gpio_base(),
            gpio_size: if LP { 1024 } else { 128 },
            gpio_fixed: LP,
        },
        me_uma: fstart_driver_intel::lynxpoint::me::uma,
        me_replaced: fstart_driver_intel::lynxpoint::me::replaced,
        me_done: fstart_driver_intel::lynxpoint::me::done,
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Config<const LP: bool> {
    pub northbridge: HaswellConfig,
    pub southbridge: LynxPointConfig,
    pub max_cpus: u16,
    pub subsystem_ids: &'static [crate::facts::PciSubsystemId],
}

impl<const LP: bool> Config<LP> {
    #[must_use]
    pub const fn new(gpio: Gpios) -> Self {
        assert!(
            LP == gpio.lp(),
            "PCH GPIO layout does not match the CPU package"
        );
        let southbridge = LynxPointConfig::new(gpio);
        let mut northbridge = HaswellConfig::new(LP);
        northbridge.pch = lynxpoint_pch::<LP>(&southbridge);
        Self {
            northbridge,
            southbridge,
            max_cpus: if LP { 4 } else { 8 },
            subsystem_ids: &[],
        }
    }

    #[must_use]
    pub const fn build(mut self) -> Self {
        self.northbridge.pch = lynxpoint_pch::<LP>(&self.southbridge);
        let has_static_dimm = !matches!(self.northbridge.slots[0][0], Slot::Empty)
            || !matches!(self.northbridge.slots[0][1], Slot::Empty)
            || !matches!(self.northbridge.slots[1][0], Slot::Empty)
            || !matches!(self.northbridge.slots[1][1], Slot::Empty);
        assert!(
            self.northbridge.select_spd.is_some() || has_static_dimm,
            "the board must wire its DIMMs: set northbridge.slots or northbridge.select_spd"
        );
        assert!(
            self.max_cpus > 0
                && self.northbridge.memory.ult == LP
                && self.southbridge.gpio.lp() == LP
        );
        self
    }
}

impl<const LP: bool> crate::IntelPlatformConfig for Config<LP> {
    fn describe_options(&self, each: &mut dyn FnMut(fstart_options::Entry)) {
        use fstart_driver_intel::IntelSouthbridgeDriver;
        fstart_options::describe(
            LynxPoint::KNOBS,
            &LynxPoint::board_options(&self.southbridge),
            each,
        );
    }

    fn max_cpus(&self) -> u16 {
        self.max_cpus
    }

    fn pci_subsystem_ids(&self) -> &'static [crate::facts::PciSubsystemId] {
        self.subsystem_ids
    }

    fn ehci_debug(&self) -> Option<fstart_driver_usbdebug::Config> {
        self.southbridge
            .ehci_debug(fstart_driver_intel::haswell::ECAM as usize, 64 << 20)
    }
}

impl<const LP: bool> fstart_acpi::PcNamespace for HaswellLynxPoint<LP> {
    const LPC: fstart_acpi::AcpiPath = fstart_driver_intel::namespace::lpc::<Haswell, LynxPoint>();
    const IGD: fstart_acpi::AcpiPath = fstart_driver_intel::namespace::igd::<Haswell>();
}

impl<const LP: bool> crate::IntelPlatform for HaswellLynxPoint<LP> {
    type Config = Config<LP>;
    const NAME: &'static str = if LP {
        "haswell/lynxpoint-lp"
    } else {
        "haswell/lynxpoint"
    };
    const CAR_BASE: u64 = 0xff7c_0000;
    const CAR_SIZE: u64 = 0x40000;
    const BOOTBLOCK_STACK: u64 = 0x20000;
    const FIT: bool = true;
    const STAGE_WINDOWS: crate::facts::StageWindows = crate::facts::StageWindows::ABOVE_128M;
    const MICROCODE_SIGNATURES: &'static [&'static str] = if LP {
        &["06-45-01", "06-3d-04"]
    } else {
        &["06-3c-03", "06-46-01", "06-47-01"]
    };
}

#[cfg(feature = "bundle")]
mod stage {
    extern crate alloc;

    use super::*;
    use crate::{
        BootPath, BootblockChipset, Chipset, IntelChipsetConfig, IntelNorthbridgeDriver,
        IntelPlatform, IntelSouthbridgeDriver, IntelStages, RamstageChipset,
        chipset::{BootstrapWindows, TrainingIdentity, detect_dram},
        mp::{PicRoute, Relocation},
    };
    use alloc::boxed::Box;
    use fstart_arch::x86::cpu::intel::haswell::HaswellCpu;
    use fstart_core::services::{FramebufferInfo, ServiceError, memory_detect::E820State};
    use fstart_driver_intel::igd::OpRegionMemory;
    use fstart_pci::PciEcam;
    use fstart_store::Store;

    impl<const LP: bool> IntelStages for HaswellLynxPoint<LP> {
        type Chipset = HaswellChipset<LP>;

        fn reset_failed_postcar_resume() -> ! {
            LynxPoint::reset_failed_resume()
        }

        fn training_buffers() -> Option<crate::memory_cache::TrainingBuffers<'static>> {
            static WORK: crate::memory_cache::TrainingWorkspace<
                { fstart_driver_intel::haswell::raminit::CACHE_BYTES },
            > = crate::memory_cache::TrainingWorkspace::new();
            WORK.take()
        }

        fn bootblock_car_log() -> Option<&'static mut [u8]> {
            static LOG: crate::store::CarLogWorkspace<0x4000> =
                crate::store::CarLogWorkspace::new();
            LOG.take()
        }
    }

    /// The system agent and its PCH, on one package if `LP`.
    pub struct HaswellChipset<const LP: bool> {
        config: &'static Config<LP>,
        system_agent: Haswell,
        pch: LynxPoint,
        resume: bool,
    }

    impl<const LP: bool> HaswellChipset<LP> {
        fn bind(config: &'static Config<LP>) -> Result<Self, ServiceError> {
            let system_agent = Haswell::new_from_config(&config.northbridge)?;
            let mut pch = LynxPoint::new_from_config(&config.southbridge)?;
            if let Some(debug) = crate::debug_console::port(config) {
                pch.set_ehci_debug(fstart_pci::devfn(debug.device, debug.function), debug.bar);
            }
            Ok(Self {
                config,
                system_agent,
                pch,
                resume: false,
            })
        }
    }

    impl<const LP: bool> Chipset for HaswellChipset<LP> {
        type Config = Config<LP>;
        type Northbridge = Haswell;
        type Southbridge = LynxPoint;
        const S3_RESUME: bool = true;

        fn chips(&self) -> (&Haswell, &LynxPoint) {
            (&self.system_agent, &self.pch)
        }

        fn chips_mut(&mut self) -> (&mut Haswell, &mut LynxPoint) {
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
            self.pch.system_reset(true)
        }
    }

    impl<const LP: bool> BootblockChipset for HaswellChipset<LP> {
        fn open(config: &'static Config<LP>) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.system_agent.pre_console_init()?;
            this.pch.bootblock_pre_console_init()?;
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), ServiceError> {
            self.system_agent.early_init()?;
            self.pch.early_init()
        }

        fn boot_path(&mut self) -> BootPath {
            let path = if self.pch.detect_s3_resume() {
                BootPath::S3Resume
            } else if self.system_agent.detect_warm_reset() {
                BootPath::WarmReset
            } else {
                BootPath::Normal
            };
            self.system_agent.set_boot_path(path);
            self.pch.set_resume(path == BootPath::S3Resume);
            path
        }

        /// The system agent samples whether the CPU was replaced and DRAM kept
        /// its power, before the PCH starts its own setup.
        fn prepare_memory(&mut self, windows: BootstrapWindows) -> Result<(), ServiceError> {
            self.system_agent
                .set_bootstrap_windows(windows.postcar, windows.ramstage);
            self.system_agent.prepare_training()?;
            self.pch.pre_raminit_init()
        }

        unsafe fn train_memory(
            &mut self,
            cached: Option<&[u8]>,
            capture: &mut [u8],
        ) -> Result<Option<usize>, ServiceError> {
            crate::train_from_spds(&mut self.system_agent, &mut self.pch, cached, capture)
        }

        fn post_dram(&mut self) -> Result<(), ServiceError> {
            Ok(())
        }

        fn ram_end(&self) -> Result<u64, ServiceError> {
            self.system_agent.bootstrap_ram_end()
        }

        fn publish_memory(&self, store: &mut Store) -> Result<(), ServiceError> {
            crate::memory_info::publish(store, self.system_agent.memory_info().as_ref())
        }
    }

    impl<const LP: bool> RamstageChipset for HaswellChipset<LP> {
        fn open(config: &'static Config<LP>, resume: bool) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.resume = resume;
            this.pch.set_resume(resume);
            this.system_agent.pre_console_init()?;
            this.pch.pre_console_init()?;
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), ServiceError> {
            self.system_agent.ramstage_early_init()?;
            self.pch.early_init()
        }

        /// On a resume the board must have the root ports it had when the OS
        /// got its tables, checked before any port is hidden.
        unsafe fn detect_memory(
            &mut self,
            e820: &mut E820State,
            store: &mut Store,
        ) -> Result<(), ServiceError> {
            detect_dram(HaswellLynxPoint::<LP>::NAME, &self.system_agent, e820)?;
            let cold = crate::acpi_bars::cold_snapshot(store);
            if self.resume && !self.pch.matches_acpi_population(cold) {
                return Err(ServiceError::HardwareError);
            }
            self.system_agent.chip_init()?;
            self.pch.chip_init()
        }

        fn set_s3(&mut self, enabled: bool) {
            self.pch.set_s3_enabled(enabled);
        }

        unsafe fn scan_pci(&mut self) -> Result<Box<PciEcam>, ServiceError> {
            crate::pci::scan(&self.system_agent, &self.pch, &[])
        }

        fn init_devices(&mut self, pci: &PciEcam, store: &mut Store) -> Result<(), ServiceError> {
            let set = |device, id| self.pch.program_subsystem_id(device, id);
            crate::pci::set_subsystem_ids(self.config.subsystem_ids, set);
            // coreboot pci_dev_set_subsystem(): the other onboard functions
            // default to their own vendor and device ID.
            let onboard = pci.devices().filter(|address| address.bus() == 0);
            for device in onboard.filter_map(|address| pci.device(address)) {
                let listed = |e: &crate::facts::PciSubsystemId| {
                    (e.device, e.function) == (device.dev(), device.func())
                };
                if !self.config.subsystem_ids.iter().any(listed) {
                    set(device, 0);
                }
            }
            // A suspended OS keeps the cold DSDT. Never hide Serial IO at a
            // different address; failure takes the cold reset path on S3.
            let retained = match self.pch.acpi_bar_snapshot() {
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
            fstart_arch::x86::lapic::Lapic::from_msr().setup_virtual_wire(false);
            self.system_agent.post_dram_init()?;
            self.pch.post_dram_init()
        }

        /// The system agent releases the package power limits once every core
        /// has its C-states, and the PCH follows it into power management.
        fn start_cpus(&mut self, smm_image: Option<&[u8]>) -> Result<(), ServiceError> {
            let cpu = HaswellCpu {
                microcode: fstart_stage::microcode_blob(),
                tcc_offset: self.config.northbridge.tcc_offset,
            };
            crate::mp::Start {
                max_cpus: self.config.max_cpus,
                resume: self.resume,
                smm_image,
                // Microcode loads a second time after the relocation, before
                // the model setup.
                relocation: Relocation::BeforeSetup,
                pic: PicRoute::IoApic,
            }
            .run::<HaswellLynxPoint<LP>>(&self.system_agent, &self.pch, &cpu)?;
            self.system_agent.post_mp_init()?;
            self.pch.post_mp_init()
        }

        fn init_graphics(&mut self, opregion: Option<u32>) -> Result<(), ServiceError> {
            if self.resume {
                self.system_agent.resume_init(opregion)
            } else {
                self.system_agent.stage_local_init()
            }
        }

        fn init_display(
            &mut self,
            memory: OpRegionMemory<'_>,
        ) -> Result<Option<FramebufferInfo>, ServiceError> {
            self.system_agent.post_verify_init(memory)?;
            Ok(self.system_agent.framebuffer_info())
        }

        fn lock_memory(&mut self) -> Result<(), ServiceError> {
            self.system_agent.finalize_init()
        }

        fn lock(&mut self) -> Result<(), ServiceError> {
            self.pch.finalize_init()
        }
    }

    impl<const LP: bool> IntelChipsetConfig for Config<LP> {
        type Northbridge = Haswell;
        type Southbridge = LynxPoint;

        fn northbridge(&'static self) -> &'static HaswellConfig {
            &self.northbridge
        }

        fn southbridge(&'static self) -> &'static LynxPointConfig {
            &self.southbridge
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ult_and_traditional_geometry_bind_lynxpoint_resources() {
        static P: PadTable = [Pad::new(Mode::Native); 95];
        let mut ult = Config::<true>::new(Gpios::Lp(&P));
        ult.northbridge.slots[0][0] = Slot::SmBus(0x50);
        let ult = ult.build();
        assert!(ult.northbridge.memory.ult);
        assert_eq!(ult.southbridge.pm_base(), 0x1000);
        assert_eq!(ult.southbridge.gpio_base(), 0x1400);
        assert_eq!(
            ult.northbridge.pch.resources,
            PchResources {
                rcba_base: fstart_driver_intel::lynxpoint::RCBA as u32,
                pm_base: 0x1000,
                pm_size: 256,
                gpio_base: 0x1400,
                gpio_size: 1024,
                gpio_fixed: true,
            }
        );

        static G: GpioConfig = GpioConfig::new();
        let mut trad = Config::<false>::new(Gpios::Traditional(&G));
        trad.northbridge.slots[0][0] = Slot::SmBus(0x50);
        let trad = trad.build();
        assert!(!trad.northbridge.memory.ult);
        assert_eq!(trad.southbridge.pm_base(), 0x500);
        assert_eq!(trad.southbridge.gpio_base(), 0x580);
        assert_eq!(
            trad.northbridge.pch.resources,
            PchResources {
                rcba_base: fstart_driver_intel::lynxpoint::RCBA as u32,
                pm_base: 0x500,
                pm_size: 128,
                gpio_base: 0x580,
                gpio_size: 128,
                gpio_fixed: false,
            }
        );

        use crate::IntelPlatformConfig;
        let ult_dbg = ult.ehci_debug().unwrap();
        assert_eq!(
            (
                ult_dbg.ecam_base,
                ult_dbg.device,
                ult_dbg.function,
                ult_dbg.bar
            ),
            (0xf000_0000, 0x1d, 0, 0xfef0_0000)
        );
        let trad_dbg = trad.ehci_debug().unwrap();
        assert_eq!(
            (
                trad_dbg.ecam_base,
                trad_dbg.device,
                trad_dbg.function,
                trad_dbg.bar
            ),
            (0xf000_0000, 0x1a, 0, 0xfef0_0000)
        );
    }

    #[test]
    #[should_panic(expected = "the board must wire its DIMMs")]
    fn rejects_unwired_dimms() {
        static P: PadTable = [Pad::new(Mode::Native); 95];
        let _ = Config::<true>::new(Gpios::Lp(&P)).build();
    }
}
