//! Start the application processors, and set them up with the SMM handler.

extern crate alloc;

use crate::{IntelPlatform, IntelSouthbridgeDriver};
use alloc::vec::Vec;
use fstart_arch::x86::{
    cpu::intel::smm::{IntelSmm, IntelSmmError, SmiControl, SmmCpu, SmramControl},
    mp::{CpuDriver, Launched, MpConfig, MpError, MpHandle, launch},
};
use fstart_core::services::ServiceError;
use fstart_driver_intel::southbridge::PicRoute;

/// When the processors move their SMBASE out of the default ASEG.
pub(crate) enum Relocation {
    /// Before the model setup.
    BeforeSetup,
    /// After the model setup.
    AfterSetup,
}

/// The started processors, with the driver of their model and the handler that
/// [`Self::finish`] installs. They take scoped work before that.
pub struct Cpus<C> {
    launched: Launched,
    driver: C,
    /// Without one, SMM stays as it is.
    smm_image: Option<Vec<u8>>,
}

impl<C> AsRef<MpHandle> for Cpus<C> {
    fn as_ref(&self) -> &MpHandle {
        self.launched.as_ref()
    }
}

fn mp_failed<P: IntelPlatform>(error: MpError) -> ServiceError {
    fstart_log::error!("{} MP init failed: {}", P::NAME, error.name());
    ServiceError::HardwareError
}

impl<C: CpuDriver + SmmCpu> Cpus<C> {
    /// Start the processors of platform `P`, with LINT0 for how `southbridge`
    /// routes the 8259.
    pub(crate) fn start<P: IntelPlatform, S: IntelSouthbridgeDriver>(
        driver: C,
        _southbridge: &S,
        max_cpus: u16,
        smm_image: Option<Vec<u8>>,
    ) -> Result<Self, ServiceError> {
        // The CPU model reports the threads of every socket, or on one-socket ones
        // its enabled threads when CPUID cannot (coreboot model_2065x
        // get_cpu_count()); otherwise CPUID's package-local count is used, as
        // in model_1067x. Multi-socket platforms need system-wide discovery.
        let num_cpus = CpuDriver::logical_cpu_count(&driver).unwrap_or_else(|| {
            let (_, ebx, _, _) = fstart_arch::x86::cpuid(1);
            (((ebx >> 16) & 0xff) as u16).max(1)
        });
        let config = MpConfig {
            cpu_drivers: &[&driver],
            num_cpus,
            max_cpus,
        };
        let launched = launch(&config, S::PIC == PicRoute::Lint0).map_err(mp_failed::<P>)?;
        Ok(Self {
            launched,
            driver,
            smm_image,
        })
    }

    /// Set up the CPU model and install the handler. On a `resume` the OS keeps
    /// its SMI sources.
    pub(crate) fn finish<P: IntelPlatform>(
        self,
        relocation: Relocation,
        resume: bool,
        northbridge: &impl SmramControl,
        southbridge: &impl SmiControl,
    ) -> Result<MpHandle, ServiceError> {
        let Self {
            launched,
            driver,
            smm_image,
        } = self;
        let drivers: [&dyn CpuDriver; 1] = [&driver];
        let smm = IntelSmm::new(P::NAME, northbridge, southbridge, &driver, resume);
        let mut relocated = None;
        let report = |e: IntelSmmError| {
            fstart_log::error!("{} SMM installation failed: {}", P::NAME, e.name());
            ServiceError::HardwareError
        };
        let mut relocate = |mp: &MpHandle| {
            relocated = match smm_image
                .as_deref()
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
        let mp = match relocation {
            Relocation::BeforeSetup => launched
                .set_up_after(&drivers, |mp| {
                    relocate(mp).map_err(|_| MpError::PlatformSetupFailed)
                })
                .map_err(mp_failed::<P>)?,
            Relocation::AfterSetup => {
                let mp = launched.set_up(&drivers).map_err(mp_failed::<P>)?;
                relocate(&mp)?;
                mp
            }
        };
        if let Some(handler) = relocated {
            handler.activate(&mp).map_err(report)?;
        }
        Ok(mp)
    }
}
