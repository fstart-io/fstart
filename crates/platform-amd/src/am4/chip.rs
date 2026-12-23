// SPDX-License-Identifier: MIT OR Apache-2.0
//! The two AM4 dies the platform knows: Matisse ([`Mts`]) and Vermeer
//! ([`Vmr`]), one or two CCDs on the client I/O die.
use crate::iod::{ReleaseOrder, Variant};
use crate::soc::Soc;
use core::marker::PhantomData;
use fstart_driver_amd::{
    apob::ccx::CoreMap,
    ccx::release::{self, ReleaseError},
    cpu::Silicon,
    fch, smu,
};

/// The threads of the socket's one package, up to two CCDs.
fn release_order(maps: &[CoreMap]) -> Result<ReleaseOrder, ReleaseError> {
    match maps {
        [map] => release::am4_order(map),
        _ => Err(ReleaseError::BadTopology { socket: 0, die: 0 }),
    }
}

/// An AM4 SoC with an I/O die: [`Matisse`], [`Vermeer`].
pub struct Am4<V>(PhantomData<V>);

/// Zen 2 cores (Ryzen 3000).
pub enum Mts {}
impl Variant for Mts {
    const NAME: &'static str = "matisse";
    const SILICON: Silicon = Silicon::Mts;
    /// MTS-A0 is model 70h, MTS-B0 model 71h.
    const SIGNATURES: &'static [u32] = &[0x0087_0f00, 0x0087_0f10];
    /// AmdCcxVhDxe 0xa41 and AmdCcxZen3Dxe 0xa68 wait for each AP.
    const SERIAL_RELEASE: bool = true;
    fn release_order(maps: &[CoreMap]) -> Result<ReleaseOrder, ReleaseError> {
        release_order(maps)
    }
}
/// Matisse.
pub type Matisse = Am4<Mts>;

/// Zen 3 cores (Ryzen 5000).
pub enum Vmr {}
impl Variant for Vmr {
    const NAME: &'static str = "vermeer";
    const SILICON: Silicon = Silicon::Vmr;
    /// VMR-A0 is model 20h, VMR-B0 and VMR-B2 model 21h.
    const SIGNATURES: &'static [u32] = &[0x00a2_0f00, 0x00a2_0f10];
    /// AmdCcxVhDxe 0xa41 and AmdCcxZen3Dxe 0xa68 wait for each AP.
    const SERIAL_RELEASE: bool = true;
    fn release_order(maps: &[CoreMap]) -> Result<ReleaseOrder, ReleaseError> {
        release_order(maps)
    }
}
/// Vermeer.
pub type Vermeer = Am4<Vmr>;

/// CPUID Fn8000_0001_EBX\[31:28\] of the socket.
pub const PACKAGE_AM4: u8 = 2;

impl<V: Variant> Soc for Am4<V> {
    /// One I/O die, with one data fabric node.
    const MAX_DIES: usize = 1;
    const SMU: smu::Mailbox = smu::v11::MAILBOX;
    const GPIO_BANK: &'static fch::gpio::Bank = fch::taishan::GPIO_BANK;
    const I2C: &'static [usize] = &[0xfedc_2000, 0xfedc_3000, 0xfedc_4000, 0xfedc_5000];
    /// The die has one IOMS, instance 4 of the fabric.
    fn ioms_fabric_id(_: u8) -> u8 {
        4
    }
}

impl<V: Variant> fstart_driver_amd::ccx::microcode::Family for Am4<V> {
    const SIGNATURES: &'static [u32] = V::SIGNATURES;
    const MAX_PATCHES: usize = 4;
}

/// PCIe ECAM: 128 buses, as the vendor firmware.
pub const ECAM: u64 = 0xf000_0000;
pub const ECAM_BUSES: u16 = 128;
/// The die's one NBIO is quadrant 3 of the I/O die family's SMN map.
pub const NBIO_OFFSET: u32 = 3 << 20;
