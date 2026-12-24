// SPDX-License-Identifier: MIT OR Apache-2.0
//! Skylake-SP with a Lewisburg PCH, on Intel's FSP. The bootblock brings up
//! memory; the ramstage's part (FSP-S, PCI roots, processors, tables) is not
//! there yet, so this is an [`IntelEarlyPlatform`](crate::IntelEarlyPlatform)
//! only.

use crate::{IntelPlatform, IntelPlatformConfig, facts::FspFacts};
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
    const MICROCODE_SIGNATURES: &'static [&'static str] = &["06-55-04"];
    const PAYLOADS: bool = false;
    const SMM: bool = false;
    /// The layout the FSP build is rebased to.
    const FSP: Option<FspFacts> = Some(FspFacts {
        image: "skylake-sp-fsp.fd",
        temp_ram_base: 0xffef_0000,
        memory_base: 0xffc0_0000,
        car: (CAR_BASE, CAR_SIZE),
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

    impl IntelEarlyPlatform for SkylakeSpLewisburg {
        type Northbridge = cpu::SkylakeSp;
        type Southbridge = lewisburg::Lewisburg;

        fn train_memory(
            northbridge: &mut Self::Northbridge,
            southbridge: &mut Self::Southbridge,
            _cached: Option<&[u8]>,
            _capture: &mut [u8],
        ) -> Result<Option<usize>, ServiceError> {
            const BASE: u32 = SkylakeSpLewisburg::FSP.unwrap().memory_base;
            match crate::xeon_sp::init_memory(northbridge, BASE)? {
                None => Ok(None),
                Some(reset) => southbridge.fsp_reset(reset),
            }
        }

        fn init_silicon(
            northbridge: &mut Self::Northbridge,
            southbridge: &mut Self::Southbridge,
        ) -> Result<(), ServiceError> {
            match crate::xeon_sp::init_silicon(northbridge)? {
                None => Ok(()),
                Some(reset) => southbridge.fsp_reset(reset),
            }
        }

        fn pci_enumerated(northbridge: &mut Self::Northbridge) -> Result<(), ServiceError> {
            crate::xeon_sp::pci_enumerated(northbridge)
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
