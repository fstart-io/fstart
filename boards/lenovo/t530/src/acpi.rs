//! ThinkPad T530 / W530 / T430 ACPI and SMBIOS tables. Ramstage-only: they
//! need the heap.

extern crate alloc;

use crate::config::{PRODUCT_NAME, T530_H8};
use crate::mainboard::{Acpi, Identity};
use alloc::vec::Vec;
use fstart_acpi::devices::tpm::{TpmFamily, TpmTisAcpi};
use fstart_acpi_macros::acpi_dsl;
use fstart_driver_tpm::Family;
use fstart_platform_intel::sandybridge::SandybridgeBd82x6x;

impl Identity {
    /// The SMBIOS identity: like coreboot (`at24rf08c/lenovo_serials.c`),
    /// the EEPROM fields describe both system and board.
    pub fn smbios(&self) -> fstart_acpi::smbios::SmbiosIdentity<'_> {
        fstart_driver_lenovo::thinkpad::smbios_identity(
            T530_SMBIOS_IDENTITY,
            self.eeprom.as_ref(),
            self.ec_oem_string.as_ref(),
        )
    }
}

impl fstart_platform_intel::acpi::BoardAcpi for crate::Board {
    type Acpi = Acpi;

    fn acpi_baseline() -> Self::Acpi {
        Acpi {
            bdc: T530_H8.has_bluetooth,
            wwan: T530_H8.has_wwan,
            tpm: Some(Family::Tpm12),
        }
    }
}

impl fstart_acpi::device::AcpiDevice for Acpi {
    type Config = ();

    fn dsdt_aml(&self, _: &Self::Config) -> Vec<u8> {
        let mut aml = t530_mainboard_dsdt_aml(self.bdc, self.wwan);
        if let Some(family) = self.tpm {
            // coreboot `lpc_tpm_fill_ssdt()` places it under `\_SB_.PCI0`.
            let tpm = TpmTisAcpi {
                family: match family {
                    Family::Tpm12 => TpmFamily::Tpm12,
                    Family::Tpm20 => TpmFamily::Tpm20,
                },
                server: false,
                log: None,
            };
            aml.extend(
                fstart_acpi::aml_linker::scope_vec("\\_SB_.PCI0", &tpm.dsdt_aml())
                    .expect("T530 TPM emission"),
            );
        }
        aml
    }
}

/// Assemble the T530-family board DSDT content (coreboot `dsdt.asl`,
/// `acpi/platform.asl`, `acpi/ec.asl`).
pub fn t530_mainboard_dsdt_aml(bdc: bool, wwan: bool) -> Vec<u8> {
    let h8 = fstart_driver_lenovo::h8::H8Config {
        has_bluetooth: bdc,
        has_wwan: wwan,
        ..T530_H8
    };
    let mut aml = fstart_driver_lenovo::thinkpad::h8_dsdt_aml::<SandybridgeBd82x6x>(&h8, false);
    aml.extend_from_slice(&acpi_dsl! {
        Scope("\\_SB_.PCI0") {
            // coreboot `dsdt.asl`: Intel GbE wake descriptor.
            Device("GLAN") {
                Name("_ADR", 0x0019_0000u32);
                Name("_PRW", Package(13u32, 4u32));
            }
        }
    });
    aml
}

static T530_SMBIOS_PROCESSOR_SOCKETS: [&str; 1] = ["rPGA988B"];

pub static T530_SMBIOS_IDENTITY: fstart_acpi::smbios::SmbiosIdentity<'static> =
    fstart_acpi::smbios::SmbiosIdentity {
        bios_vendor: "fstart",
        // Non-OEM firmware ID, following coreboot; Linux thinkpad_acpi
        // validates this before the ThinkPad model string.
        bios_version: "CBET4000 fstart 0.1.0",
        bios_release_date: fstart_platform_intel::SMBIOS_RELEASE_DATE,
        sys_manufacturer: "LENOVO",
        sys_product: PRODUCT_NAME,
        sys_version: PRODUCT_NAME,
        sys_serial: None,
        sys_uuid: None,
        bb_manufacturer: "LENOVO",
        bb_product: PRODUCT_NAME,
        bb_version: "1.0",
        bb_serial: None,
        chassis_type: fstart_acpi::smbios::ChassisType::Notebook,
        chassis_manufacturer: "LENOVO",
        chassis_serial: None,
        processor_sockets: &T530_SMBIOS_PROCESSOR_SOCKETS,
        oem_string: None,
        ipmi: None,
    };

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_acpi::device::AcpiDevice;
    use fstart_driver_intel::bd82x6x::IntelBd82x6x;
    use fstart_driver_intel::namespace::SouthbridgeAcpi;
    use fstart_driver_intel::sandybridge::IntelSandybridge;
    use fstart_driver_intel::{IntelNorthbridgeDriver, IntelSouthbridgeDriver};
    use std::{fs, process::Command};

    fn iasl(dir: &std::path::Path, arguments: &[&str]) {
        let output = Command::new("iasl")
            .current_dir(dir)
            .args(arguments)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "iasl {arguments:?} failed: {}{}",
            std::string::String::from_utf8_lossy(&output.stdout),
            std::string::String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn complete_dsdt_iasl_round_trip() {
        let north_config = &crate::T530_PLATFORM.northbridge;
        let south_config = &crate::T530_PLATFORM.southbridge;
        let north = IntelSandybridge::new_from_config(north_config).unwrap();
        let south = IntelBd82x6x::new_from_config(south_config).unwrap();

        let mut aml = north.dsdt_aml(north_config);
        aml.extend(south.dsdt_aml(
            south_config,
            &fstart_driver_intel::namespace::pci_root::<IntelSandybridge>(),
        ));
        aml.extend(
            Acpi {
                bdc: true,
                wwan: true,
                tpm: Some(Family::Tpm12),
            }
            .dsdt_aml(&()),
        );
        let dsdt = fstart_acpi::platform::build_dsdt(&aml);

        let dir = std::env::temp_dir().join(std::format!(
            "fstart-{}-dsdt-{}",
            crate::BOARD_NAME,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("dsdt.aml"), &dsdt).unwrap();
        iasl(&dir, &["-d", "dsdt.aml"]);
        let source = fs::read_to_string(dir.join("dsdt.dsl")).unwrap();
        for method in ["_PTS", "_WAK", "UCMS", "_L01", "_L1D"] {
            assert!(
                source.contains(&std::format!("Method ({method},")),
                "missing {method}"
            );
        }
        let expected_ps2k = match crate::VARIANT {
            crate::Variant::T430 => "PNP0303",
            crate::Variant::T530 | crate::Variant::W530 => "LEN0071",
        };
        assert!(source.contains(&std::format!("EisaId (\"{expected_ps2k}\")")));
        assert!(source.contains("EisaId (\"LEN0015\")"));
        assert!(source.contains("EisaId (\"LEN0068\")"));
        assert!(source.contains("EisaId (\"PNP0C31\")"));
        assert!(source.contains("Device (GLAN)"));
        assert!(source.contains("GFX0.INCB ()"));
        fs::rename(dir.join("dsdt.aml"), dir.join("original.aml")).unwrap();
        iasl(&dir, &["-oa", "-tc", "dsdt.dsl"]);
        fs::remove_dir_all(dir).unwrap();
    }
}
