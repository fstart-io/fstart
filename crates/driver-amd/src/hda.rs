// SPDX-License-Identifier: MIT OR Apache-2.0
//! Phoenix HD Audio controller (4 SDI lines, separate ack, single-cycle reset).
use fstart_core::mmio::MmioWindow;
use fstart_driver_hda::{Ack, CodecMask, HdaController, LinkReset};

pub const VENDOR_ID: u16 = 0x1022;
pub const DEVICE_ID: u16 = 0x15e3;

pub const SDINS: CodecMask = CodecMask::new(0xf);

pub fn controller(window: MmioWindow) -> Option<HdaController> {
    Some(HdaController::new(window)?.with(Ack::Separate, LinkReset::SingleCycle))
}
