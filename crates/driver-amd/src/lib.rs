// SPDX-License-Identifier: MIT OR Apache-2.0
#![cfg_attr(not(test), no_std)]
pub mod acp;
pub mod apob;
pub mod ccx;
pub mod cpu;
pub mod df;
pub mod dxio;
pub mod fch;
pub mod gfx;
pub mod hda;
pub mod nbio;
pub mod promontory;
pub mod psp;
pub mod smn;
pub mod smu;
pub mod soc;
pub mod table;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod window;
