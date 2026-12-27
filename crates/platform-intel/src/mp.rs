//! Start the application processors and install the SMM handler.

use crate::IntelPlatform;
use fstart_arch::x86::{
    cpu::intel::smm::{IntelSmm, IntelSmmError, PendingSmi, SmiControl, SmmCpu, SmramControl},
    mp::{CpuDriver, MpConfig, MpError, MpHandle, mp_init, mp_init_with_setup},
};
use fstart_core::services::ServiceError;

/// When the processors move their SMBASE out of the default ASEG.
pub enum Relocation {
    /// Before the model setup.
    BeforeSetup,
    /// After the model setup.
    AfterSetup,
}

/// What delivers the output of the 8259 to the boot processor.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PicRoute {
    /// Its local APIC, at LINT0.
    Lint0,
    /// Pin 0 of the I/O APIC, which the southbridge set up; LINT0 is masked.
    IoApic,
}

/// How a chipset starts its processors.
pub(crate) struct Start<'a> {
    pub max_cpus: u16,
    pub resume: bool,
    /// The handler to install; without one, SMM stays as it is.
    pub smm_image: Option<&'a [u8]>,
    pub relocation: Relocation,
    pub pic: PicRoute,
}

/// Application processors started, with any relocated SMM handler still
/// waiting to be activated.
#[must_use]
pub(crate) struct Started<S> {
    mp: MpHandle,
    smm: Option<PendingSmi<S>>,
}

impl<S> Started<S> {
    pub(crate) fn activate<SB: SmiControl<EnableState = S>>(
        self,
        name: &str,
        southbridge: &SB,
    ) -> Result<(), ServiceError> {
        if let Some(handler) = self.smm {
            handler.activate(southbridge, &self.mp).map_err(|e| {
                fstart_log::error!("{} SMM installation failed: {}", name, e.name());
                ServiceError::HardwareError
            })?;
        }
        Ok(())
    }
}

impl Start<'_> {
    /// Start the APs and relocate SMM without enabling permanent SMIs yet.
    pub(crate) fn relocate<P: IntelPlatform, SB: SmiControl>(
        self,
        northbridge: &impl SmramControl,
        southbridge: &SB,
        cpu: &(impl CpuDriver + SmmCpu),
    ) -> Result<Started<SB::EnableState>, ServiceError> {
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
                Ok(rel) => rel.map(|handler| handler.detach()),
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
        let lint0 = self.pic == PicRoute::Lint0;
        let failed = |e: MpError| {
            fstart_log::error!("{} MP init failed: {}", P::NAME, e.name());
            ServiceError::HardwareError
        };
        let mp = match self.relocation {
            Relocation::BeforeSetup => mp_init_with_setup(&config, lint0, |mp| {
                relocate(mp).map_err(|_: ServiceError| MpError::PlatformSetupFailed)
            })
            .map_err(failed)?,
            Relocation::AfterSetup => {
                let mp = mp_init(&config, lint0).map_err(failed)?;
                relocate(&mp)?;
                mp
            }
        };
        Ok(Started { mp, smm: relocated })
    }

    pub(crate) fn run<P: IntelPlatform>(
        self,
        northbridge: &impl SmramControl,
        southbridge: &impl SmiControl,
        cpu: &(impl CpuDriver + SmmCpu),
    ) -> Result<(), ServiceError> {
        self.relocate::<P, _>(northbridge, southbridge, cpu)?
            .activate(P::NAME, southbridge)
    }
}
