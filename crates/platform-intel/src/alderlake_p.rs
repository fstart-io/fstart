// SPDX-License-Identifier: MIT OR Apache-2.0
//! Alder Lake-P / Raptor Lake-P / Raptor Lake-S on native enhanced NEM CAR
//! with Intel's 32-bit FSP-M. Silicon init (FSP-S, PCI roots, MP, ACPI) is
//! not wired yet, so these are [`IntelEarlyPlatform`](crate::IntelEarlyPlatform)
//! pairings only.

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
    type Southbridge = pch::AlderLakePch<{ pch::PCR_BASE_P }>;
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
    type Southbridge = pch::AlderLakePch<{ pch::PCR_BASE_S }>;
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
    const PAYLOADS: bool = false;
    const SMM: bool = false;
    const FSP: Option<FspFacts> = Some(V::FSP);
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
    use crate::{IntelChipsetConfig, IntelEarlyPlatform};
    use fstart_core::services::ServiceError;
    use fstart_driver_intel::IntelSouthbridgeDriver;
    use fstart_fsp::{Component, Error as FspError, api::CallError};
    use spin::mutex::{SpinMutex, SpinMutexGuard};

    #[repr(C, align(16))]
    struct FspHeap([u8; cpu::FSP_M_HEAP_SIZE]);

    static FSP_M_HEAP: SpinMutex<FspHeap> = SpinMutex::new(FspHeap([0; cpu::FSP_M_HEAP_SIZE]));

    fn train_fsp_memory<const FSP_REVISION: u32, const PCR_BASE: u32>(
        base: u32,
        northbridge: &mut cpu::AlderLake<FSP_REVISION>,
        southbridge: &mut pch::AlderLakePch<PCR_BASE>,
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
        match unsafe { northbridge.init_memory(fsp_m, smbus, heap) } {
            Ok(()) => Ok(None),
            Err(cpu::Error::Call(CallError::Fsp(FspError::ResetRequired(reset)))) => {
                southbridge.fsp_reset(reset)
            }
            Err(cpu::Error::Call(CallError::Fsp(FspError::Status(status)))) => {
                fstart_log::error!("FSP-M failed: {:#x}", status);
                Err(ServiceError::HardwareError)
            }
            Err(cpu::Error::WrongFsp) => {
                fstart_log::error!("FSP-M is not the build this firmware was made for");
                Err(ServiceError::NotSupported)
            }
            Err(cpu::Error::Spd(_)) => {
                fstart_log::error!("FSP-M: SPD5118 read failed");
                Err(ServiceError::HardwareError)
            }
            Err(cpu::Error::NoMemoryMap) => {
                fstart_log::error!("FSP-M: invalid memory map HOBs");
                Err(ServiceError::HardwareError)
            }
            Err(_) => {
                fstart_log::error!("FSP-M: no usable result");
                Err(ServiceError::HardwareError)
            }
        }
    }

    impl IntelEarlyPlatform for AlderLakePPchP {
        const CACHE_BIOS_WINDOW: bool = true;
        type Northbridge = cpu::AlderLake<{ cpu::FSP_REVISION_P }>;
        type Southbridge = pch::AlderLakePch<{ pch::PCR_BASE_P }>;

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
    }

    impl IntelEarlyPlatform for RaptorLakeSPchS {
        const CACHE_BIOS_WINDOW: bool = true;
        type Northbridge = cpu::AlderLake<{ cpu::FSP_REVISION_S }>;
        type Southbridge = pch::AlderLakePch<{ pch::PCR_BASE_S }>;

        fn train_memory(
            northbridge: &mut Self::Northbridge,
            southbridge: &mut Self::Southbridge,
            _cached: Option<&[u8]>,
            _capture: &mut [u8],
        ) -> Result<Option<usize>, ServiceError> {
            train_fsp_memory(RaptorLakeS::FSP.memory_base, northbridge, southbridge)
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
