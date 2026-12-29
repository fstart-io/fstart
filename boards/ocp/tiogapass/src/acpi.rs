// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the board adds to the tables: the BMC's console and IPMI interface,
//! and its identity.
extern crate alloc;

use crate::CONSOLE_BASE;
use alloc::vec::Vec;
use fstart_acpi::{
    AcpiPath, PcNamespace,
    device::AcpiDevice,
    devices::{
        IpmiKcsAcpi,
        tpm::{TpmFamily, TpmTisAcpi},
    },
    serialize,
    spcr::build_spcr_16550_io_named,
};
use fstart_acpi_macros::acpi_dsl;
use fstart_platform_intel::{skylake_sp::SkylakeSpLewisburg, tables::SmbiosIdentity};

const IPMI: IpmiKcsAcpi = IpmiKcsAcpi {
    port: 0xca2,
    spacing: 1,
    uid: 0,
    spec_revision: 0x0200,
};
const LPC: AcpiPath = <SkylakeSpLewisburg as PcNamespace>::LPC;

pub struct Devices {
    /// The family of the TPM that answered, if any.
    pub tpm: Option<fstart_driver_tpm::Family>,
}

impl Devices {
    fn tpm(&self) -> Option<TpmTisAcpi> {
        let family = match self.tpm? {
            fstart_driver_tpm::Family::Tpm12 => TpmFamily::Tpm12,
            fstart_driver_tpm::Family::Tpm20 => TpmFamily::Tpm20,
        };
        Some(TpmTisAcpi {
            family,
            server: true,
            log: None,
        })
    }
}

impl fstart_platform_intel::acpi::BoardAcpi for crate::Board {
    type Acpi = Devices;

    fn acpi_baseline() -> Devices {
        Devices {
            tpm: Some(fstart_driver_tpm::Family::Tpm20),
        }
    }
}

impl AcpiDevice for Devices {
    type Config = ();

    fn dsdt_aml(&self, _config: &()) -> Vec<u8> {
        let mut lpc: Vec<u8> = acpi_dsl! {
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
        lpc.extend(IPMI.dsdt_aml());
        // Reserve the unused ports of the 0xca0..0xcaf LPC decode around SPMI
        // (0xca2-0xca3) without wrapping SPMI's own claim.
        lpc.extend_from_slice(&acpi_dsl! {
            Device("KCSW") {
                Name("_HID", EisaId("PNP0C02"));
                Name("_UID", 7u32);
                Name("_CRS", ResourceTemplate {
                    IO(0x0ca0u16, 0x0ca0u16, 0x01u8, 0x02u8);
                    IO(0x0ca4u16, 0x0ca4u16, 0x01u8, 0x0cu8);
                });
            }
        });
        lpc.extend(self.tpm().iter().flat_map(TpmTisAcpi::dsdt_aml));
        fstart_acpi::aml_linker::scope_vec(LPC.as_str(), &lpc).expect("LPC AML")
    }

    fn extra_tables(&self, _config: &()) -> Vec<Vec<u8>> {
        let console = build_spcr_16550_io_named(CONSOLE_BASE, 4, 57_600, &LPC.child("COM1"));
        let mut tables = alloc::vec![serialize(&console), IPMI.spmi()];
        tables.extend(self.tpm().iter().flat_map(TpmTisAcpi::tables));
        tables
    }
}

pub static SMBIOS: SmbiosIdentity<'static> = SmbiosIdentity {
    chassis_type: fstart_acpi::smbios::ChassisType::RackMount,
    processor_sockets: &["CPU0", "CPU1"],
    ipmi: Some(IPMI.smbios()),
    ..SmbiosIdentity::new("Open Compute Project", "Tioga Pass")
};
