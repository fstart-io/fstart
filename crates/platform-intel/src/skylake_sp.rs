// SPDX-License-Identifier: MIT OR Apache-2.0
//! Skylake-SP with a Lewisburg PCH, on Intel's FSP: FSP-T and FSP-M bring up
//! memory in the bootblock, FSP-S the silicon in the ramstage.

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
    const MICROCODE_SIGNATURES: &'static [&'static str] = &["06-55-04"];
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
    use super::*;
    use crate::{IntelChipsetConfig, IntelEarlyPlatform, IntelRamstagePlatform};
    use fstart_arch::x86::cpu::intel::skylake_sp::SkylakeSpCpuDriver;
    use fstart_core::services::ServiceError;
    use fstart_driver_intel::IntelNorthbridgeDriver;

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

        fn leave_firmware(northbridge: &mut Self::Northbridge) -> Result<(), ServiceError> {
            crate::xeon_sp::leave_firmware(northbridge)
        }
    }

    impl IntelRamstagePlatform for SkylakeSpLewisburg {
        const RESUME_DISPLAY_INIT: bool = false;
        const IOAPIC_VIRTUAL_WIRE: bool = true;
        type Cpu = SkylakeSpCpuDriver;

        fn init_devices(
            northbridge: &mut Self::Northbridge,
            southbridge: &mut Self::Southbridge,
            pci: &fstart_pci::PciEcam,
        ) -> Result<(), ServiceError> {
            use fstart_arch::x86::cpu::intel::smm::SmiControl;
            northbridge.post_dram_init()?;
            southbridge.initialize(pci)?;
            // Without an SMM handler nothing can switch the mode for the OS.
            if !Self::SMM {
                southbridge.set_acpi_mode(true);
            }
            Ok(())
        }

        fn cpu_driver(
            microcode: Option<&'static [u8]>,
            northbridge: &Self::Northbridge,
            _southbridge: &Self::Southbridge,
        ) -> Self::Cpu {
            Self::Cpu::new(microcode, northbridge.sockets())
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
