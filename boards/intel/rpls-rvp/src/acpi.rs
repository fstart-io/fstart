// SPDX-License-Identifier: MIT OR Apache-2.0
//! ACPI and SMBIOS identity for Intel RPL-S / HX RVP (`riddler`).
extern crate alloc;

use crate::CONSOLE_BASE;
use alloc::vec::Vec;
use fstart_acpi::{
    AcpiPath, PcNamespace, device::AcpiDevice, serialize, spcr::build_spcr_16550_io_named,
};
use fstart_acpi_macros::acpi_dsl;
use fstart_platform_intel::{alderlake_p::RaptorLakeSPchS, tables::SmbiosIdentity};

const LPC: AcpiPath = <RaptorLakeSPchS as PcNamespace>::LPC;

pub struct Devices;

impl fstart_platform_intel::acpi::BoardAcpi for crate::Board {
    type Acpi = Devices;

    fn acpi_baseline() -> Devices {
        Devices
    }
}

impl AcpiDevice for Devices {
    type Config = ();

    fn dsdt_aml(&self, _config: &()) -> Vec<u8> {
        let lpc: Vec<u8> = acpi_dsl! {
            Device("COM1") {
                Name("_HID", EisaId("PNP0501"));
                Name("_UID", 0u32);
                Name("_CRS", ResourceTemplate {
                    IO(0x03f8u16, 0x03f8u16, 0x01u8, 0x08u8);
                    IRQ(Edge, ActiveHigh, Exclusive, 4u32);
                });
            }
        }
        .into();
        fstart_acpi::aml_linker::scope_vec(LPC.as_str(), &lpc).expect("LPC AML")
    }

    fn extra_tables(&self, _config: &()) -> Vec<Vec<u8>> {
        let console = build_spcr_16550_io_named(CONSOLE_BASE, 4, 115_200, &LPC.child("COM1"));
        alloc::vec![serialize(&console)]
    }
}

pub static SMBIOS: SmbiosIdentity<'static> = SmbiosIdentity {
    chassis_type: fstart_acpi::smbios::ChassisType::Desktop,
    processor_sockets: &["CPU0"],
    ..SmbiosIdentity::new("Intel Corporation", "RPL-S DDR5 SODIMM S17 RVP")
};
