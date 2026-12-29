//! ACPI and SMBIOS tables.

extern crate alloc;

use crate::mainboard::Acpi;
use alloc::vec::Vec;

impl fstart_acpi::device::AcpiDevice for Acpi {
    type Config = ();
    fn dsdt_aml(&self, _: &Self::Config) -> Vec<u8> {
        let sio = fstart_driver_superio::superio_dsdt_aml(&crate::superio_config());
        fstart_acpi::aml_linker::scope_vec(
            <crate::config::Hardware as fstart_acpi::PcNamespace>::LPC.as_str(),
            &sio,
        )
        .expect("P5QC Super I/O AML")
    }

    fn extra_tables(&self, _: &Self::Config) -> Vec<Vec<u8>> {
        fstart_driver_superio::superio_com1_spcr(
            &crate::superio_config(),
            <crate::config::Hardware as fstart_acpi::PcNamespace>::LPC,
        )
        .into_iter()
        .collect()
    }
}

impl fstart_platform_intel::acpi::BoardAcpi for crate::Board {
    type Acpi = Acpi;

    fn acpi_baseline() -> Self::Acpi {
        Acpi
    }
}

pub static SMBIOS_IDENTITY: fstart_acpi::smbios::SmbiosIdentity<'static> =
    fstart_acpi::smbios::SmbiosIdentity {
        bios_vendor: "fstart",
        bios_version: "0.1.0",
        bios_release_date: fstart_platform_intel::SMBIOS_RELEASE_DATE,
        sys_manufacturer: "ASUSTeK Computer Inc.",
        sys_product: crate::PRODUCT,
        sys_version: "",
        sys_serial: None,
        sys_uuid: None,
        bb_manufacturer: "ASUSTeK Computer Inc.",
        bb_product: crate::PRODUCT,
        bb_version: "",
        bb_serial: None,
        chassis_type: fstart_acpi::smbios::ChassisType::Desktop,
        chassis_manufacturer: "ASUSTeK Computer Inc.",
        chassis_serial: None,
        processor_sockets: &["LGA775"],
        oem_string: None,
        ipmi: None,
    };
