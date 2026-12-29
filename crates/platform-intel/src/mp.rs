//! Start the application processors and install the SMM handler.

use crate::{IntelPlatform, IntelSouthbridgeDriver};
use fstart_arch::x86::{
    cpu::intel::smm::{IntelSmm, IntelSmmError, SmiControl, SmmCpu, SmramControl},
    mp::{CpuDriver, MpConfig, MpError, MpHandle, launch},
};
use fstart_core::services::ServiceError;
use fstart_driver_intel::southbridge::PicRoute;

/// When the processors move their SMBASE out of the default ASEG.
pub enum Relocation {
    /// Before the model setup.
    BeforeSetup,
    /// After the model setup.
    AfterSetup,
}

/// How a chipset starts its processors.
pub(crate) struct Start<'a> {
    pub max_cpus: u16,
    pub resume: bool,
    /// The handler to install; without one, SMM stays as it is.
    pub smm_image: Option<&'a [u8]>,
    pub relocation: Relocation,
}

impl Start<'_> {
    pub(crate) fn run<P: IntelPlatform, S: IntelSouthbridgeDriver + SmiControl>(
        self,
        northbridge: &impl SmramControl,
        southbridge: &S,
        cpu: &(impl CpuDriver + SmmCpu),
    ) -> Result<(), ServiceError> {
        let drivers: [&dyn CpuDriver; 1] = [cpu];
        // The CPU model reports the threads of every socket, or on one-socket ones
        // its enabled threads when CPUID cannot (coreboot model_2065x
        // get_cpu_count()); otherwise CPUID's package-local count is used, as
        // in model_1067x. Multi-socket platforms need system-wide discovery.
        let num_cpus = CpuDriver::logical_cpu_count(cpu).unwrap_or_else(|| {
            let (_, ebx, _, _) = fstart_arch::x86::cpuid(1);
            (((ebx >> 16) & 0xff) as u16).max(1)
        });
        let config = MpConfig {
            cpu_drivers: &drivers,
            num_cpus,
            max_cpus: self.max_cpus,
        };
        let smm = IntelSmm::new(P::NAME, northbridge, southbridge, cpu, self.resume);
        let mut relocated = None;
        let report = |e: IntelSmmError| {
            fstart_log::error!("{} SMM installation failed: {}", P::NAME, e.name());
            ServiceError::HardwareError
        };
        let mut relocate = |mp: &MpHandle| {
            relocated = match self
                .smm_image
                .map(|image| smm.relocate(mp, image))
                .transpose()
            {
                Ok(rel) => rel,
                Err(IntelSmmError::SmramOpenFailed)
                    if P::RETAINING_WARM_RESET && northbridge.smram_lock() =>
                {
                    fstart_log::info!(
                        "{} SMM: TSEG already closed/locked across CPU-only reset; keeping retained handler",
                        P::NAME
                    );
                    None
                }
                Err(e) => return Err(report(e)),
            };
            Ok(())
        };
        let lint0 = S::PIC == PicRoute::Lint0;
        let failed = |e: MpError| {
            fstart_log::error!("{} MP init failed: {}", P::NAME, e.name());
            ServiceError::HardwareError
        };
        let launched = launch(&config, lint0).map_err(failed)?;
        let mp = match self.relocation {
            Relocation::BeforeSetup => launched
                .set_up_after(&drivers, |mp| {
                    relocate(mp).map_err(|_| MpError::PlatformSetupFailed)
                })
                .map_err(failed)?,
            Relocation::AfterSetup => {
                let mp = launched.set_up(&drivers).map_err(failed)?;
                relocate(&mp)?;
                mp
            }
        };
        if let Some(handler) = relocated {
            handler.activate(&mp).map_err(report)?;
        }
        Ok(())
    }
}
