// SPDX-License-Identifier: MIT OR Apache-2.0
pub mod cores;
pub mod cppc;
#[cfg(all(feature = "bundle", target_os = "none"))]
mod init;
pub mod silicon;

use core::marker::PhantomData;
use fstart_driver_amd::apob::ccx::CoreMap;
use fstart_driver_amd::ccx::release::{self, Launch, ReleaseError};

pub trait Variant: Send + Sync + 'static {
    const NAME: &'static str;
    const SILICON: fstart_driver_amd::cpu::Silicon;
    /// CPUID(1).EAX with stepping masked off.
    const SIGNATURES: &'static [u32];

    const SERIAL_RELEASE: bool = false;

    fn release_order(maps: &[CoreMap]) -> Result<ReleaseOrder, ReleaseError> {
        release::sp3_order(maps)
    }
}

pub type ReleaseOrder = heapless::Vec<Launch, { release::MAX_THREADS }>;

pub struct Iod<V>(PhantomData<V>);

#[cfg(all(feature = "bundle", target_os = "none"))]
pub type State = crate::sp3::soc::State<silicon::Silicon>;

impl<V: Variant> fstart_driver_amd::ccx::microcode::Family for Iod<V> {
    const SIGNATURES: &'static [u32] = V::SIGNATURES;
    const MAX_PATCHES: usize = 4;
}
