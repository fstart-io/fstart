// SPDX-License-Identifier: MIT OR Apache-2.0
//! Alder Lake-P / Raptor Lake-P / Raptor Lake-S on native enhanced NEM CAR
//! with Intel's 32-bit FSP-M and FSP-S.

use crate::{IntelPlatform, IntelPlatformConfig, facts::FspFacts};
use core::marker::PhantomData;
use fstart_driver_intel::{alderlake as cpu, alderlake_pch as pch};

/// Chipset constants and driver types bound together per platform pairing so
/// mismatched FSP blobs and PCH sideband windows cannot compile.
pub trait Variant: 'static {
    const NAME: &'static str;
    const FSP: FspFacts;
    const MICROCODE: &'static [&'static str];
    #[cfg(feature = "bundle")]
    type Northbridge: crate::IntelNorthbridgeDriver<Config = cpu::Config>;
    #[cfg(feature = "bundle")]
    type Southbridge: crate::IntelSouthbridgeDriver<Config = pch::Config>;
}

pub struct AlderLakeP;
impl Variant for AlderLakeP {
    const NAME: &'static str = "alderlake-p/pch-p";
    const FSP: FspFacts = FspFacts {
        image: "raptorlake-p-fsp.fd",
        temp_ram: None,
        memory_base: 0xffe5_f000,
    };
    const MICROCODE: &'static [&'static str] = &["06-9a-03", "06-9a-04", "06-ba-02"];
    #[cfg(feature = "bundle")]
    type Northbridge = cpu::AlderLake<{ cpu::FSP_REVISION_P }>;
    #[cfg(feature = "bundle")]
    type Southbridge = pch::AlderLakePch<pch::PchP>;
}

pub struct RaptorLakeS;
impl Variant for RaptorLakeS {
    const NAME: &'static str = "raptorlake-s/pch-s";
    const FSP: FspFacts = FspFacts {
        image: "raptorlake-s-fsp.fd",
        temp_ram: None,
        memory_base: 0xffe5_f000,
    };
    const MICROCODE: &'static [&'static str] = &["06-97-02", "06-b7-01"];
    #[cfg(feature = "bundle")]
    type Northbridge = cpu::AlderLake<{ cpu::FSP_REVISION_S }>;
    #[cfg(feature = "bundle")]
    type Southbridge = pch::AlderLakePch<pch::PchS>;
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
    const STAGE_WINDOWS: crate::facts::StageWindows = crate::facts::StageWindows::ABOVE_128M;
    const MICROCODE_SIGNATURES: &'static [&'static str] = V::MICROCODE;
    const FSP: Option<FspFacts> = Some(V::FSP);
}

impl fstart_acpi::PcNamespace for AlderLakePPchP {
    const LPC: fstart_acpi::AcpiPath = fstart_driver_intel::namespace::lpc::<
        cpu::AlderLake<{ cpu::FSP_REVISION_P }>,
        pch::AlderLakePch<pch::PchP>,
    >();
    const IGD: fstart_acpi::AcpiPath =
        fstart_driver_intel::namespace::igd::<cpu::AlderLake<{ cpu::FSP_REVISION_P }>>();
}

impl fstart_acpi::PcNamespace for RaptorLakeSPchS {
    const LPC: fstart_acpi::AcpiPath = fstart_driver_intel::namespace::lpc::<
        cpu::AlderLake<{ cpu::FSP_REVISION_S }>,
        pch::AlderLakePch<pch::PchS>,
    >();
    const IGD: fstart_acpi::AcpiPath =
        fstart_driver_intel::namespace::igd::<cpu::AlderLake<{ cpu::FSP_REVISION_S }>>();
}

impl<V: Variant> IntelPlatformConfig for Config<V> {
    fn describe_options(&self, _each: &mut dyn FnMut(fstart_options::Entry)) {}

    fn max_cpus(&self) -> u16 {
        self.max_cpus
    }
}

#[cfg(feature = "bundle")]
mod stage {
    use super::*;
    use crate::{IntelChipsetConfig, IntelEarlyPlatform, IntelRamstagePlatform};
    use fstart_arch::x86::cpu::intel::alderlake::AlderLakeCpuDriver;
    use fstart_core::services::ServiceError;
    use fstart_driver_intel::IntelSouthbridgeDriver;
    use fstart_fsp::{Component, Error as FspError, Kind, Reset, api::CallError};
    use spin::mutex::{SpinMutex, SpinMutexGuard};

    #[repr(C, align(16))]
    struct FspHeap([u8; cpu::FSP_M_HEAP_SIZE]);

    static FSP_M_HEAP: SpinMutex<FspHeap> = SpinMutex::new(FspHeap([0; cpu::FSP_M_HEAP_SIZE]));

    fn fsp_outcome(
        what: &str,
        result: Result<(), cpu::Error>,
    ) -> Result<Option<Reset>, ServiceError> {
        match result {
            Ok(()) => Ok(None),
            Err(cpu::Error::Call(CallError::Fsp(FspError::ResetRequired(reset)))) => {
                Ok(Some(reset))
            }
            Err(cpu::Error::Call(CallError::Fsp(FspError::Status(status)))) => {
                fstart_log::error!("{} failed: {:#x}", what, status);
                Err(ServiceError::HardwareError)
            }
            Err(cpu::Error::WrongFsp) => {
                fstart_log::error!("{} is not the build this firmware was made for", what);
                Err(ServiceError::NotSupported)
            }
            Err(cpu::Error::Spd(_)) => {
                fstart_log::error!("{}: SPD5118 read failed", what);
                Err(ServiceError::HardwareError)
            }
            Err(cpu::Error::NoMemoryMap) => {
                fstart_log::error!("{}: invalid memory map HOBs", what);
                Err(ServiceError::HardwareError)
            }
            Err(cpu::Error::Phase) => {
                fstart_log::error!("{}: invalid FSP phase", what);
                Err(ServiceError::InvalidParam)
            }
            Err(_) => {
                fstart_log::error!("{}: no usable result", what);
                Err(ServiceError::HardwareError)
            }
        }
    }

    fn train_fsp_memory<const FSP_REVISION: u32, V: pch::PchVariant>(
        base: u32,
        northbridge: &mut cpu::AlderLake<FSP_REVISION>,
        southbridge: &mut pch::AlderLakePch<V>,
    ) -> Result<Option<usize>, ServiceError> {
        // SAFETY: flash mapped at the top of 4 GiB.
        let flash = unsafe {
            core::slice::from_raw_parts(
                core::ptr::with_exposed_provenance::<u8>(base as usize),
                base.wrapping_neg() as usize,
            )
        };
        let fsp_m = Component::parse(flash).map_err(|_| {
            fstart_log::error!("no FSP-M at {:#x}", base);
            ServiceError::NotSupported
        })?;
        let smbus = southbridge
            .smbus_mut()
            .ok_or(ServiceError::NotInitialized)?;
        let heap = &mut SpinMutexGuard::leak(FSP_M_HEAP.try_lock().ok_or_else(|| {
            fstart_log::error!("FSP-M: heap already taken");
            ServiceError::HardwareError
        })?)
        .0;
        // SAFETY: single BSP call on native enhanced-NEM CAR; `fsp_m` matches
        // `FSP_REVISION`, the bootblock stack is sized for FSP 2.3, and `heap`
        // is a one-shot 16-byte-aligned CAR buffer exclusively owned here.
        match fsp_outcome("FSP-M", unsafe {
            northbridge.init_memory(fsp_m, smbus, heap)
        })? {
            None => Ok(None),
            Some(reset) => southbridge.fsp_reset(reset),
        }
    }

    fn init_fsp_silicon<const FSP_REVISION: u32, V: pch::PchVariant>(
        northbridge: &mut cpu::AlderLake<FSP_REVISION>,
        southbridge: &mut pch::AlderLakePch<V>,
    ) -> Result<(), ServiceError> {
        let fsp_s = fstart_stage::ffs_asset_in_place(Kind::Silicon.file_name())
            .and_then(|bytes| Component::parse(bytes).ok())
            .ok_or_else(|| {
                fstart_log::error!("no FSP-S that matches the manifest");
                ServiceError::NotSupported
            })?;
        // SAFETY: single BSP call on a DRAM stack before PCI enumeration; flash
        // stays mapped in place.
        match fsp_outcome("FSP-S", unsafe { northbridge.init_silicon(fsp_s) })? {
            None => Ok(()),
            Some(reset) => southbridge.fsp_reset(reset),
        }
    }

    fn late_fsp<V: pch::PchVariant>(
        what: &str,
        result: Result<(), cpu::Error>,
    ) -> Result<(), ServiceError> {
        match fsp_outcome(what, result)? {
            None => Ok(()),
            Some(reset) => pch::AlderLakePch::<V>::reset_for_fsp(reset),
        }
    }

    impl IntelEarlyPlatform for AlderLakePPchP {
        const CACHE_BIOS_WINDOW: bool = true;
        type Northbridge = cpu::AlderLake<{ cpu::FSP_REVISION_P }>;
        type Southbridge = pch::AlderLakePch<pch::PchP>;

        /// FSP-M runs in place from flash before manifest verification, as
        /// part of the boot root alongside the bootblock.
        fn train_memory(
            northbridge: &mut Self::Northbridge,
            southbridge: &mut Self::Southbridge,
            _cached: Option<&[u8]>,
            _capture: &mut [u8],
        ) -> Result<Option<usize>, ServiceError> {
            train_fsp_memory(AlderLakeP::FSP.memory_base, northbridge, southbridge)
        }

        fn init_silicon(
            northbridge: &mut Self::Northbridge,
            southbridge: &mut Self::Southbridge,
        ) -> Result<(), ServiceError> {
            init_fsp_silicon(northbridge, southbridge)
        }

        fn pci_enumerated(northbridge: &mut Self::Northbridge) -> Result<(), ServiceError> {
            late_fsp::<pch::PchP>("FSP-S after PCI enumeration", northbridge.pci_enumerated())
        }

        fn leave_firmware(northbridge: &mut Self::Northbridge) -> Result<(), ServiceError> {
            late_fsp::<pch::PchP>("FSP-S before payload", northbridge.leave_firmware())
        }
    }

    impl IntelEarlyPlatform for RaptorLakeSPchS {
        const CACHE_BIOS_WINDOW: bool = true;
        type Northbridge = cpu::AlderLake<{ cpu::FSP_REVISION_S }>;
        type Southbridge = pch::AlderLakePch<pch::PchS>;

        fn train_memory(
            northbridge: &mut Self::Northbridge,
            southbridge: &mut Self::Southbridge,
            _cached: Option<&[u8]>,
            _capture: &mut [u8],
        ) -> Result<Option<usize>, ServiceError> {
            train_fsp_memory(RaptorLakeS::FSP.memory_base, northbridge, southbridge)
        }

        fn init_silicon(
            northbridge: &mut Self::Northbridge,
            southbridge: &mut Self::Southbridge,
        ) -> Result<(), ServiceError> {
            init_fsp_silicon(northbridge, southbridge)
        }

        fn pci_enumerated(northbridge: &mut Self::Northbridge) -> Result<(), ServiceError> {
            late_fsp::<pch::PchS>("FSP-S after PCI enumeration", northbridge.pci_enumerated())
        }

        fn leave_firmware(northbridge: &mut Self::Northbridge) -> Result<(), ServiceError> {
            late_fsp::<pch::PchS>("FSP-S before payload", northbridge.leave_firmware())
        }
    }

    impl IntelRamstagePlatform for AlderLakePPchP {
        const RESUME_DISPLAY_INIT: bool = false;
        const RELOCATE_BEFORE_CPU_INIT: bool = true;
        const IOAPIC_VIRTUAL_WIRE: bool = true;
        type Cpu = AlderLakeCpuDriver;

        fn init_devices(
            northbridge: &mut Self::Northbridge,
            southbridge: &mut Self::Southbridge,
            pci: &fstart_pci::PciEcam,
        ) -> Result<(), ServiceError> {
            use crate::IntelNorthbridgeDriver;
            northbridge.post_dram_init()?;
            southbridge.initialize(pci)
        }

        fn cpu_driver(
            microcode: Option<&'static [u8]>,
            _northbridge: &Self::Northbridge,
            _southbridge: &Self::Southbridge,
        ) -> Self::Cpu {
            Self::Cpu::new(microcode)
        }
    }

    impl IntelRamstagePlatform for RaptorLakeSPchS {
        const RESUME_DISPLAY_INIT: bool = false;
        const RELOCATE_BEFORE_CPU_INIT: bool = true;
        const IOAPIC_VIRTUAL_WIRE: bool = true;
        type Cpu = AlderLakeCpuDriver;

        fn init_devices(
            northbridge: &mut Self::Northbridge,
            southbridge: &mut Self::Southbridge,
            pci: &fstart_pci::PciEcam,
        ) -> Result<(), ServiceError> {
            use crate::IntelNorthbridgeDriver;
            northbridge.post_dram_init()?;
            southbridge.initialize(pci)
        }

        fn cpu_driver(
            microcode: Option<&'static [u8]>,
            _northbridge: &Self::Northbridge,
            _southbridge: &Self::Southbridge,
        ) -> Self::Cpu {
            Self::Cpu::new(microcode)
        }
    }

    impl<V: Variant> IntelChipsetConfig for Config<V> {
        type Northbridge = V::Northbridge;
        type Southbridge = V::Southbridge;
        fn northbridge(&'static self) -> &'static cpu::Config {
            self.northbridge
        }
        fn southbridge(&'static self) -> &'static pch::Config {
            self.southbridge
        }
    }
}
