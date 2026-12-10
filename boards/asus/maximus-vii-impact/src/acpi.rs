// SPDX-License-Identifier: MIT OR Apache-2.0
//! Board DSDT additions (the PS/2 controller under LPC) and SMBIOS identity.
extern crate alloc;

use alloc::vec::Vec;
use fstart_acpi::{
    PcNamespace,
    smbios::{ChassisType, SmbiosIdentity},
};
use fstart_platform_intel::haswell::HaswellTrad;

pub const IDENTITY: SmbiosIdentity<'static> = SmbiosIdentity {
    bios_vendor: "fstart",
    bios_version: "0.1.0",
    bios_release_date: fstart_platform_intel::SMBIOS_RELEASE_DATE,
    sys_manufacturer: "ASUSTeK COMPUTER INC.",
    sys_product: "MAXIMUS VII IMPACT",
    sys_version: "",
    sys_serial: None,
    sys_uuid: None,
    bb_manufacturer: "ASUSTeK COMPUTER INC.",
    bb_product: "MAXIMUS VII IMPACT",
    bb_version: "",
    bb_serial: None,
    chassis_type: ChassisType::Desktop,
    chassis_manufacturer: "ASUSTeK COMPUTER INC.",
    chassis_serial: None,
    processor_sockets: &["LGA1150"],
    oem_string: None,
    ipmi: None,
};

pub struct Acpi;

impl fstart_acpi::device::AcpiDevice for Acpi {
    type Config = ();
    fn dsdt_aml(&self, _: &Self::Config) -> Vec<u8> {
        let sio = fstart_driver_superio::superio_dsdt_aml(&crate::superio::superio_config());
        fstart_acpi::aml_linker::scope_vec(HaswellTrad::LPC.as_str(), &sio)
            .expect("Maximus VII Impact Super I/O AML")
    }
}

impl fstart_platform_intel::acpi::BoardAcpi for crate::Board {
    type Acpi = Acpi;

    fn acpi_baseline() -> Self::Acpi {
        Acpi
    }
}
