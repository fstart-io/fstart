//! Desktops with an Intel 4 Series northbridge, and an ICH10 or ICH7.

use crate::legacy_cpu::{LegacyCpu, Lga775};
use core::marker::PhantomData;
use fstart_core::smbios::Attached;
pub use fstart_driver_intel::ich10::{IntelIch10, IntelIch10Config};
pub use fstart_driver_intel::x4x::{IntelX4x, IntelX4xConfig, X4xIgdConfig};

/// The configuration of an X4x board, with southbridge configuration `S`.
#[derive(Debug, Clone, Copy)]
pub struct X4xPlatform<S> {
    pub northbridge: IntelX4xConfig,
    pub southbridge: S,
    pub max_cpus: u16,
    /// What the board has on each PCI Express root port of the southbridge.
    pub pcie_attached: [Option<&'static Attached<'static>>; 6],
    pub pci_subsystem_ids: &'static [crate::facts::PciSubsystemId],
}

impl X4xPlatform<IntelIch10Config> {
    /// Join the chips. Fails the build if the board's settings cannot work.
    #[must_use]
    pub const fn new(northbridge: IntelX4xConfig, southbridge: IntelIch10Config) -> Self {
        crate::require_spd_addresses(northbridge.spd_addresses);
        assert!(
            northbridge.rcba == southbridge.rcba && northbridge.dmibar == southbridge.dmibar,
            "the chips disagree on their address map"
        );
        assert!(
            southbridge.lpc_decode.fixed_io.com_a as u8
                != southbridge.lpc_decode.fixed_io.com_b as u8,
            "COMA and COMB decode the same port"
        );
        fstart_driver_intel::southbridge::lpc::LpcGenericIoDecode::validate_all(
            &southbridge.lpc_decode.generic_io,
        );
        Self {
            northbridge,
            southbridge,
            max_cpus: 4,
            pcie_attached: [None; 6],
            pci_subsystem_ids: &[],
        }
    }
}

pub struct X4xIch10<C = Lga775>(PhantomData<C>);

impl<C> fstart_acpi::PcNamespace for X4xIch10<C> {
    const LPC: fstart_acpi::AcpiPath =
        fstart_driver_intel::namespace::lpc::<IntelX4x, IntelIch10>();
    const IGD: fstart_acpi::AcpiPath = fstart_driver_intel::namespace::igd::<IntelX4x>();
}

impl<C: LegacyCpu> crate::IntelPlatform for X4xIch10<C> {
    type Config = X4xPlatform<IntelIch10Config>;
    const NAME: &'static str = "x4x/ich10";
    const CAR_BASE: u64 = C::CAR_BASE;
    const CAR_SIZE: u64 = C::CAR_SIZE;
    const MICROCODE_SIGNATURES: &'static [&'static str] = C::MICROCODE_SIGNATURES;
    const FIT: bool = false;
    const RETAINING_WARM_RESET: bool = false;
    const MICROCODE_PLATFORMS: fstart_core::intel_microcode::PlatformFlags = C::MICROCODE_PLATFORMS;
}

impl crate::IntelPlatformConfig for X4xPlatform<IntelIch10Config> {
    fn describe_options(&self, each: &mut dyn FnMut(fstart_options::Entry)) {
        crate::facts::describe_chipset::<IntelX4x, IntelIch10>(
            &self.northbridge,
            &self.southbridge,
            each,
        );
    }

    fn max_cpus(&self) -> u16 {
        self.max_cpus
    }

    fn pcie_attached(&self) -> &[Option<&'static Attached<'static>>] {
        &self.pcie_attached
    }

    fn ehci_debug(&self) -> Option<fstart_driver_usbdebug::Config> {
        self.southbridge
            .ehci_debug(self.northbridge.ecam_base as usize)
    }
}

#[cfg(feature = "bundle")]
mod stage {
    extern crate alloc;

    use super::*;
    use crate::{
        BootPath, BootblockChipset, Chipset, IntelChipsetConfig, IntelNorthbridgeDriver,
        IntelPlatform, IntelSouthbridgeDriver, IntelStages, RamstageChipset,
        chipset::{
            BootstrapWindows, Graphics, Parked, TrainingIdentity, boot_path, detect_dram, park,
        },
        legacy_cpu::{CpuPowerPolicy, LegacyCpu},
        mp::{Cpus, Relocation},
    };
    use alloc::{boxed::Box, vec::Vec};
    use core::marker::PhantomData;
    use fstart_arch::x86::mp::MpHandle;
    use fstart_core::services::{FramebufferInfo, ServiceError, memory_detect::E820State};
    use fstart_pci::PciEcam;
    use fstart_store::Store;

    impl<C: LegacyCpu> IntelStages for X4xIch10<C> {
        type Chipset = X4xChipset<C>;
        const CACHE_BIOS_WINDOW: bool = false;

        const TRAINING_BUFFERS: Option<crate::memory_cache::TakeTrainingBuffers> = Some(|| {
            static WORKSPACE: crate::memory_cache::TrainingWorkspace<384> =
                crate::memory_cache::TrainingWorkspace::new();
            WORKSPACE.take()
        });
    }

    pub struct X4xChipset<C> {
        config: &'static X4xPlatform<IntelIch10Config>,
        mch: IntelX4x,
        ich: IntelIch10,
        _cpu: PhantomData<C>,
    }

    impl<C> X4xChipset<C> {
        fn bind(config: &'static X4xPlatform<IntelIch10Config>) -> Result<Self, ServiceError> {
            Ok(Self {
                config,
                mch: IntelX4x::new_from_config(&config.northbridge)?,
                ich: IntelIch10::new_from_config(&config.southbridge)?,
                _cpu: PhantomData,
            })
        }
    }

    impl<C: LegacyCpu> Chipset for X4xChipset<C> {
        type Config = X4xPlatform<IntelIch10Config>;
        type Northbridge = IntelX4x;
        type Southbridge = IntelIch10;
        const S3_RESUME: bool = true;

        fn chips(&self) -> (&IntelX4x, &IntelIch10) {
            (&self.mch, &self.ich)
        }

        fn chips_mut(&mut self) -> (&mut IntelX4x, &mut IntelIch10) {
            (&mut self.mch, &mut self.ich)
        }

        fn training_identity(&self) -> Option<TrainingIdentity> {
            self.mch.training_identity().map(TrainingIdentity::new)
        }

        fn reset(&self) -> ! {
            Self::Southbridge::reset_failed_resume()
        }
    }

    impl<C: LegacyCpu> BootblockChipset for X4xChipset<C> {
        fn open(config: &'static X4xPlatform<IntelIch10Config>) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.mch.pre_console_init()?;
            this.ich.pre_console_init();
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), ServiceError> {
            self.mch.early_init();
            self.ich.early_init()
        }

        fn boot_path(&mut self) -> BootPath {
            boot_path(self.ich.detect_s3_resume(), || self.mch.detect_warm_reset())
        }

        fn prepare_memory(
            &mut self,
            _boot_path: BootPath,
            windows: BootstrapWindows,
        ) -> Result<(), ServiceError> {
            self.mch
                .set_bootstrap_windows(windows.postcar, windows.ramstage)
        }

        unsafe fn train_memory(
            &mut self,
            boot_path: BootPath,
            cached: Option<&[u8]>,
            capture: &mut [u8],
        ) -> Result<Option<usize>, ServiceError> {
            crate::train_from_spds(&mut self.mch, &mut self.ich, boot_path, cached, capture)
        }

        fn post_dram(&mut self) -> Result<(), ServiceError> {
            self.ich.setup_dmi();
            self.mch.early_post_dram_init()?;
            self.ich.poll_vc1()?;
            self.mch.finish_early_post_dram_init()
        }

        fn ram_end(&self) -> Result<u64, ServiceError> {
            self.mch.bootstrap_ram_end()
        }

        fn publish_memory(&self, store: &mut Store) -> Result<(), ServiceError> {
            crate::memory_info::publish(store, self.mch.memory_info().as_ref())
        }
    }

    impl<C: LegacyCpu> RamstageChipset for X4xChipset<C> {
        type Cpus = Cpus<C::Driver>;

        fn open(
            config: &'static X4xPlatform<IntelIch10Config>,
            resume: bool,
        ) -> Result<Self, ServiceError> {
            let mut this = Self::bind(config)?;
            this.ich.set_resume(resume);
            this.mch.pre_console_init()?;
            this.ich.pre_console_init();
            Ok(this)
        }

        fn early_init(&mut self) -> Result<(), ServiceError> {
            self.mch.ramstage_early_init();
            self.ich.early_init()
        }

        unsafe fn detect_memory(
            &mut self,
            e820: &mut E820State,
            _store: &mut Store,
        ) -> Result<(), ServiceError> {
            detect_dram(X4xIch10::<C>::NAME, &self.mch, e820)?;
            self.mch.bound_pci_memory(e820);
            Ok(())
        }

        fn set_s3(&mut self, enabled: bool) {
            self.ich.set_s3_enabled(enabled);
        }

        unsafe fn start_cpus(
            &mut self,
            smm_image: Option<Vec<u8>>,
        ) -> Result<Self::Cpus, ServiceError> {
            let driver = C::cpu_driver(
                fstart_driver_intel::ich9::ich9::DEFAULT_PMBASE.into(),
                fstart_stage::microcode_blob(),
                CpuPowerPolicy::default(),
            );
            Cpus::start::<X4xIch10<C>, _>(driver, &self.ich, self.config.max_cpus, smm_image)
        }

        fn scan_pci(&mut self) -> Result<Box<PciEcam>, ServiceError> {
            crate::pci::scan(&self.mch, &self.ich, &[])
        }

        fn init_devices(&mut self, _pci: &PciEcam, _store: &mut Store) -> Result<(), ServiceError> {
            crate::pci::set_subsystem_ids(
                self.config.pci_subsystem_ids,
                fstart_driver_intel::southbridge::set_subsystem,
            );
            self.ich.init_devices();
            Ok(())
        }

        fn finish_cpus(&mut self, cpus: Self::Cpus) -> Result<MpHandle, ServiceError> {
            cpus.finish::<X4xIch10<C>>(
                Relocation::AfterSetup,
                self.ich.is_resume(),
                &self.mch,
                &self.ich,
            )
        }

        fn init_graphics(
            &mut self,
            boot: Graphics<'_>,
        ) -> Result<Option<FramebufferInfo>, ServiceError> {
            match boot {
                Graphics::Cold(memory) => {
                    self.mch.init_graphics()?;
                    self.mch.init_display(memory);
                    Ok(self.mch.framebuffer_info())
                }
                Graphics::Resume(opregion) => {
                    self.mch.resume_graphics(opregion);
                    Ok(None)
                }
            }
        }

        fn lock_memory(&mut self) -> Result<(), ServiceError> {
            Ok(())
        }

        unsafe fn finish(&mut self, mp: MpHandle) -> Result<Parked, ServiceError> {
            self.ich.lock();
            Ok(park(self, mp))
        }
    }

    impl IntelChipsetConfig for X4xPlatform<IntelIch10Config> {
        type Northbridge = IntelX4x;
        type Southbridge = IntelIch10;

        fn northbridge(&'static self) -> &'static IntelX4xConfig {
            &self.northbridge
        }

        fn southbridge(&'static self) -> &'static IntelIch10Config {
            &self.southbridge
        }
    }
}
