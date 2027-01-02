// SPDX-License-Identifier: MIT OR Apache-2.0

use crate::{
    IntelPlatform, IntelPlatformConfig,
    facts::{FspFacts, FspSource, TempRamFacts},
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
        image: FspSource::Supplied("skylake-sp-fsp.fd"),
        temp_ram: Some(TempRamFacts {
            base: 0xffef_0000,
            build: cpu::FSP_BUILD,
            car: (CAR_BASE, CAR_SIZE),
        }),
        fixed_base: 0xff90_0000,
        memory_base: 0xffc0_0000,
        memory_build: cpu::FSP_BUILD,
        silicon_build: cpu::FSP_BUILD,
    });
}

impl IntelPlatformConfig for Config {
    type Southbridge = lewisburg::Lewisburg;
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
        IntelChipsetConfig, IntelStages,
        fsp::{Fsp, FspPlatform},
        mp::{Cpus, Relocation},
    };
    use alloc::vec::Vec;
    use fstart_arch::x86::{cpu::intel::skylake_sp::SkylakeSpCpuDriver, mp::MpHandle};
    use fstart_core::services::ServiceError;
    use fstart_driver_intel::restart::Stop;
    use fstart_driver_intel::xeon_sp::{self, Access};
    use fstart_fsp::{Component, api::Silicon};
    use fstart_pci::PciEcam;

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
        type Chipset = Fsp<Self>;
        const CACHE_BIOS_WINDOW: bool = false;

        const TRAINING_BUFFERS: Option<crate::memory_cache::TakeTrainingBuffers> = None;
    }

    impl FspPlatform for SkylakeSpLewisburg {
        type Processor = cpu::SkylakeSp;
        type Pch = lewisburg::Lewisburg;
        type Cpus = Cpus<SkylakeSpCpuDriver>;

        fn early_init(chipset: &mut Fsp<Self>) -> Result<(), ServiceError> {
            chipset.pch.prepare_fsp()
        }

        unsafe fn train_memory(
            chipset: &mut Fsp<Self>,
            fsp_m: Component<'static>,
        ) -> Result<(), xeon_sp::Error> {
            // SAFETY: the caller runs once on the BSP, with the bootblock's
            // data and stack linked above FSP-M's part of cache-as-RAM.
            unsafe { chipset.processor.init_memory(fsp_m) }
        }

        /// FSP-S needs the boot processor to itself.
        unsafe fn start_cpus(
            chipset: &mut Fsp<Self>,
            smm_image: Option<Vec<u8>>,
        ) -> Result<(Self::Cpus, Silicon), Stop> {
            chipset.pch.disable_unused_audio()?;
            // SAFETY: the one call, before the other processors start.
            let silicon = unsafe { chipset.init_silicon()? };
            chipset.pch.hide_unused()?;
            let driver = SkylakeSpCpuDriver::new(
                fstart_stage::microcode_blob(),
                chipset.processor.sockets(),
            );
            let cpus =
                Cpus::start::<Self, _>(driver, &chipset.pch, chipset.config.max_cpus, smm_image)?;
            Ok((cpus, silicon))
        }

        fn init_devices(chipset: &mut Fsp<Self>, pci: &PciEcam) -> Result<(), ServiceError> {
            let Fsp { processor, pch, .. } = chipset;
            processor.prepare_sockets()?;
            pch.initialize(pci, processor.uboxes()?, |slot, pin| {
                processor.bus0_gsi(slot, pin)
            })
        }

        fn finish_cpus(
            chipset: &mut Fsp<Self>,
            cpus: Self::Cpus,
        ) -> Result<MpHandle, ServiceError> {
            let mp = cpus.finish::<Self>(
                Relocation::AfterSetup,
                false,
                &chipset.processor,
                &chipset.pch,
            )?;
            chipset.processor.complete_sockets()?;
            Ok(mp)
        }

        unsafe fn lock(processor: &mut cpu::SkylakeSp) -> Result<(), xeon_sp::Error> {
            // SAFETY: the caller's contract; `init_devices` ran `prepare_sockets`.
            unsafe { processor.lock(PAYLOAD_ACCESS) }
        }
    }

    impl IntelChipsetConfig for Config {
        type Northbridge = cpu::SkylakeSp;
        fn northbridge(&'static self) -> &'static cpu::Config {
            self.northbridge
        }

        fn southbridge(&'static self) -> &'static lewisburg::Config {
            self.southbridge
        }
    }
}
