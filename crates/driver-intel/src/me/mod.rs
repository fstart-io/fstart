// SPDX-License-Identifier: MIT OR Apache-2.0

pub mod boot;
pub mod mbp;
pub mod mkhi;
pub mod status;

use crate::heci::{self, Budgets, MmioTransport};
use fstart_core::services::ServiceError;
use fstart_pci::ecam::EcamDevice;
use fstart_pci::{PCI_CMD_BUS_MASTER, PCI_CMD_IO, PCI_CMD_MEMORY, PCI_COMMAND};

pub const HECI1_DEV: u8 = 0x16;
pub const HECI1_FUNC: u8 = 0;

#[must_use]
pub fn heci1() -> EcamDevice {
    EcamDevice::new(0, HECI1_DEV, HECI1_FUNC)
}

/// # Safety
/// Caller must exclusively own `dev`'s assigned BAR0 MMIO window for the
/// lifetime of the returned transport.
pub unsafe fn bind_legacy_mmio(
    dev: EcamDevice,
    budgets: Budgets,
) -> Result<MmioTransport, ServiceError> {
    if !dev.is_present() {
        return Err(ServiceError::NoDevice);
    }
    let bar = dev.memory_bar(0x10).ok_or(ServiceError::NotInitialized)?;
    dev.or16(PCI_COMMAND, PCI_CMD_MEMORY | PCI_CMD_BUS_MASTER);
    // SAFETY: forwarded from caller; BAR0 was enabled above.
    Ok(unsafe { MmioTransport::at_16(bar as usize, budgets) }?)
}

pub fn disable_pci_decode(dev: EcamDevice) {
    if dev.is_present() {
        dev.and16(
            PCI_COMMAND,
            !(PCI_CMD_IO | PCI_CMD_MEMORY | PCI_CMD_BUS_MASTER),
        );
    }
}

impl From<heci::Error> for ServiceError {
    fn from(err: heci::Error) -> Self {
        match err {
            heci::Error::Timeout => Self::Timeout,
            heci::Error::InvalidBudget | heci::Error::InvalidInput => Self::InvalidParam,
            heci::Error::NotReady
            | heci::Error::ResetRequested
            | heci::Error::NeedsReset
            | heci::Error::Stale => Self::HardwareError,
            heci::Error::Geometry
            | heci::Error::Header
            | heci::Error::Address
            | heci::Error::Capacity { .. }
            | heci::Error::Incomplete => Self::IoError,
        }
    }
}
