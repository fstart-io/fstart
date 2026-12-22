//! The PCI allocator of an Intel board, before it scans.
//!
//! The ramstage allocates from it and `fbuild check-acpi` compares the
//! tables with it, so both see the same free ranges.

use fstart_driver_intel::{IntelNorthbridgeDriver, IntelSouthbridgeDriver};
use fstart_pci::{PciEcam, PciEcamError, PciFixedBar};

/// The allocator of `north`'s root bridge, off the I/O that `south` decodes
/// itself or sends to LPC and off its `fixed` BARs. The root bridge is
/// described once: the allocator keeps the description, for the tables and
/// for the payload.
pub(crate) fn allocator(
    north: &impl IntelNorthbridgeDriver,
    south: &impl IntelSouthbridgeDriver,
    fixed: &[PciFixedBar],
) -> Result<PciEcam, PciEcamError> {
    let mut pci = (north.pci_root())
        .and_then(|root| PciEcam::new([root]))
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
