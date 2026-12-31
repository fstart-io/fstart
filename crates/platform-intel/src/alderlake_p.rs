// SPDX-License-Identifier: MIT OR Apache-2.0
//! Alder Lake-P / Raptor Lake-P / Raptor Lake-S on native enhanced NEM CAR
//! with Intel's 32-bit FSP-M and FSP-S.

use crate::{
    IntelPlatform, IntelPlatformConfig,
    facts::{FspFacts, FspSource},
};
use core::marker::PhantomData;
use fstart_driver_intel::{alderlake as cpu, alderlake::FspRevision, alderlake_pch as pch};

/// Chipset constants and driver types bound together per platform pairing so
/// FSP facts and revision identity cannot drift apart.
pub trait Variant: 'static {
    const NAME: &'static str;
    const MICROCODE: &'static [&'static str];
    type FspRev: cpu::FspRevision;
    type Pch: pch::PchVariant;
}

/// Alder Lake-P / Raptor Lake-P pairing (uses `RaptorLakeFspBinPkg/Client/RaptorLakeP`).
pub struct AlderLakeP;
impl Variant for AlderLakeP {
    const NAME: &'static str = "alderlake-p/pch-p";
    const MICROCODE: &'static [&'static str] = &["06-9a-03", "06-9a-04", "06-ba-02"];
    type FspRev = cpu::RevP;
    type Pch = pch::PchP;
}

pub struct RaptorLakeS;
impl Variant for RaptorLakeS {
    const NAME: &'static str = "raptorlake-s/pch-s";
    const MICROCODE: &'static [&'static str] = &["06-97-02", "06-b7-01"];
    type FspRev = cpu::RevS;
    type Pch = pch::PchS;
}

#[derive(Debug, Clone, Copy)]
pub struct Config<V: Variant> {
    pub northbridge: &'static cpu::Config,
    pub southbridge: &'static pch::Config,
    /// Maximum hardware threads on the SoC.
    pub max_cpus: u16,
    _variant: PhantomData<V>,
}

impl<V: Variant> Config<V> {
    #[must_use]
    pub const fn new(
        northbridge: &'static cpu::Config,
        southbridge: &'static pch::Config,
        max_cpus: u16,
    ) -> Self {
        Self {
            northbridge,
            southbridge,
            max_cpus,
            _variant: PhantomData,
        }
    }
}

pub struct AlderLakePlatform<V: Variant>(PhantomData<V>);

pub type AlderLakePPchP = AlderLakePlatform<AlderLakeP>;
pub type RaptorLakeSPchS = AlderLakePlatform<RaptorLakeS>;

impl<V: Variant> IntelPlatform for AlderLakePlatform<V> {
    type Config = Config<V>;
    const NAME: &'static str = V::NAME;
    const CAR_BASE: u64 = cpu::CAR_BASE as u64;
    const CAR_SIZE: u64 = cpu::CAR_SIZE as u64;
    // FSP 2.3 uses the bootblock stack directly (FSP_USES_CB_STACK).
    const BOOTBLOCK_STACK: u64 = 0x8_8000;
    const FIT: bool = true;
    const RETAINING_WARM_RESET: bool = false;
    const STAGE_WINDOWS: crate::facts::StageWindows = crate::facts::StageWindows::ABOVE_128M;
    const MICROCODE_SIGNATURES: &'static [&'static str] = V::MICROCODE;
    const FSP: Option<FspFacts> = Some(FspFacts {
        image: FspSource::Public(V::FspRev::IMAGE),
        temp_ram: None,
        // Both Raptor Lake images put FSP-S before FSP-M.
        fixed_base: 0xffe0_0000,
        memory_base: V::FspRev::MEMORY_BASE,
        memory_build: V::FspRev::FSPM_BUILD,
        silicon_build: V::FspRev::FSPS_BUILD,
    });
}

impl<V: Variant> fstart_acpi::PcNamespace for AlderLakePlatform<V> {
    const LPC: fstart_acpi::AcpiPath = fstart_driver_intel::namespace::lpc::<
        cpu::AlderLake<V::FspRev>,
        pch::AlderLakePch<V::Pch>,
    >();
    const IGD: fstart_acpi::AcpiPath =
        fstart_driver_intel::namespace::igd::<cpu::AlderLake<V::FspRev>>();
}

impl<V: Variant> IntelPlatformConfig for Config<V> {
    type Southbridge = pch::AlderLakePch<V::Pch>;
    fn describe_options(&self, each: &mut dyn FnMut(fstart_options::Entry)) {
        crate::facts::describe_chipset::<cpu::AlderLake<V::FspRev>, pch::AlderLakePch<V::Pch>>(
            self.northbridge,
            self.southbridge,
            each,
        );
    }

    fn max_cpus(&self) -> u16 {
        self.max_cpus
    }
}

#[cfg(feature = "bundle")]
mod stage {
    extern crate alloc;

    use super::*;
    use crate::{
        IntelChipsetConfig, IntelStages,
        fsp::{Fsp, FspPlatform},
        mp::{Cpus, Relocated, Relocation},
    };
    use alloc::vec::Vec;
    use fstart_arch::x86::{cpu::intel::alderlake::AlderLakeCpuDriver, mp::MpHandle};
    use fstart_core::services::ServiceError;
    use fstart_driver_intel::IntelSouthbridgeDriver as _;
    use fstart_driver_intel::restart::Stop;
    use fstart_fsp::{Component, api::Silicon};
    use fstart_pci::PciEcam;
    use spin::mutex::{SpinMutex, SpinMutexGuard};

    /// 16-byte-aligned static heap buffer handed once to FSP-M in bootblock.
    #[repr(C, align(16))]
    struct FspHeap([u8; cpu::FSP_M_HEAP_SIZE]);

    static FSP_M_HEAP: SpinMutex<FspHeap> = SpinMutex::new(FspHeap([0; cpu::FSP_M_HEAP_SIZE]));

    impl<V: Variant> IntelStages for AlderLakePlatform<V> {
        type Chipset = Fsp<Self>;
        const CACHE_BIOS_WINDOW: bool = true;

        const TRAINING_BUFFERS: Option<crate::memory_cache::TakeTrainingBuffers> = None;
    }

    impl<V: Variant> FspPlatform for AlderLakePlatform<V> {
        type Processor = cpu::AlderLake<V::FspRev>;
        type Pch = pch::AlderLakePch<V::Pch>;
        type Cpus = Relocated<Self::Pch>;

        fn early_init(chipset: &mut Fsp<Self>) -> Result<(), ServiceError> {
            chipset.processor.bootblock_early_init()?;
            chipset.pch.early_init()
        }

        unsafe fn train_memory(
            chipset: &mut Fsp<Self>,
            fsp_m: Component<'static>,
        ) -> Result<(), cpu::Error> {
            let smbus = chipset.pch.smbus_mut();
            let smbus = smbus.ok_or(cpu::Error::Spd(ServiceError::NoDevice))?;
            let heap = FSP_M_HEAP.try_lock();
            let heap = heap.ok_or(cpu::Error::Spd(ServiceError::InvalidParam))?;
            // SAFETY: called once on the BSP on native eNEM CAR with an
            // exclusive 16-byte-aligned heap buffer below 4 GiB.
            unsafe {
                (chipset.processor).init_memory(fsp_m, smbus, &mut SpinMutexGuard::leak(heap).0)
            }
        }

        /// Client FSP 2.2+ wants SMBASE relocated before `FspSiliconInit`. It
        /// skips the setup of the processors, which wait at their mailboxes.
        unsafe fn start_cpus(
            chipset: &mut Fsp<Self>,
            smm_image: Option<Vec<u8>>,
        ) -> Result<(Self::Cpus, Silicon), Stop> {
            chipset.processor.reopen_sa_bars();
            chipset.pch.rebind()?;
            if smm_image.is_none() {
                fstart_log::error!("{}: FSP-S needs an SMM handler", Self::NAME);
                return Err(ServiceError::NotInitialized.into());
            }
            let driver = AlderLakeCpuDriver::new(fstart_stage::microcode_blob());
            let cpus =
                Cpus::start::<Self, _>(driver, &chipset.pch, chipset.config.max_cpus, smm_image)?
                    .relocate::<Self, _>(
                    Relocation::AfterSetup,
                    false,
                    &chipset.processor,
                    &chipset.pch,
                )?;
            // SAFETY: the one call; nothing runs on the other processors.
            let silicon = unsafe { chipset.init_silicon()? };
            Ok((cpus, silicon))
        }

        fn init_devices(chipset: &mut Fsp<Self>, pci: &PciEcam) -> Result<(), ServiceError> {
            cpu::AlderLake::<V::FspRev>::enable_pam();
            chipset.pch.initialize(pci)
        }

        fn finish_cpus(
            chipset: &mut Fsp<Self>,
            cpus: Self::Cpus,
        ) -> Result<MpHandle, ServiceError> {
            cpus.activate::<Self>(&chipset.pch)
        }

        unsafe fn lock(processor: &mut Self::Processor) -> Result<(), cpu::Error> {
            processor.lock()
        }
    }

    impl<V: Variant> IntelChipsetConfig for Config<V> {
        type Northbridge = cpu::AlderLake<V::FspRev>;

        fn northbridge(&'static self) -> &'static cpu::Config {
            self.northbridge
        }

        fn southbridge(&'static self) -> &'static pch::Config {
            self.southbridge
        }
    }
}
