// SPDX-License-Identifier: MIT OR Apache-2.0
//! Skylake-SP with a Lewisburg PCH, on Intel's FSP. The bootblock brings up
//! memory; the ramstage's part (FSP-S, PCI roots, processors, tables) is not
//! there yet, so this is an [`IntelEarlyPlatform`](crate::IntelEarlyPlatform)
//! only.

use crate::{IntelPlatform, IntelPlatformConfig, facts::FspFacts};
use fstart_driver_intel::{lewisburg, skylake_sp as cpu};

#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub northbridge: &'static cpu::Config,
    pub southbridge: &'static lewisburg::Config,
    /// Hardware threads in all sockets.
    pub max_cpus: u16,
}

pub struct SkylakeSpLewisburg;

const BOOTBLOCK_CAR: u32 = cpu::CAR_BASE + cpu::FSP_M_CAR_SIZE;

impl IntelPlatform for SkylakeSpLewisburg {
    type Config = Config;
    const NAME: &'static str = "skylake-sp/lewisburg";
    const CAR_BASE: u64 = BOOTBLOCK_CAR as u64;
    const CAR_SIZE: u64 = (cpu::CAR_SIZE - cpu::FSP_M_CAR_SIZE - cpu::FSP_T_CAR_SIZE) as u64;
    const BOOTBLOCK_STACK: u64 = 0x1_0000;
    const FIT: bool = true;
    const STAGE_WINDOWS: crate::facts::StageWindows = crate::facts::StageWindows::ABOVE_128M;
    const MICROCODE_SIGNATURES: &'static [&'static str] = &["06-55-04"];
    const PAYLOADS: bool = false;
    const SMM: bool = false;
    /// The layout the FSP build is rebased to.
    const FSP: Option<FspFacts> = Some(FspFacts {
        image: "skylake-sp-fsp.fd",
        temp_ram_base: 0xffef_0000,
        memory_base: 0xffc0_0000,
        car: (cpu::CAR_BASE, cpu::CAR_SIZE),
    });
}

impl IntelPlatformConfig for Config {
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
    use fstart_fsp::{Component, Error as FspError, api::CallError};

    impl IntelEarlyPlatform for SkylakeSpLewisburg {
        type Northbridge = cpu::SkylakeSp;
        type Southbridge = lewisburg::Lewisburg;

        /// FSP-M runs from flash before anything could check it against the
        /// manifest: it is part of the boot root, like the bootblock.
        fn train_memory(
            northbridge: &mut Self::Northbridge,
            southbridge: &mut Self::Southbridge,
            _cached: Option<&[u8]>,
            _capture: &mut [u8],
        ) -> Result<Option<usize>, ServiceError> {
            const BASE: u32 = SkylakeSpLewisburg::FSP.unwrap().memory_base;
            // SAFETY: flash that is always mapped, up to the end of 4 GiB.
            let flash = unsafe {
                core::slice::from_raw_parts(
                    core::ptr::with_exposed_provenance::<u8>(BASE as usize),
                    BASE.wrapping_neg() as usize,
                )
            };
            let fsp_m = Component::parse(flash).map_err(|_| {
                fstart_log::error!("no FSP-M at {:#x}", BASE);
                ServiceError::NotSupported
            })?;
            // SAFETY: the bootblock's one memory init, on the BSP, whose data and
            // stack are linked above FSP-M's part of cache-as-RAM.
            match unsafe { northbridge.init_memory(fsp_m) } {
                Ok(()) => Ok(None),
                Err(cpu::Error::Call(CallError::Fsp(FspError::ResetRequired(reset)))) => {
                    fstart_log::info!("FSP-M asks for a reset");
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
                Err(_) => {
                    fstart_log::error!("FSP-M: no usable result");
                    Err(ServiceError::HardwareError)
                }
            }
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
