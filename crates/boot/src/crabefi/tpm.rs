//! Hand off fstart's TPM and event log to CrabEFI.

use crabefi::{
    PlatformEventLog, Tpm2Device, Tpm2DeviceConfig, TpmDigest, TpmError, TpmEventLogConfig,
    TpmLogFormat, TpmPcrBanks,
};
use fstart_driver_tpm::{Error, Transport, tpm20};
use fstart_tcg::Family;
use spin::mutex::{SpinMutex, SpinMutexGuard};

struct Tpm2 {
    transport: &'static mut (dyn Transport + Send),
    banks: TpmPcrBanks,
}

impl Tpm2Device for Tpm2 {
    fn active_pcr_banks(&self) -> TpmPcrBanks {
        self.banks
    }

    fn pcr_extend(&mut self, pcr_index: u32, digests: &[TpmDigest<'_>]) -> Result<(), TpmError> {
        let mut list: [(u16, &[u8]); 5] = [(0, &[]); 5];
        let count = digests.len().min(list.len());
        for (slot, digest) in list.iter_mut().zip(digests) {
            *slot = (digest.algorithm, digest.digest);
        }
        tpm20::pcr_extend(self.transport, pcr_index, &list[..count])
            .map_err(|_| TpmError::DeviceError)
    }

    fn submit_command(&mut self, command: &[u8], response: &mut [u8]) -> Result<usize, TpmError> {
        self.transport
            .transmit(command, response)
            .map_err(|error| match error {
                Error::Response => TpmError::BufferTooSmall,
                _ => TpmError::DeviceError,
            })
    }
}

static TPM2: SpinMutex<Option<Tpm2>> = SpinMutex::new(None);

pub(super) fn event_log_config() -> Option<TpmEventLogConfig<'static>> {
    let tpm = fstart_tcg::take_for_payload()?;
    let banks = TpmPcrBanks::new(tpm.banks());
    let log_area = Some(PlatformEventLog {
        area: tpm.log_area,
        used: tpm.log_used,
    });
    Some(match tpm.family {
        Family::Tpm20 => {
            let device = TPM2.try_lock().map(SpinMutexGuard::leak)?.insert(Tpm2 {
                transport: tpm.transport,
                banks,
            });
            TpmEventLogConfig {
                existing_log: None,
                log_area,
                format: TpmLogFormat::CryptoAgile,
                tpm2_device: Tpm2DeviceConfig::Driver(device),
                tpm1_tis_base: None,
            }
        }
        Family::Tpm12 => TpmEventLogConfig {
            existing_log: None,
            log_area,
            format: TpmLogFormat::Sha1Only,
            tpm2_device: Tpm2DeviceConfig::None,
            tpm1_tis_base: Some(fstart_driver_tpm::tis::BASE as u64),
        },
    })
}
