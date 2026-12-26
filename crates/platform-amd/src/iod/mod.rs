// SPDX-License-Identifier: MIT OR Apache-2.0
//! The SoCs of an I/O die and CCDs, which differ in their dies' IP versions
//! ([`Variant`]). Their cores ([`cores`]) and the SMU's CPPC ([`cppc`]) are
//! the same in every socket. In SP3 they are Rome ([`crate::rome`]) and
//! Milan ([`crate::milan`]): DF3, the NBIO quadrants, SMU V11, two-pass
//! DXIO and Huashan FCHs ([`silicon`]), on the flow with that socket's
//! services ([`crate::sp3::soc`]).
pub mod cores;
pub mod cppc;
#[cfg(all(feature = "bundle", target_os = "none"))]
mod init;
pub mod silicon;

use core::marker::PhantomData;
use fstart_driver_amd::apob::ccx::CoreMap;
use fstart_driver_amd::ccx::release::{self, Launch, ReleaseError};

/// The die of an IOD SoC: what Rome, Milan, Matisse and Vermeer differ in.
pub trait Variant: Send + Sync + 'static {
    /// The log prefix.
    const NAME: &'static str;
    const SILICON: fstart_driver_amd::cpu::Silicon;
    /// CPUID(1).EAX of the die's models, stepping masked off.
    const SIGNATURES: &'static [u32];

    /// [`crate::board::SocId::updates_slots`].
    const UPDATES_SLOTS: bool = false;

    /// Each AP checks in before the SMU releases the next one.
    const SERIAL_RELEASE: bool = false;

    /// The order the SMU releases the threads of `maps`, one per socket, in.
    fn release_order(maps: &[CoreMap]) -> Result<ReleaseOrder, ReleaseError> {
        release::sp3_order(maps)
    }
}

/// An order of thread releases, without the BSP.
pub type ReleaseOrder = heapless::Vec<Launch, { release::MAX_THREADS }>;

/// An IOD SoC of the SP3 socket: [`crate::rome::Rome`],
/// [`crate::milan::Milan`].
pub struct Iod<V>(PhantomData<V>);

/// What the IOD SoCs' silicon steps hand on.
#[cfg(all(feature = "bundle", target_os = "none"))]
pub type State = crate::sp3::soc::State<silicon::Silicon>;

impl<V: Variant> fstart_driver_amd::ccx::microcode::Family for Iod<V> {
    const SIGNATURES: &'static [u32] = V::SIGNATURES;
    const MAX_PATCHES: usize = 4;
}
