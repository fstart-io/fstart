// SPDX-License-Identifier: MIT OR Apache-2.0
//! Sunrise Point PCH register interfaces. No ICH9 compatibility is implied.
// Ported from per-channel/rank/lane C loops over hardware register arrays,
// with the source's argument lists.
#![expect(
    clippy::needless_range_loop,
    reason = "index loops walk the per-port arrays in step"
)]
pub mod auxiliary;
pub mod dmi;
pub mod driver;
pub mod interconnect;
pub mod ish;
pub mod serialio;
pub mod smbus;
pub use driver::IntelSunrisePoint;
pub mod early;
pub mod espi;
pub mod finalize;
pub mod hda;
pub mod hsio;
pub mod lan;
pub mod legacy;
pub mod me;
pub mod pcie;
pub mod power;
pub mod sata;
pub mod thermal;
pub mod usb;
