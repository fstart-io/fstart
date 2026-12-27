//! The PCI allocator of an Intel board, before it scans.
//!
//! The ramstage allocates from it and `fbuild check-acpi` compares the
//! tables with it, so both see the same free ranges.

#[cfg(feature = "bundle")]
extern crate alloc;

use fstart_driver_intel::{IntelNorthbridgeDriver, IntelSouthbridgeDriver};
use fstart_pci::{PciEcam, PciEcamError, PciFixedBar};
#[cfg(feature = "bundle")]
use {
    crate::facts::{PciHotplugPort, PciSubsystemId},
    alloc::boxed::Box,
    fstart_core::services::ServiceError,
    fstart_pci::ecam::EcamDevice,
};

/// The allocator of `north`'s root bridges, off the I/O that `south` decodes
/// itself or sends to LPC and off its `fixed` BARs. A root bridge is
/// described once: the allocator keeps the description, for the tables and
/// for the payload.
pub(crate) fn allocator(
    north: &impl IntelNorthbridgeDriver,
    south: &impl IntelSouthbridgeDriver,
    fixed: &[PciFixedBar],
) -> Result<PciEcam, PciEcamError> {
    let mut pci = (north.pci_roots())
        .and_then(PciEcam::new)
        .inspect_err(|error| fstart_log::error!("pci: root setup failed: {:?}", error))?;
    pci.add_fixed_bars(fixed).inspect_err(|error| {
        fstart_log::error!("pci: fixed BAR reservation failed: {:?}", error);
    })?;
    let blocks = south.io_blocks().map(|block| (block.base, block.size));
    let windows = south.lpc_windows().iter().map(|w| (w.base, w.size));
    for (base, size) in blocks.into_iter().chain(windows) {
        pci.reserve_io_range(base.into(), size.into())
            .inspect_err(|error| {
                fstart_log::error!("pci: southbridge I/O reservation failed: {:?}", error);
            })?;
    }
    Ok(pci)
}

/// Enumerate PCI and assign its resources around what the chips decode
/// themselves.
#[cfg(feature = "bundle")]
pub(crate) fn scan(
    north: &impl IntelNorthbridgeDriver,
    south: &impl IntelSouthbridgeDriver,
    hotplug: &[PciHotplugPort],
) -> Result<Box<PciEcam>, ServiceError> {
    let mut pci = allocator(north, south, &south.fixed_pci_bars())
        .map(Box::new)
        .map_err(|_| ServiceError::HardwareError)?;
    pci.exclude_functions(south.excluded_pci_functions().as_slice())
        .inspect_err(|error| {
            fstart_log::error!("pci: unmanaged-function exclusion failed: {:?}", error)
        })
        .map_err(|_| ServiceError::HardwareError)?;
    pci.add_hotplug_ports(hotplug)
        .inspect_err(|error| {
            fstart_log::error!("pci: hotplug port configuration failed: {:?}", error)
        })
        .map_err(|_| ServiceError::HardwareError)?;
    // The EHCI debug console's BAR is the allocator's like any other.
    crate::debug_console::around_pci_allocation(|| {
        pci.enumerate_and_allocate(Some(&fstart_arch::x86::Udelay))
    })
    .inspect_err(|error| fstart_log::error!("pci: EHCI debug console busy: {:?}", error))?
    .inspect_err(|error| {
        fstart_log::error!("pci: enumeration/allocation failed: {:?}", error);
    })
    .map_err(|_| ServiceError::HardwareError)?;
    Ok(pci)
}

/// Give the board's bus-0 functions their subsystem IDs with `set`. coreboot
/// does this while enabling resources, before device init: the registers are
/// commonly write-once.
#[cfg(feature = "bundle")]
pub(crate) fn set_subsystem_ids(ids: &[PciSubsystemId], set: impl Fn(EcamDevice, u32) -> bool) {
    for entry in ids {
        let device = EcamDevice::new(0, entry.device, entry.function);
        if device.is_present() && !set(device, entry.id) {
            fstart_log::error!(
                "pci: 00:{:02x}.{} has no subsystem ID register",
                entry.device,
                entry.function
            );
        }
    }
}
