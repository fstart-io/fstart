//! ICH-specific PCI setup. The BAR and the codecs use the standard HD Audio
//! interface of `fstart-driver-hda`, re-exported here for the boards.
pub use fstart_driver_hda::*;

use fstart_core::mmio::MmioWindow;

/// The start of an HD Audio function's BAR0, as much of it as
/// [`HdaController`] uses, from the address PCI enumeration assigned. `None`
/// for an address that is null or outside the address space.
///
/// # Safety
///
/// `bar0` is BAR0 of an HD Audio function, mapped and with memory decode
/// enabled for as long as the returned window is used.
pub(crate) unsafe fn bar0_window(bar0: u64) -> Option<MmioWindow> {
    // `MmioWindow::new` panics on a null base and on a window that runs past
    // the address space. Refuse both.
    let base = usize::try_from(bar0).ok().filter(|base| *base != 0)?;
    base.checked_add(HdaController::WINDOW_SIZE as usize - 1)?;
    // SAFETY: the caller's contract.
    Some(unsafe { MmioWindow::new(base, HdaController::WINDOW_SIZE) })
}

/// Common ICH7/ICH8 ESD/link/virtual-channel programming, before codec reset.
/// Clock detection and generation-specific R/WO writes stay in the chipset.
pub(crate) fn setup_ich_link(device: fstart_pci::ecam::EcamDevice) {
    const ESD: u16 = 0x134;
    const LINK1_DESCRIPTION: u16 = 0x140;
    const LINK_TYPE_MASK: u32 = 0xff << 16;
    const AZALIA_LINK: u32 = 2 << 16;
    const VC0_RESOURCE_CONTROL: u16 = 0x114;
    const VC1_TRAFFIC_CLASS: u16 = 0x44;
    const VC1_RESOURCE_CONTROL: u16 = 0x120;
    const VC_ENABLE: u32 = 1 << 31;
    const VC_ID_1: u32 = 1 << 24;
    const TC7_MAPPING: u32 = 1 << 7;
    device.modify32(ESD, !LINK_TYPE_MASK, AZALIA_LINK);
    device.modify32(LINK1_DESCRIPTION, !LINK_TYPE_MASK, AZALIA_LINK);
    device.modify32(VC0_RESOURCE_CONTROL, !0xff, 1);
    device.or8(VC1_TRAFFIC_CLASS, 7);
    device.or32(VC1_RESOURCE_CONTROL, VC_ENABLE | VC_ID_1 | TC7_MAPPING);
}
