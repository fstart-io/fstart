// SPDX-License-Identifier: MIT OR Apache-2.0

use super::status::{GMES, H_GS, HFS, PCI_ME_GMES, PCI_ME_HFS, PCI_ME_UMA, UMA};
use crate::restart::Restart;
use fstart_core::services::ServiceError;
use fstart_pci::ecam::EcamDevice;
use tock_registers::LocalRegisterCopy;

pub const LEGACY_POLL_US: u32 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BiosPath {
    Normal,
    S3Wake,
    Error,
    Recovery,
    Disable,
    FirmwareUpdate,
}

impl BiosPath {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::S3Wake => "S3 Wake",
            Self::Error => "Error",
            Self::Recovery => "Recovery",
            Self::Disable => "Disable",
            Self::FirmwareUpdate => "Firmware Update",
        }
    }

    #[must_use]
    pub fn from_hfs(hfs_raw: u32, check_update: bool) -> Self {
        let hfs = LocalRegisterCopy::<u32, HFS::Register>::new(hfs_raw);
        let mut path = match hfs.read_as_enum(HFS::WORKING_STATE) {
            Some(HFS::WORKING_STATE::Value::Normal) => Self::Normal,
            Some(HFS::WORKING_STATE::Value::Recovery) => Self::Recovery,
            _ => Self::Disable,
        };
        if !hfs.matches_all(HFS::OPERATION_MODE::Normal) {
            path = Self::Disable;
        }
        if check_update && hfs.is_set(HFS::UPDATE_IN_PROGRESS) {
            path = Self::FirmwareUpdate;
        }
        if hfs.read(HFS::ERROR_CODE) != 0 || hfs.is_set(HFS::FPT_BAD) {
            path = Self::Error;
        }
        path
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DidAction {
    Continue,
    Reset,
    PowerCycle,
    GlobalReset,
    Sleep,
}

impl DidAction {
    #[must_use]
    pub fn from_hfs(hfs_raw: u32) -> Self {
        let hfs = LocalRegisterCopy::<u32, HFS::Register>::new(hfs_raw);
        match hfs.read_as_enum(HFS::ACK_DATA) {
            Some(HFS::ACK_DATA::Value::Reset) => Self::Reset,
            Some(HFS::ACK_DATA::Value::PowerCycle) => Self::PowerCycle,
            Some(HFS::ACK_DATA::Value::GlobalReset) => Self::GlobalReset,
            Some(
                HFS::ACK_DATA::Value::S3 | HFS::ACK_DATA::Value::S4 | HFS::ACK_DATA::Value::S5,
            ) => Self::Sleep,
            _ => Self::Continue,
        }
    }

    /// Go on, or prepare the reset the ME asked for.
    pub fn perform(self, set_global_reset: impl FnOnce(bool)) -> Result<(), Restart> {
        let (global, restart) = match self {
            Self::Continue | Self::Sleep => return Ok(()),
            Self::Reset => (false, Restart::system()),
            Self::PowerCycle => (false, Restart::power_cycle()),
            Self::GlobalReset => (true, Restart::power_cycle()),
        };
        set_global_reset(global);
        Err(restart)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuReplacement {
    pub replaced: bool,
    pub warm_reset_for_df: bool,
}

impl CpuReplacement {
    #[must_use]
    pub fn from_gmes(raw: u32) -> Option<Self> {
        let gmes = LocalRegisterCopy::<u32, GMES::Register>::new(raw);
        if !gmes.is_set(GMES::CPU_REPLACED_VALID) {
            return None;
        }
        Some(Self {
            replaced: gmes.is_set(GMES::CPU_REPLACED),
            warm_reset_for_df: gmes.is_set(GMES::WARM_RESET_REQUEST),
        })
    }
}

pub fn wait_uma_ready(me: EcamDevice, timeout_us: u32) -> Result<(), ServiceError> {
    if !me.is_present() {
        return Err(ServiceError::NoDevice);
    }
    let valid = fstart_arch::wait_us(timeout_us, || {
        LocalRegisterCopy::<u32, UMA::Register>::new(me.read32(PCI_ME_UMA)).is_set(UMA::VALID)
    });
    if !valid {
        return Err(ServiceError::Timeout);
    }
    if LocalRegisterCopy::<u32, HFS::Register>::new(me.read32(PCI_ME_HFS)).is_set(HFS::FPT_BAD) {
        return Err(ServiceError::HardwareError);
    }
    Ok(())
}

#[must_use]
pub fn uma_size_mib(me: EcamDevice) -> u32 {
    if !me.is_present() {
        return 0;
    }
    let uma = LocalRegisterCopy::<u32, UMA::Register>::new(me.read32(PCI_ME_UMA));
    if uma.is_set(UMA::VALID) {
        uma.read(UMA::SIZE)
    } else {
        0
    }
}

#[must_use]
pub fn poll_cpu_replacement(me: EcamDevice, timeout_us: u32) -> Option<CpuReplacement> {
    if !me.is_present() {
        return None;
    }
    let mut result = None;
    let _ = fstart_arch::wait_us(timeout_us, || {
        result = CpuReplacement::from_gmes(me.read32(PCI_ME_GMES));
        result.is_some()
    });
    result
}

#[must_use]
pub fn encode_pci_did(status: u32, uma_base_mib: u16) -> u32 {
    (H_GS::INIT_DONE.val(1)
        + H_GS::STATUS.val(status)
        + H_GS::UMA_BASE.val(u32::from(uma_base_mib)))
    .value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pci_did_encoding_and_ack_decoding() {
        assert_eq!(encode_pci_did(0, 0x0fee), 0x1000_0fee);
        assert_eq!(encode_pci_did(1, 0), 0x1100_0000);
        assert_eq!(encode_pci_did(3, 0x1234), 0x1300_1234);
        assert_eq!(
            DidAction::from_hfs((HFS::BIOS_MSG_ACK::DramAck + HFS::ACK_DATA::Continue).value),
            DidAction::Continue
        );
        assert_eq!(
            DidAction::from_hfs(HFS::ACK_DATA::Reset.value),
            DidAction::Reset
        );
        assert_eq!(
            DidAction::from_hfs(HFS::ACK_DATA::PowerCycle.value),
            DidAction::PowerCycle
        );
        assert_eq!(
            DidAction::from_hfs(HFS::ACK_DATA::GlobalReset.value),
            DidAction::GlobalReset
        );
        assert_eq!(
            DidAction::from_hfs(HFS::ACK_DATA::S3.value),
            DidAction::Sleep
        );
    }

    #[test]
    fn cpu_replacement_decodes_valid_and_dynamic_fusing() {
        assert_eq!(CpuReplacement::from_gmes(0), None);
        assert_eq!(
            CpuReplacement::from_gmes(
                (GMES::CPU_REPLACED_VALID::SET + GMES::CPU_REPLACED::SET).value
            ),
            Some(CpuReplacement {
                replaced: true,
                warm_reset_for_df: false
            })
        );
        assert_eq!(
            CpuReplacement::from_gmes(
                (GMES::CPU_REPLACED_VALID::SET + GMES::WARM_RESET_REQUEST::SET).value
            ),
            Some(CpuReplacement {
                replaced: false,
                warm_reset_for_df: true
            })
        );
    }
}
