// SPDX-License-Identifier: MIT OR Apache-2.0
//! ACPI root bridge (`PCI0`) and MCFG for Alder Lake / Raptor Lake.

use super::{AlderLake, Config, ECAM_BASE};
use alloc::vec::Vec;
use fstart_acpi::{
    aml_linker::device_vec,
    device::AcpiDevice,
    osc::{self, PciControl},
};
use fstart_acpi_macros::acpi_dsl;
use fstart_core::description::PciRootInfo;

impl<const FSP_REVISION: u32> AcpiDevice for AlderLake<FSP_REVISION> {
    type Config = Config;

    fn dsdt_aml(&self, _config: &Config) -> Vec<u8> {
        let mut aml = osc::platform_osc().to_vec();
        let mut root: Vec<u8> = acpi_dsl! {
            Name("_HID", EisaId("PNP0A08"));
            Name("_CID", EisaId("PNP0A03"));
            Name("_UID", 0u32);
            Name("_SEG", 0u32);
            Name("_BBN", 0u32);
        }
        .into();
        root.extend(osc::pci_host_osc(
            PciControl::NATIVE_HOT_PLUG::SET
                + PciControl::PME::SET
                + PciControl::AER::SET
                + PciControl::CAPABILITY::SET
                + PciControl::LTR::SET,
        ));
        aml.extend(device_vec("PCI0", &root).expect("PCI0 AML"));
        aml
    }

    fn extra_tables(&self, _config: &Config) -> Vec<Vec<u8>> {
        alloc::vec![fstart_acpi::build_mcfg(&[PciRootInfo {
            segment: 0,
            ecam_base: u64::from(ECAM_BASE),
            bus_start: 0,
            bus_end: 0xff,
        }])]
    }
}
