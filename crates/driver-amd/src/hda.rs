// SPDX-License-Identifier: MIT OR Apache-2.0
//! The HD Audio controller of the Phoenix die: four SDI lines, a GCAP
//! that is not written, and a response that is acknowledged in a write of
//! its own. The registers and sequences are the HDA specification's
//! ([`fstart_driver_hda`]); what a board has on the link is its codecs'
//! programs, verb tables or verb streams, which it runs on [`controller`].
use fstart_core::mmio::MmioWindow;
use fstart_driver_hda::{Ack, CodecMask, HdaController, LinkReset};

/// Vendor ID of the controller's function.
pub const VENDOR_ID: u16 = 0x1022;
/// Its device ID.
pub const DEVICE_ID: u16 = 0x15e3;

/// The SDI lines of the controller.
pub const SDINS: CodecMask = CodecMask::new(0xf);

/// The controller whose BAR0 `window` is
/// ([`fstart_driver_hda::bar0_window`]). `None` for a window that cannot
/// hold its registers.
pub fn controller(window: MmioWindow) -> Option<HdaController> {
    Some(HdaController::new(window)?.with(Ack::Separate, LinkReset::SingleCycle))
}
