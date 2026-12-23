//! The PCIe ECAM window of the SP3 generations.

use fstart_arch::x86::cpu::amd::msr::{MMIO_CFG_BASE, MmioCfgBase};
use fstart_arch::x86::cpu::msr::MsrAccess;

use super::Generation;
use crate::silicon::hw::msr;
use fstart_core::description::PciRootInfo;
use tock_registers::interfaces::Writeable;

/// Program `MMIO_CFG_BASE` (C001_0058) for the generation's ECAM (SOC_DF
/// §3.2) and publish it to the PCI layer. The PSP/ABL leave the window
/// unset; every thread must get the same value (the MP code mirrors it).
pub fn enable_ecam(generation: Generation) -> PciRootInfo {
    let pci = segment(generation);
    let buses = u64::from(pci.bus_end) + 1;
    msr().reg(MMIO_CFG_BASE).write(
        MmioCfgBase::ENABLE::SET
            + MmioCfgBase::BUS_RANGE.val(u64::from(buses.trailing_zeros()))
            + MmioCfgBase::ADDRESS.val(pci.ecam_base >> 20),
    );
    fstart_pci::ecam::init(pci.ecam_base as usize);
    pci
}

/// The PCI segment `generation`'s ECAM window decodes: what the allocator,
/// the MCFG, the DSDT and the payload all use.
pub fn segment(generation: Generation) -> PciRootInfo {
    let (ecam_base, buses) = generation.ecam();
    PciRootInfo {
        segment: 0,
        ecam_base,
        bus_start: 0,
        bus_end: (buses - 1) as u8,
    }
}
