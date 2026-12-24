// SPDX-License-Identifier: MIT OR Apache-2.0
//! The hardware handles of the silicon steps: config space, the TSC timer,
//! POST codes and the FCH views.

use fstart_arch::x86::cpu::msr::NativeMsr;

use fstart_driver_amd::fch::{Fch, Native, acpimmio};
use fstart_driver_amd::smn::Smn;
use fstart_driver_amd::window::{Mmio, Ports, SmnWindow};

/// Config space of every function through the global ECAM base.
pub type Pci = fstart_pci::ecam::GlobalEcam;

/// The primary FCH: host ACPI-MMIO at `0xFED8_0000`, host MMIO and ports.
pub type PrimaryFch = Native<Tsc>;
/// A secondary FCH (Naples die 1..7, Rome/Milan socket 1) through its SMN.
pub type SecondaryFch = Fch<SmnWindow<Smn<Pci>>, Mmio, Ports, Pci, Tsc>;

/// The CPU's own MSRs.
pub fn msr() -> NativeMsr {
    // SAFETY: ring 0 on a Zen CPU; the flow only touches MSRs the CCX/SMM
    // reports name for this family.
    unsafe { NativeMsr::new() }
}

/// Microsecond timer on the TSC.
pub type Tsc = fstart_driver_amd::ccx::tsc::Tsc;

/// An SMU's mailbox.
pub type Smu = fstart_driver_amd::smu::Smu<Pci, Tsc>;

/// SMU message timing: 10-us polls, each wait bounded by 1 s
/// unless a step needs longer.
pub const SMU_POLL_US: u32 = 10;
pub const SMU_TIMEOUT_US: u32 = 1_000_000;

/// The TSC, at 1 GHz if its P-state is disabled.
pub fn tsc() -> Tsc {
    Tsc::native(&msr())
}

/// Write a POST code to port 80h (the BMC shows it).
pub fn post(code: u8) {
    fstart_driver_amd::fch::post_native(code)
}

/// Socket 0's FCH as the host sees it.
pub fn primary_fch(timer: Tsc) -> PrimaryFch {
    // SAFETY: the boot flow owns the FCH's ACPI-MMIO block, MMIO, ports and
    // config space until the payload starts; the ECAM is up.
    unsafe { Native::new(timer) }
}

/// The FCH of the die/socket whose root bus is `bus`, through its SMN.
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
