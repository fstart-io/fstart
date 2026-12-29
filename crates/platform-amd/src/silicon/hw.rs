// SPDX-License-Identifier: MIT OR Apache-2.0

use fstart_arch::x86::cpu::msr::NativeMsr;

use fstart_driver_amd::fch::{Fch, Native, acpimmio};
use fstart_driver_amd::smn::Smn;
use fstart_driver_amd::window::{Mmio, Ports, SmnWindow};

pub type Pci = fstart_pci::ecam::GlobalEcam;

/// Primary FCH: host ACPI-MMIO at `0xFED8_0000`.
pub type PrimaryFch = Native<Tsc>;
pub type SecondaryFch = Fch<SmnWindow<Smn<Pci>>, Mmio, Ports, Pci, Tsc>;

pub fn msr() -> NativeMsr {
    // SAFETY: ring 0 on a Zen CPU; the flow only touches MSRs the CCX/SMM
    // reports name for this family.
    unsafe { NativeMsr::new() }
}

pub type Tsc = fstart_driver_amd::ccx::tsc::Tsc;

pub type Smu = fstart_driver_amd::smu::Smu<Pci, Tsc>;

pub const SMU_POLL_US: u32 = 10;
pub const SMU_TIMEOUT_US: u32 = 1_000_000;

pub fn tsc() -> Tsc {
    Tsc::native(&msr())
}

pub fn post(code: u8) {
    fstart_driver_amd::fch::post_native(code)
}

pub fn primary_fch(timer: Tsc) -> PrimaryFch {
    // SAFETY: the boot flow owns the FCH's ACPI-MMIO block, MMIO, ports and
    // config space until the payload starts; the ECAM is up.
    unsafe { Native::new(timer) }
}

pub fn secondary_fch(bus: u8, timer: Tsc) -> SecondaryFch {
    let pci = Pci::default();
    // SAFETY: as `primary_fch`; the secondary's ports are only reached
    // through the DF legacy route the FCH tasks open themselves.
    unsafe {
        Fch {
            acpi: SmnWindow::new(Smn::on_bus(pci, bus), acpimmio::SMN_BASE),
            mmio: Mmio::new(0),
            io: Ports::new(),
            pci,
            bus,
            timer,
        }
    }
}
