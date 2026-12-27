// SPDX-License-Identifier: MIT OR Apache-2.0
//! Skylake-SP with a Lewisburg PCH, on Intel's FSP: FSP-T and FSP-M bring up
//! memory in the bootblock, FSP-S the silicon in the ramstage.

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
    use crate::{
        IntelChipsetConfig, IntelStages, fsp,
        pair::{Pair, PairPlatform},
    };
    use fstart_arch::x86::cpu::intel::skylake_sp::SkylakeSpCpuDriver;
    use fstart_core::services::ServiceError;
    use fstart_driver_intel::{steps::NorthbridgeSteps, xeon_sp::Access};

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
        type Chipset = Pair<Self>;
    }

    impl PairPlatform for SkylakeSpLewisburg {
        const PIC: crate::mp::PicRoute = crate::mp::PicRoute::IoApic;
        type Northbridge = cpu::SkylakeSp;
        type Southbridge = lewisburg::Lewisburg;
        type Cpu = SkylakeSpCpuDriver;

        unsafe fn train_memory(
            northbridge: &mut Self::Northbridge,
            southbridge: &mut Self::Southbridge,
            _cached: Option<&[u8]>,
            _capture: &mut [u8],
        ) -> Result<Option<usize>, ServiceError> {
            const BASE: u32 = SkylakeSpLewisburg::FSP.unwrap().memory_base;
            // SAFETY: the PCH decodes the last 16 MiB below 4 GiB to the flash.
            let fsp_m = unsafe { fsp::memory_component(BASE) }?;
            // SAFETY: the caller's contract. The bootblock's data and stack are
            // linked above FSP-M's part of cache-as-RAM.
            let trained = unsafe { northbridge.init_memory(fsp_m) };
            fsp::finish("FSP-M", trained, |reset| southbridge.fsp_reset(reset))?;
            Ok(None)
        }

        unsafe fn init_silicon(
            northbridge: &mut Self::Northbridge,
            southbridge: &mut Self::Southbridge,
        ) -> Result<(), ServiceError> {
            let fsp_s = fsp::silicon_component()?;
            // SAFETY: the caller's contract. The flash stays mapped.
            let initialized = unsafe { northbridge.init_silicon(fsp_s) };
            fsp::finish("FSP-S", initialized, |reset| southbridge.fsp_reset(reset))?;
            southbridge.hide_unused()
        }

        fn pci_enumerated(
            northbridge: &mut Self::Northbridge,
            southbridge: &mut Self::Southbridge,
        ) -> Result<(), ServiceError> {
            fsp::finish(
                "FSP-S after PCI enumeration",
                northbridge.pci_enumerated(),
                |reset| southbridge.fsp_reset(reset),
            )
        }

        unsafe fn leave_firmware(
            northbridge: &mut Self::Northbridge,
            southbridge: &mut Self::Southbridge,
        ) -> Result<(), ServiceError> {
            // SAFETY: the caller's contract; `init_devices` has `post_dram_init`.
            let left = unsafe { northbridge.leave_firmware(PAYLOAD_ACCESS) };
            fsp::finish("FSP-S before the payload", left, |reset| {
                southbridge.fsp_reset(reset)
            })
        }

        fn init_devices(
            northbridge: &mut Self::Northbridge,
            southbridge: &mut Self::Southbridge,
            pci: &fstart_pci::PciEcam,
        ) -> Result<(), ServiceError> {
            northbridge.post_dram_init()?;
            southbridge.initialize(pci, northbridge.uboxes()?, |slot, pin| {
                northbridge.bus0_gsi(slot, pin)
            })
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
